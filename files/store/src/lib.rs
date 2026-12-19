//! cascabel_files_store: content-addressed blob storage with tenant-scoped references.
//!
//! Rust dialect, tested, not proved. The pure crate `cascabel_files` proves what goes in:
//! the digest, the path under the root, the sniffed kind, the display name, the headers.
//! This crate does the effects:
//!
//! - `BlobStore` is the storage seam. `DiskStore` writes `root/aa/bb/<64 hex>` from a
//!   `Digest` (the path builder is the proved `blob_path`), atomically: a temp file under
//!   `root/tmp/` opened with create_new, write, fsync, rename, fsync of the directory.
//!   Identical content lands on the same path, so storing it twice is one file (dedupe).
//!   Reading re-hashes and refuses a blob whose bytes no longer match their name.
//!   `MemStore` is the same contract in memory. An S3 store would need TLS and SigV4
//!   request signing, neither of which the monorepo has yet (see USAGE.md).
//! - `Files` keeps one reference row per upload in a `cascabel_scope::TenantTable`, so a
//!   reference is only ever read, listed or deleted with `Allowed`/`Tenant` evidence from
//!   `cascabel_authz`. A blob is removed when the last reference to its digest goes.
//! - `Blob` is the only way to read bytes back. Its fields are private and only `Files`
//!   makes one, from a reference row the caller was allowed to see.
//!
//! Concurrency: several `Files` handles save and delete at the same time, each with its own
//! write handle: `files.handle(db.split())` makes another handle on the same store (shared as
//! `Arc<DiskStore>`) and the same short critical section. Blob writes (temp file, fsync,
//! rename) run in parallel outside it; only "make sure the blob is there, insert the
//! reference" and "delete the reference, count, remove the blob" are serialised, so in one
//! process a committed reference never lacks its blob, not even for a moment.
//!
//! Handles that do not share the critical section (two `Files::new` on one store, or two
//! processes on one root and one database) still end consistent, by an ordering protocol
//! (see `save` and `release`): a save checks its blob again after its reference commits, and
//! a delete that removed a blob counts again and puts the bytes back if a save got in. There a
//! read can briefly see `Missing`. The residual crash window is in PROOF-STATUS.md.

use std::io::Write;
use std::sync::{Arc, Mutex};

use cascabel_authz::{Allowed, Tenant};
use cascabel_files::{
    blob_dir, blob_path, download_headers, temp_path, Accepted, Digest, DownloadHeaders, Kind, Root, Uploads, Visibility,
    ALL_KINDS, MAX_DISPLAY_NAME, MAX_FILE_BYTES,
};
use cascabel_json::{Json, Member, Number};
use cascabel_scope::TenantTable;
use db_query::{Backend, Col, DbError, Dir, Filter};
use db_runtime::{Db, DbReader};
use db_schema::{CmpOp, EntityDef, FieldDef, FieldType, Row, Value};

// ------------------------------------------------------------------ errors

/// What a store can fail with. `code()` is stable.
#[derive(Debug)]
pub enum StoreError {
    /// The operating system refused (the message is for logs, not for clients).
    Io(String),
    /// A stored blob's bytes do not hash to its name.
    Corrupt,
    /// No blob with that digest.
    Missing,
}

impl StoreError {
    pub fn code(&self) -> &'static str {
        match self {
            StoreError::Io(_) => "files.store.io",
            StoreError::Corrupt => "files.store.corrupt",
            StoreError::Missing => "files.store.missing",
        }
    }
}

/// What `Files` can fail with. `code()` is stable.
pub enum FilesError {
    Store(StoreError),
    Db(DbError),
    /// A reference row does not hold what this crate wrote (a hand-edited database).
    BadReference,
}

impl FilesError {
    pub fn code(&self) -> &'static str {
        match self {
            FilesError::Store(e) => e.code(),
            FilesError::Db(_) => "files.db",
            FilesError::BadReference => "files.reference.bad",
        }
    }
}

impl From<StoreError> for FilesError {
    fn from(e: StoreError) -> FilesError {
        FilesError::Store(e)
    }
}

impl From<DbError> for FilesError {
    fn from(e: DbError) -> FilesError {
        FilesError::Db(e)
    }
}

// ------------------------------------------------------------------ blobs

/// A stored file the holder was allowed to see. Only `Files` makes one.
#[derive(Clone)]
pub struct Blob {
    id: i64,
    account: u64,
    digest: Digest,
    kind: Kind,
    size: u64,
    name: Vec<u8>,
    field: String,
    visibility: Visibility,
}

impl Blob {
    /// The reference id (what an app stores in its own rows and puts in URLs).
    pub fn id(&self) -> i64 {
        self.id
    }
    pub fn account(&self) -> u64 {
        self.account
    }
    pub fn digest(&self) -> &Digest {
        &self.digest
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    /// The sanitised display name (never the client's bytes).
    pub fn name(&self) -> &[u8] {
        &self.name
    }
    pub fn field(&self) -> &str {
        &self.field
    }
    pub fn visibility(&self) -> Visibility {
        self.visibility
    }
}

/// The storage seam. Implementations hold bytes by digest and know nothing of tenants.
pub trait BlobStore: Send + Sync {
    /// Stores `content` under its SHA-256; `true` when it was not already there.
    fn put(&self, content: &[u8]) -> Result<(Digest, bool), StoreError>;
    /// The bytes of a blob, checked against its digest.
    fn read(&self, blob: &Blob) -> Result<Vec<u8>, StoreError>;
    /// Removes a blob; `false` when it was not there.
    fn remove(&self, digest: &Digest) -> Result<bool, StoreError>;
    fn contains(&self, digest: &Digest) -> Result<bool, StoreError>;
}

/// One store shared by several `Files` handles (one per `db.split()`), as `Arc<DiskStore>`.
impl<T: BlobStore> BlobStore for Arc<T> {
    fn put(&self, content: &[u8]) -> Result<(Digest, bool), StoreError> {
        (**self).put(content)
    }
    fn read(&self, blob: &Blob) -> Result<Vec<u8>, StoreError> {
        (**self).read(blob)
    }
    fn remove(&self, digest: &Digest) -> Result<bool, StoreError> {
        (**self).remove(digest)
    }
    fn contains(&self, digest: &Digest) -> Result<bool, StoreError> {
        (**self).contains(digest)
    }
}

fn path_str(p: &[u8]) -> Result<String, StoreError> {
    // blob_path, blob_dir and temp_path are ASCII by proof (root_ok, tail_ok).
    match String::from_utf8(p.to_vec()) {
        Ok(s) => Ok(s),
        Err(_) => Err(StoreError::Io("non-ASCII path".to_string())),
    }
}

fn io(e: std::io::Error) -> StoreError {
    StoreError::Io(format!("{}", e))
}

/// Blobs on a local disk under one root.
pub struct DiskStore {
    root: Root,
}

impl DiskStore {
    /// Takes a root accepted by `Root::new` and creates it and `root/tmp`.
    pub fn open(root: Root) -> Result<DiskStore, StoreError> {
        let mut tmp = root.path().to_vec();
        tmp.extend_from_slice(b"/tmp");
        std::fs::create_dir_all(path_str(&tmp)?).map_err(io)?;
        Ok(DiskStore { root })
    }

    pub fn root(&self) -> &Root {
        &self.root
    }

    /// Removes every file in `root/tmp`: what a save that crashed between creating its temp
    /// file and renaming it left behind. A temp file never has a blob's name, so this never
    /// touches a stored blob; a save in flight at that moment fails (`Io`) and stores no
    /// reference. Returns how many files were removed. Meant for start-up.
    pub fn clear_temp(&self) -> Result<u64, StoreError> {
        let mut tmp = self.root.path().to_vec();
        tmp.extend_from_slice(b"/tmp");
        let mut removed: u64 = 0;
        for entry in std::fs::read_dir(path_str(&tmp)?).map_err(io)? {
            let entry = entry.map_err(io)?;
            if std::fs::remove_file(entry.path()).is_ok() {
                removed = removed.saturating_add(1);
            }
        }
        Ok(removed)
    }

    fn nonce() -> Result<[u8; 16], StoreError> {
        let mut n = [0u8; 16];
        let got = std::os::linux::getrandom(&mut n, 0);
        if got != 16 {
            return Err(StoreError::Io("getrandom".to_string()));
        }
        Ok(n)
    }

    fn write_new(&self, digest: &Digest, content: &[u8]) -> Result<(), StoreError> {
        let dir = path_str(&blob_dir(&self.root, digest))?;
        let dest = path_str(&blob_path(&self.root, digest))?;
        std::fs::create_dir_all(&dir).map_err(io)?;
        let temp = path_str(&temp_path(&self.root, &DiskStore::nonce()?))?;
        let written = (|| -> Result<(), StoreError> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(io)?;
            f.write_all(content).map_err(io)?;
            f.sync_all().map_err(io)?;
            std::fs::rename(&temp, &dest).map_err(io)?;
            let d = std::fs::File::open(&dir).map_err(io)?;
            d.sync_all().map_err(io)?;
            Ok(())
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }
}

impl BlobStore for DiskStore {
    fn put(&self, content: &[u8]) -> Result<(Digest, bool), StoreError> {
        let digest = Digest::of(content);
        let dest = path_str(&blob_path(&self.root, &digest))?;
        // Content-addressed: a file of the right size under this name is this content
        // (a torn write never reaches the name, because of the rename).
        if let Ok(m) = std::fs::metadata(&dest) {
            if m.is_file() && m.len() == content.len() as u64 {
                return Ok((digest, false));
            }
        }
        self.write_new(&digest, content)?;
        Ok((digest, true))
    }

    fn read(&self, blob: &Blob) -> Result<Vec<u8>, StoreError> {
        let path = path_str(&blob_path(&self.root, &blob.digest))?;
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(StoreError::Missing),
            Err(e) => return Err(io(e)),
        };
        if !Digest::of(&bytes).same(&blob.digest) {
            return Err(StoreError::Corrupt);
        }
        Ok(bytes)
    }

    fn remove(&self, digest: &Digest) -> Result<bool, StoreError> {
        let path = path_str(&blob_path(&self.root, digest))?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io(e)),
        }
    }

    fn contains(&self, digest: &Digest) -> Result<bool, StoreError> {
        let path = path_str(&blob_path(&self.root, digest))?;
        Ok(std::fs::metadata(&path).is_ok())
    }
}

/// Blobs in memory (tests, and the reference for other stores).
pub struct MemStore {
    blobs: Mutex<Vec<(Digest, Vec<u8>)>>,
}

impl MemStore {
    pub fn new() -> MemStore {
        MemStore { blobs: Mutex::new(Vec::new()) }
    }
    pub fn count(&self) -> usize {
        match self.blobs.lock() {
            Ok(g) => g.len(),
            Err(_) => 0,
        }
    }
}

impl BlobStore for MemStore {
    fn put(&self, content: &[u8]) -> Result<(Digest, bool), StoreError> {
        let digest = Digest::of(content);
        let mut g = self.blobs.lock().map_err(|_| StoreError::Io("lock".to_string()))?;
        if g.iter().any(|(d, _)| d.same(&digest)) {
            return Ok((digest, false));
        }
        g.push((digest.clone(), content.to_vec()));
        Ok((digest, true))
    }
    fn read(&self, blob: &Blob) -> Result<Vec<u8>, StoreError> {
        let g = self.blobs.lock().map_err(|_| StoreError::Io("lock".to_string()))?;
        match g.iter().find(|(d, _)| d.same(&blob.digest)) {
            Some((_, b)) => Ok(b.clone()),
            None => Err(StoreError::Missing),
        }
    }
    fn remove(&self, digest: &Digest) -> Result<bool, StoreError> {
        let mut g = self.blobs.lock().map_err(|_| StoreError::Io("lock".to_string()))?;
        let before = g.len();
        g.retain(|(d, _)| !d.same(digest));
        Ok(g.len() != before)
    }
    fn contains(&self, digest: &Digest) -> Result<bool, StoreError> {
        let g = self.blobs.lock().map_err(|_| StoreError::Io("lock".to_string()))?;
        Ok(g.iter().any(|(d, _)| d.same(digest)))
    }
}

// ------------------------------------------------------------------ references

pub const F_ACCOUNT: usize = 0;
pub const F_OWNER: usize = 1;
pub const F_FIELD: usize = 2;
pub const F_DIGEST: usize = 3;
pub const F_KIND: usize = 4;
pub const F_SIZE: usize = 5;
pub const F_NAME: usize = 6;
pub const F_PUBLIC: usize = 7;

const MAX_ID: i64 = 9007199254740991;

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable: false, default: None }
}

/// The reference entity, named `name`. Add it to the app's `Schema` and pass its index
/// to `Files::new`.
pub fn reference_def(name: &str) -> EntityDef {
    EntityDef {
        name: name.to_string(),
        fields: vec![
            field("account", FieldType::Int { min: 1, max: MAX_ID }),
            field("owner", FieldType::Int { min: 1, max: MAX_ID }),
            field("field", FieldType::Text { min_len: 1, max_len: 64 }),
            field("digest", FieldType::Text { min_len: 64, max_len: 64 }),
            field("kind", FieldType::Enum { names: ALL_KINDS.iter().map(|k| k.name().to_string()).collect() }),
            field("size", FieldType::Int { min: 1, max: MAX_FILE_BYTES as i64 }),
            field("name", FieldType::Text { min_len: 1, max_len: MAX_DISPLAY_NAME }),
            field("public", FieldType::Bool),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

fn kind_named(name: &str) -> Option<Kind> {
    ALL_KINDS.iter().copied().find(|k| k.name() == name)
}

fn blob_of(row: &Row) -> Result<Blob, FilesError> {
    let text = |i: usize| -> Result<String, FilesError> {
        match row.get(i) {
            Some(Value::Text(t)) => Ok(t.clone()),
            _ => Err(FilesError::BadReference),
        }
    };
    let int = |i: usize| -> Result<i64, FilesError> {
        match row.get(i) {
            Some(Value::Int(n)) => Ok(*n),
            _ => Err(FilesError::BadReference),
        }
    };
    let digest = match Digest::from_hex(text(F_DIGEST)?.as_bytes()) {
        Some(d) => d,
        None => return Err(FilesError::BadReference),
    };
    let kind = match kind_named(&text(F_KIND)?) {
        Some(k) => k,
        None => return Err(FilesError::BadReference),
    };
    let account = int(F_ACCOUNT)?;
    let size = int(F_SIZE)?;
    if account < 1 || size < 1 {
        return Err(FilesError::BadReference);
    }
    Ok(Blob {
        id: row.id(),
        account: account as u64,
        digest,
        kind,
        size: size as u64,
        name: text(F_NAME)?.into_bytes(),
        field: text(F_FIELD)?,
        visibility: if int(F_PUBLIC)? != 0 { Visibility::Public } else { Visibility::TenantPrivate },
    })
}

/// Uploaded files of one app: blobs in `S`, references in entity `entity` of `Db<B>`.
///
/// Several handles share one database and one store: `files.handle(db.split())` for each
/// (a worker, a second write path).
pub struct Files<B: Backend, S: BlobStore> {
    refs: TenantTable<B>,
    // Reads that need no evidence (public files, reference counts): read-only.
    db: DbReader<B>,
    entity: usize,
    store: S,
    // Shared by every handle made with `handle`: "blob there, then reference" and "reference
    // gone, then blob" never interleave between them. Blob writes happen outside it.
    lock: Arc<Mutex<()>>,
}

/// Where `release` gets the bytes to put back if a save got in while it removed the blob.
enum Source<'a> {
    /// The caller has them (a save whose reference was refused).
    Bytes(&'a [u8]),
    /// Read them from the store before removing (a delete; the blob is the deleted row's).
    Stored(&'a Blob),
}

impl<B: Backend, S: BlobStore> Files<B, S> {
    /// `def` must be `reference_def(..)` as registered in the schema at `entity`.
    pub fn new(db: Db<B>, def: Arc<EntityDef>, entity: usize, store: S) -> Result<Files<B, S>, String> {
        let want = reference_def(&def.name);
        if def.fields.len() != want.fields.len()
            || !def.fields.iter().zip(want.fields.iter()).all(|(a, b)| a.name == b.name && a.nullable == b.nullable)
        {
            return Err(format!("{} is not a files reference entity (use reference_def)", def.name));
        }
        let reader = db.reader();
        let refs = TenantTable::new(db, def, entity, "account", Some("owner"))?;
        Ok(Files { refs, db: reader, entity, store, lock: Arc::new(Mutex::new(())) })
    }

    /// Another handle on the same references, store and critical section, writing through
    /// `db` (pass `db.split()`: the write capability is the caller's to give). Handles can be
    /// moved to other threads and used at the same time.
    pub fn handle(&self, db: Db<B>) -> Result<Files<B, S>, String>
    where
        S: Clone,
    {
        let reader = db.reader();
        let refs = TenantTable::new(db, self.refs.def().clone(), self.entity, "account", Some("owner"))?;
        Ok(Files { refs, db: reader, entity: self.entity, store: self.store.clone(), lock: self.lock.clone() })
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    /// Stores an accepted upload in the evidence's account, owned by its subject.
    ///
    /// Order: put the blob (outside the critical section, so saves write in parallel); then,
    /// inside it, make sure the blob is still there (a delete of the last other reference to
    /// the same content may have removed it), insert the reference, and check once more. The
    /// last check is for handles that do not share the critical section: once the reference
    /// has committed, a removal before the check is repaired here, and one after it is
    /// followed by that delete's recount (`release`), which sees this reference and puts the
    /// bytes back.
    pub fn save(&mut self, allowed: &Allowed, file: &Accepted) -> Result<Blob, FilesError> {
        let (digest, _) = self.store.put(file.content())?;
        let lock = self.lock.clone();
        let _g = lock.lock().map_err(|_| StoreError::Io("lock".to_string()))?;
        if !self.store.contains(&digest)? {
            self.store.put(file.content())?;
        }
        let mut cs = self.refs.for_insert(allowed);
        cs.put(F_FIELD, Value::Text(String::from_utf8_lossy(file.field()).to_string()));
        cs.put(F_DIGEST, Value::Text(String::from_utf8_lossy(&digest.hex()).to_string()));
        cs.put(F_KIND, Value::Text(file.kind().name().to_string()));
        cs.put(F_SIZE, Value::Int(file.len() as i64));
        cs.put(F_NAME, Value::Text(String::from_utf8_lossy(file.filename()).to_string()));
        cs.put(F_PUBLIC, Value::Int(if file.visibility().name() == "public" { 1 } else { 0 }));
        let inserted = match cs.validate() {
            Ok(row) => self.refs.insert(allowed, row),
            Err(issues) => Err(DbError::Invalid(issues)),
        };
        let id = match inserted {
            Ok(id) => id,
            Err(e) => {
                // No reference was stored: drop the blob unless another reference uses it.
                let _ = self.release(&digest, Source::Bytes(file.content()));
                return Err(FilesError::Db(e));
            }
        };
        if !self.store.contains(&digest)? {
            self.store.put(file.content())?;
        }
        Ok(Blob {
            id,
            account: allowed.tenant().account(),
            digest,
            kind: file.kind(),
            size: file.len() as u64,
            name: file.filename().to_vec(),
            field: String::from_utf8_lossy(file.field()).to_string(),
            visibility: file.visibility(),
        })
    }

    /// The file the evidence is about, if it is in the evidence's account.
    pub fn open(&self, allowed: &Allowed) -> Result<Option<Blob>, FilesError> {
        match self.refs.get(allowed)? {
            Some(row) => Ok(Some(blob_of(&row)?)),
            None => Ok(None),
        }
    }

    /// A public file by reference id, with no evidence; `None` for a private one.
    pub fn open_public(&self, id: i64) -> Result<Option<Blob>, FilesError> {
        let entity = self.entity;
        let row = self.db.read(move |tx| tx.get(entity, id))?;
        match row {
            Some(row) => {
                let blob = blob_of(&row)?;
                Ok(if blob.visibility.name() == "public" { Some(blob) } else { None })
            }
            None => Ok(None),
        }
    }

    /// The tenant's files, oldest first.
    pub fn list(&self, tenant: &Tenant) -> Result<Vec<Blob>, FilesError> {
        let rows = self.refs.list(tenant, Filter::And(Vec::new()), vec![(Col::Id, Dir::Asc)])?;
        rows.iter().map(blob_of).collect()
    }

    /// The bytes of a file. Takes a `Blob`, so only something `open`ed can be read.
    pub fn read(&self, blob: &Blob) -> Result<Vec<u8>, FilesError> {
        Ok(self.store.read(blob)?)
    }

    /// Headers and bytes for a download. `want_inline` is honoured only for kinds on the
    /// inline-safe list (images); everything else is an attachment.
    pub fn download(&self, blob: &Blob, want_inline: bool) -> Result<(DownloadHeaders, Vec<u8>), FilesError> {
        let bytes = self.read(blob)?;
        Ok((download_headers(blob.kind, &blob.name, want_inline, blob.visibility), bytes))
    }

    /// Deletes the reference the evidence is about, and the blob when no reference to its
    /// digest is left (in any account). `false`: no such reference in the account.
    pub fn delete(&mut self, allowed: &Allowed) -> Result<bool, FilesError> {
        let lock = self.lock.clone();
        let _g = lock.lock().map_err(|_| StoreError::Io("lock".to_string()))?;
        let blob = match self.refs.get(allowed)? {
            Some(row) => blob_of(&row)?,
            None => return Ok(false),
        };
        if !self.refs.delete(allowed)? {
            return Ok(false);
        }
        self.release(&blob.digest, Source::Stored(&blob))?;
        Ok(true)
    }

    /// Removes the blob of `digest` if no reference (in any account) points at it; `true`
    /// when one was removed. For blobs a crash left without a reference (between a save's
    /// put and its insert, or a delete's row and its blob). Safe while other handles save
    /// the same content: it follows the same protocol as `delete`.
    pub fn collect(&mut self, digest: &Digest) -> Result<bool, FilesError> {
        let lock = self.lock.clone();
        let _g = lock.lock().map_err(|_| StoreError::Io("lock".to_string()))?;
        if self.references(digest)? > 0 || !self.store.contains(digest)? {
            return Ok(false);
        }
        let probe = Blob {
            id: 0,
            account: 0,
            digest: digest.clone(),
            kind: Kind::Pdf,
            size: 0,
            name: Vec::new(),
            field: String::new(),
            visibility: Visibility::TenantPrivate,
        };
        self.release(digest, Source::Stored(&probe))
    }

    /// A reference to `digest` went away (or was never stored): removes the blob if none is
    /// left, without ever leaving a committed reference without its blob. Count; if zero,
    /// keep the bytes, remove the blob, count again (also when the removal reported an error,
    /// which a remote store may give for a removal that took effect); if a save inserted a
    /// reference in between, put the bytes back. The contract a store must meet for this is
    /// in files/USAGE.md ("Save/delete ordering"). `true` when the blob was removed and stayed removed.
    ///
    /// Why it is enough: a save checks its blob after its reference commits, so a removal
    /// before that check is repaired by the save, and a removal after it is followed by this
    /// recount, which sees the reference. A blob that cannot be read (missing: nothing to
    /// remove) is left alone; a corrupt one is removed and cannot be put back.
    fn release(&self, digest: &Digest, source: Source) -> Result<bool, FilesError> {
        if self.references(digest)? > 0 {
            return Ok(false);
        }
        let read;
        let held: Option<&[u8]> = match source {
            Source::Bytes(b) => Some(b),
            Source::Stored(blob) => match self.store.read(blob) {
                Ok(b) => {
                    read = b;
                    Some(read.as_slice())
                }
                Err(StoreError::Missing) => return Ok(false),
                Err(StoreError::Corrupt) => None,
                Err(e) => return Err(FilesError::Store(e)),
            },
        };
        // A removal that reports an error may still have taken effect (a remote store whose
        // answer was lost, or that applies the request later), so the recount runs either way.
        let removal = self.store.remove(digest);
        if self.references(digest)? == 0 {
            return removal.map_err(FilesError::Store);
        }
        // A save of the same content committed its reference meanwhile.
        if let Some(bytes) = held {
            if !self.store.contains(digest)? {
                self.store.put(bytes)?;
            }
        }
        removal.map_err(FilesError::Store)?;
        Ok(false)
    }

    /// How many references (in all accounts) point at `digest`.
    pub fn references(&self, digest: &Digest) -> Result<u64, FilesError> {
        let entity = self.entity;
        let hex = Value::Text(String::from_utf8_lossy(&digest.hex()).to_string());
        let n = self.db.read(move |tx| {
            tx.count(entity, Filter::Cmp { col: Col::Field(F_DIGEST), op: CmpOp::Eq, value: hex.clone() })
        })?;
        Ok(n)
    }
}

// ------------------------------------------------------------------ describe

fn jstr(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

fn kinds_of(d: &cascabel_files::UploadDecl) -> Vec<Kind> {
    ALL_KINDS.iter().copied().filter(|k| d.kinds().allows(*k)).collect()
}

/// A Markdown table of what an upload form accepts (for docs and for agents).
pub fn describe_markdown(uploads: &Uploads) -> String {
    let mut out = String::new();
    out.push_str("| field | kinds (sniffed) | max bytes | visibility | served inline |\n");
    out.push_str("|---|---|---|---|---|\n");
    for d in uploads.decls() {
        let kinds = kinds_of(d);
        let names: Vec<&str> = kinds.iter().map(|k| k.name()).collect();
        let inline: Vec<&str> = kinds.iter().filter(|k| k.inline_safe()).map(|k| k.name()).collect();
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            String::from_utf8_lossy(d.field()),
            names.join(", "),
            d.max_bytes(),
            d.visibility().name(),
            if inline.is_empty() { "none".to_string() } else { inline.join(", ") }
        ));
    }
    out.push_str(&format!(
        "\nPlain fields: at most {}, each at most {} bytes. Body limit: {} bytes, {} parts.\n",
        uploads.text_fields(),
        uploads.text_bytes(),
        uploads.limits().max_total(),
        uploads.limits().max_parts()
    ));
    out
}

/// The same as JSON, encoded with cascabel_json.
pub fn describe_json(uploads: &Uploads) -> Vec<u8> {
    let mut decls = Vec::new();
    for d in uploads.decls() {
        let kinds = kinds_of(d);
        decls.push(Json::Object(vec![
            member("field", jstr(&String::from_utf8_lossy(d.field()))),
            member("kinds", Json::Array(kinds.iter().map(|k| jstr(k.name())).collect())),
            member("mime", Json::Array(kinds.iter().map(|k| Json::Str(k.mime().to_vec())).collect())),
            member("max_bytes", Json::Number(Number::from_u64(d.max_bytes()))),
            member("visibility", jstr(d.visibility().name())),
            member("inline", Json::Array(kinds.iter().filter(|k| k.inline_safe()).map(|k| jstr(k.name())).collect())),
        ]));
    }
    let limits = uploads.limits();
    let doc = Json::Object(vec![
        member("crate", jstr("cascabel_files")),
        member("uploads", Json::Array(decls)),
        member("text_fields", Json::Number(Number::from_u64(uploads.text_fields() as u64))),
        member("text_bytes", Json::Number(Number::from_u64(uploads.text_bytes() as u64))),
        member("max_parts", Json::Number(Number::from_u64(limits.max_parts() as u64))),
        member("max_body_bytes", Json::Number(Number::from_u64(limits.max_total() as u64))),
        member("sniffing", jstr("magic bytes only; client Content-Type and extension are ignored")),
        member(
            "headers",
            Json::Array(vec![
                jstr("X-Content-Type-Options: nosniff"),
                jstr("Content-Security-Policy: default-src 'none'; sandbox"),
                jstr("Cross-Origin-Resource-Policy: same-origin"),
                jstr("Content-Disposition: attachment unless the kind is an image and inline was asked"),
            ]),
        ),
    ]);
    cascabel_json::encode(&doc)
}
