//! Self-check of cascabel_files_store (Rust dialect; `files_store_check`).
//!
//! Disk layout and atomic writes, dedupe, digest-checked reads, tenant scoping of
//! references, deletion by reference count, public versus private lookups, concurrent
//! identical uploads from threads, and the describe() output. Uses a scratch directory
//! given as the first argument (default: ./files_store_check.d), which it empties first.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use cascabel_authz::{authorize, issue_session, open_session, Allowed, Hmac, Policy, Rule, Subject, Target, ANY_ROLE};
use cascabel_files::{blob_path, receive, Digest, Kind, Root, UploadDecl, Uploads, MB};
use cascabel_files_store::{describe_json, describe_markdown, reference_def, Blob, BlobStore, DiskStore, Files, MemStore, StoreError};
use db_query::MigratePolicy;
use db_runtime::{default_config, Db};
use db_schema::Schema;
use db_sqlite::MemBackend;

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

const FILE: u8 = 9;
const CREATE: u8 = 1;
const READ: u8 = 2;
const DELETE: u8 = 3;

fn policy() -> Policy {
    Policy::new(vec![
        Rule { resource: FILE, action: CREATE, role: ANY_ROLE, owner_only: false },
        Rule { resource: FILE, action: READ, role: ANY_ROLE, owner_only: false },
        Rule { resource: FILE, action: DELETE, role: ANY_ROLE, owner_only: true },
    ])
}

fn subject(principal: u64, account: u64) -> Subject {
    let key = Hmac::new(b"0123456789abcdef0123456789abcdef");
    let cookie = issue_session(&key, &[7u8; 16], principal, account, 1, 2000);
    match open_session(&key, &cookie, 1000) {
        Some(o) => o.subject(),
        None => panic!("subject"),
    }
}

fn create(principal: u64, account: u64) -> Allowed {
    let s = subject(principal, account);
    let t = Target { resource: FILE, action: CREATE, object: 0, account, owner: principal };
    match authorize(&policy(), s, t) {
        Some(a) => a,
        None => panic!("create evidence"),
    }
}

/// Evidence about reference `id`, as the router's object guard would make it from
/// `locate`; here the test says where the row is, to try lying about it.
fn about(principal: u64, account: u64, action: u8, id: i64, row_account: u64, row_owner: u64) -> Option<Allowed> {
    let s = subject(principal, account);
    let t = Target { resource: FILE, action, object: id as u64, account: row_account, owner: row_owner };
    authorize(&policy(), s, t)
}

fn png(tag: &[u8]) -> Vec<u8> {
    let mut v = vec![137u8, 80, 78, 71, 13, 10, 26, 10];
    v.extend_from_slice(tag);
    v
}

fn accepted(uploads: &Uploads, field: &'static [u8], name: &[u8], content: &[u8]) -> cascabel_files::Accepted {
    // Built by hand, not with `encode`: a client may send any filename bytes.
    let mut body = b"--t\r\nContent-Disposition: form-data; name=\"".to_vec();
    body.extend_from_slice(field);
    body.extend_from_slice(b"\"; filename=\"");
    body.extend_from_slice(name);
    body.extend_from_slice(b"\"\r\nContent-Type: application/octet-stream\r\n\r\n");
    body.extend_from_slice(content);
    body.extend_from_slice(b"\r\n--t--\r\n");
    match receive(uploads, b"multipart/form-data; boundary=t", &body) {
        Ok(r) => match r.into_files().pop() {
            Some(a) => a,
            None => panic!("no file"),
        },
        Err(e) => panic!("receive {}", e.code()),
    }
}

fn open_files<S: BlobStore>(store: S) -> Files<MemBackend, S> {
    let def = reference_def("upload");
    let schema = match Schema::new(vec![def]) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    };
    let mut db = match Db::open(MemBackend::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("db"),
    };
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    let def = match db.schema().entity(0) {
        Some(d) => d.clone(),
        None => panic!("entity"),
    };
    match Files::new(db, def, 0, store) {
        Ok(f) => f,
        Err(e) => panic!("files: {}", e),
    }
}

fn uploads() -> Uploads {
    match Uploads::new(&[
        UploadDecl::private(b"receipt", &[Kind::Pdf, Kind::Png], 5 * MB),
        UploadDecl::public(b"avatar", &[Kind::Png, Kind::Jpeg], 2 * MB),
    ]) {
        Ok(u) => u,
        Err(e) => panic!("decls {}", e.code()),
    }
}

fn check_disk(c: &mut Checks, dir: &str) {
    let _ = std::fs::remove_dir_all(dir);
    let root = match Root::new(format!("{}/blobs", dir).as_bytes()) {
        Some(r) => r,
        None => panic!("root {}", dir),
    };
    let store = match DiskStore::open(root) {
        Ok(s) => s,
        Err(e) => panic!("open {}", e.code()),
    };
    let content = b"%PDF-1.7 hello".to_vec();
    let (d, fresh) = match store.put(&content) {
        Ok(x) => x,
        Err(e) => panic!("put {}", e.code()),
    };
    c.check(fresh, "first put is fresh");
    let path = String::from_utf8_lossy(&blob_path(store.root(), &d)).to_string();
    c.check(std::fs::read(&path).map(|b| b == content).unwrap_or(false), "blob is at blob_path");
    let hex = String::from_utf8_lossy(&d.hex()).to_string();
    c.check(path.ends_with(&format!("/{}/{}/{}", &hex[0..2], &hex[2..4], hex)), "fan-out aa/bb/hex");
    match store.put(&content) {
        Ok((d2, fresh2)) => c.check(d2.same(&d) && !fresh2, "second put dedupes"),
        Err(_) => c.check(false, "second put"),
    }
    let tmp_left = std::fs::read_dir(format!("{}/blobs/tmp", dir)).map(|r| r.count()).unwrap_or(99);
    c.check(tmp_left == 0, "no temp files left behind");
    c.check(store.contains(&d).unwrap_or(false), "contains");
    c.check(store.remove(&d).unwrap_or(false), "remove");
    c.check(!store.contains(&d).unwrap_or(true), "gone");
    c.check(!store.remove(&d).unwrap_or(true), "second remove is false");
    // a digest that is not of real content: path still under the root, nothing there
    if let Some(fake) = Digest::from_hex(b"0000000000000000000000000000000000000000000000000000000000000000") {
        c.check(!store.contains(&fake).unwrap_or(true), "unknown digest is absent");
    }
    println!("disk store                   ok");
}

fn check_files<S: BlobStore>(c: &mut Checks, files: &mut Files<MemBackend, S>, label: &str) {
    let u = uploads();
    let receipt = accepted(&u, b"receipt", b"../../etc/passwd.pdf", b"%PDF-1.7 receipt one");
    let a1 = create(10, 1);
    let b1 = match files.save(&a1, &receipt) {
        Ok(b) => b,
        Err(e) => panic!("{} save {}", label, e.code()),
    };
    c.check(b1.name() == b"passwd.pdf", "stored name is the sanitised one");
    c.check(b1.kind().name() == "pdf" && b1.account() == 1, "blob kind and account");
    c.check(files.references(b1.digest()).unwrap_or(0) == 1, "one reference");

    // same bytes saved by another tenant: one blob, two references
    let a2 = create(20, 2);
    let b2 = match files.save(&a2, &receipt) {
        Ok(b) => b,
        Err(e) => panic!("save 2 {}", e.code()),
    };
    c.check(b2.digest().same(b1.digest()) && b2.id() != b1.id(), "dedupe across tenants, separate references");
    c.check(files.references(b1.digest()).unwrap_or(0) == 2, "two references");

    // reads need evidence about the right row in the right account
    match about(10, 1, READ, b1.id(), 1, 10) {
        Some(ev) => match files.open(&ev) {
            Ok(Some(b)) => c.check(files.read(&b).map(|x| x == receipt.content()).unwrap_or(false), "owner reads back"),
            _ => c.check(false, "owner opens"),
        },
        None => c.check(false, "read evidence"),
    }
    // tenant 2 asks for tenant 1's row while lying that it is in account 2
    match about(20, 2, READ, b1.id(), 2, 20) {
        Some(ev) => c.check(matches!(files.open(&ev), Ok(None)), "cross-tenant open finds nothing"),
        None => c.check(false, "lying evidence still authorizes; the table must refuse"),
    }
    c.check(about(20, 2, READ, b1.id(), 1, 10).is_none(), "honest cross-tenant evidence is refused by authz");
    c.check(files.list(&a1.tenant()).map(|v| v.len() == 1).unwrap_or(false), "tenant 1 lists one file");
    // private files are not public
    c.check(matches!(files.open_public(b1.id()), Ok(None)), "private file is not public");

    // public avatar
    let avatar = accepted(&u, b"avatar", b"me.png", &png(b"face"));
    let pa = match files.save(&a1, &avatar) {
        Ok(b) => b,
        Err(e) => panic!("avatar {}", e.code()),
    };
    match files.open_public(pa.id()) {
        Ok(Some(b)) => match files.download(&b, true) {
            Ok((h, bytes)) => {
                c.check(bytes == avatar.content(), "public download bytes");
                c.check(h.disposition().starts_with(b"inline;"), "png inline");
                c.check(h.cache_control().starts_with(b"public"), "public cache");
                c.check(h.content_type() == b"image/png", "png type");
            }
            Err(_) => c.check(false, "download"),
        },
        _ => c.check(false, "open_public"),
    }
    match about(10, 1, READ, b1.id(), 1, 10).and_then(|ev| files.open(&ev).ok().flatten()) {
        Some(b) => match files.download(&b, true) {
            Ok((h, _)) => c.check(h.disposition().starts_with(b"attachment;") && h.cache_control() == b"private, no-store", "pdf is an attachment, private"),
            Err(_) => c.check(false, "pdf download"),
        },
        None => c.check(false, "pdf open"),
    }

    // deletion: owner-only; blob stays while another reference remains
    c.check(about(11, 1, DELETE, b1.id(), 1, 10).is_none(), "non-owner may not delete");
    match about(20, 2, DELETE, b1.id(), 2, 20) {
        Some(ev) => c.check(matches!(files.delete(&ev), Ok(false)), "cross-tenant delete does nothing"),
        None => c.check(false, "delete evidence"),
    }
    match about(10, 1, DELETE, b1.id(), 1, 10) {
        Some(ev) => c.check(matches!(files.delete(&ev), Ok(true)), "owner deletes"),
        None => c.check(false, "delete evidence 1"),
    }
    c.check(files.store().contains(b1.digest()).unwrap_or(false), "blob kept: tenant 2 still refers to it");
    match about(20, 2, DELETE, b2.id(), 2, 20) {
        Some(ev) => c.check(matches!(files.delete(&ev), Ok(true)), "tenant 2 deletes"),
        None => c.check(false, "delete evidence 2"),
    }
    c.check(!files.store().contains(b1.digest()).unwrap_or(true), "last reference gone: blob removed");
    match about(10, 1, READ, b1.id(), 1, 10) {
        Some(ev) => c.check(matches!(files.open(&ev), Ok(None)), "deleted reference does not open"),
        None => c.check(false, "evidence"),
    }
    println!("files over {:<17} ok", label);
}

struct SharedDisk(Arc<DiskStore>);

impl BlobStore for SharedDisk {
    fn put(&self, content: &[u8]) -> Result<(Digest, bool), StoreError> {
        self.0.put(content)
    }
    fn read(&self, blob: &Blob) -> Result<Vec<u8>, StoreError> {
        self.0.read(blob)
    }
    fn remove(&self, digest: &Digest) -> Result<bool, StoreError> {
        self.0.remove(digest)
    }
    fn contains(&self, digest: &Digest) -> Result<bool, StoreError> {
        self.0.contains(digest)
    }
}

fn check_concurrent(c: &mut Checks, dir: &str) {
    let root = match Root::new(format!("{}/conc", dir).as_bytes()) {
        Some(r) => r,
        None => panic!("root"),
    };
    let store = Arc::new(match DiskStore::open(root) {
        Ok(s) => s,
        Err(_) => panic!("open"),
    });
    let def = reference_def("upload");
    let schema = match Schema::new(vec![def]) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    };
    let mut db = match Db::open(MemBackend::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("db"),
    };
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    let def = match db.schema().entity(0) {
        Some(d) => d.clone(),
        None => panic!("entity"),
    };

    let u = Arc::new(uploads());
    let mut content = b"%PDF-1.7 ".to_vec();
    content.extend(std::iter::repeat(b'z').take(200_000));
    let content = Arc::new(content);
    let mut handles = Vec::new();
    // Genuine multi-threaded concurrency: each worker thread owns its own `Files` via
    // `db.split()` (separate write handle on the same Db pool) and shares `DiskStore`, with
    // NO `Mutex` serializing `Files::save`.
    for t in 0..8u64 {
        let thread_db = db.split();
        let thread_def = def.clone();
        let thread_store = SharedDisk(store.clone());
        let u = u.clone();
        let content = content.clone();
        handles.push(std::thread::spawn(move || {
            let mut files = match Files::new(thread_db, thread_def, 0, thread_store) {
                Ok(f) => f,
                Err(e) => panic!("thread files: {}", e),
            };
            let mut same_ids = Vec::new();
            for _ in 0..5 {
                let a = accepted(&u, b"receipt", b"same.pdf", &content);
                match files.save(&create(100 + t, 1 + t % 3), &a) {
                    Ok(b) => same_ids.push((b.id(), 1 + t % 3, 100 + t)),
                    Err(e) => panic!("concurrent save {}", e.code()),
                }
            }
            let mut unique_ids = Vec::new();
            for k in 0..2u64 {
                let payload = png(&[t as u8, k as u8, 42]);
                let a = accepted(&u, b"avatar", b"tile.png", &payload);
                match files.save(&create(100 + t, 1 + t % 3), &a) {
                    Ok(b) => unique_ids.push((b.id(), 1 + t % 3, 100 + t, payload)),
                    Err(e) => panic!("concurrent unique save {}", e.code()),
                }
            }
            (same_ids, unique_ids)
        }));
    }
    let mut all_same = Vec::new();
    let mut all_unique = Vec::new();
    for h in handles {
        match h.join() {
            Ok((s, uniq)) => {
                all_same.extend(s);
                all_unique.extend(uniq);
            }
            Err(_) => c.check(false, "thread"),
        }
    }
    let mut files = match Files::new(db.split(), def.clone(), 0, SharedDisk(store.clone())) {
        Ok(f) => f,
        Err(e) => panic!("coord files: {}", e),
    };
    let d = Digest::of(&content);
    c.check(all_same.len() == 40 && all_unique.len() == 16, "40 shared + 16 distinct concurrent saves");
    c.check(files.references(&d).unwrap_or(0) == 40, "40 references to one deduplicated digest");
    let tmp_left = std::fs::read_dir(format!("{}/conc/tmp", dir)).map(|r| r.count()).unwrap_or(99);
    c.check(tmp_left == 0, "no temp files after concurrent saves");
    // Verify zero corruption and zero lost rows on read-back across all 56 saves.
    let mut read_ok = true;
    for &(id, account, owner) in &all_same {
        let ev = about(owner, account, READ, id, account, owner).unwrap();
        match files.open(&ev).ok().flatten().and_then(|b| files.read(&b).ok()) {
            Some(bytes) if bytes == *content => {}
            _ => read_ok = false,
        }
    }
    for (id, account, owner, expected) in &all_unique {
        let ev = about(*owner, *account, READ, *id, *account, *owner).unwrap();
        match files.open(&ev).ok().flatten().and_then(|b| files.read(&b).ok()) {
            Some(bytes) if bytes == *expected => {}
            _ => read_ok = false,
        }
    }
    c.check(read_ok, "all 56 concurrently saved blobs read back byte-for-byte");

    // Delete concurrently across separate `Files` handles via `db.split()`; last reference removes the blob.
    let mut handles = Vec::new();
    for chunk in all_same.chunks(5) {
        let thread_db = db.split();
        let thread_def = def.clone();
        let thread_store = SharedDisk(store.clone());
        let chunk = chunk.to_vec();
        handles.push(std::thread::spawn(move || {
            let mut files = Files::new(thread_db, thread_def, 0, thread_store).unwrap();
            let mut ok = 0;
            for (id, account, owner) in chunk {
                if let Some(ev) = about(owner, account, DELETE, id, account, owner) {
                    if matches!(files.delete(&ev), Ok(true)) {
                        ok += 1;
                    }
                }
            }
            ok
        }));
    }
    let mut deleted = 0;
    for h in handles {
        deleted += h.join().unwrap_or(0);
    }
    c.check(deleted == 40, "40 concurrent deletes via db.split()");
    c.check(files.references(&d).unwrap_or(1) == 0, "no references left");
    c.check(!files.store().contains(&d).unwrap_or(true), "blob removed after the last delete");
    for (id, account, owner, expected) in &all_unique {
        if let Some(ev) = about(*owner, *account, DELETE, *id, *account, *owner) {
            let _ = files.delete(&ev);
        }
        let ud = Digest::of(expected);
        c.check(!files.store().contains(&ud).unwrap_or(true), "distinct blob removed");
    }
    drop(files);
    db.shutdown();
    println!("concurrent identical uploads ok");
}

// ------------------------------------------------------------ save/delete churn

/// A `DiskStore` shared by several `Files` handles (each on its own `db.split()`), with a
/// pause after `put` returns that the test can switch on: it widens the window between a
/// save's blob and its reference row, where a concurrent delete of the same content lands.
///
/// `hold` (for the deterministic case): while it is 1, the next `put` to return sets
/// `arrived` to 1 and waits until `hold` is 0 again.
#[derive(Clone)]
struct Pausing {
    disk: Arc<DiskStore>,
    pause_ms: Arc<AtomicU64>,
    hold: Arc<AtomicU64>,
    arrived: Arc<AtomicU64>,
    // The same for the next `read` (a delete reads the bytes it may have to put back).
    read_hold: Arc<AtomicU64>,
    read_arrived: Arc<AtomicU64>,
    // While 1: `remove` removes the blob and then reports an error, as a remote store whose
    // answer was lost does.
    remove_fails: Arc<AtomicU64>,
}

impl Pausing {
    fn new(disk: Arc<DiskStore>, pause_ms: u64) -> Pausing {
        Pausing {
            disk,
            pause_ms: Arc::new(AtomicU64::new(pause_ms)),
            hold: Arc::new(AtomicU64::new(0)),
            arrived: Arc::new(AtomicU64::new(0)),
            read_hold: Arc::new(AtomicU64::new(0)),
            read_arrived: Arc::new(AtomicU64::new(0)),
            remove_fails: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl BlobStore for Pausing {
    fn put(&self, content: &[u8]) -> Result<(Digest, bool), StoreError> {
        let r = self.disk.put(content);
        let pause = self.pause_ms.load(Ordering::SeqCst);
        if pause > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pause));
        }
        if self.hold.load(Ordering::SeqCst) == 1 && self.arrived.swap(1, Ordering::SeqCst) == 0 {
            while self.hold.load(Ordering::SeqCst) == 1 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        r
    }
    fn read(&self, blob: &Blob) -> Result<Vec<u8>, StoreError> {
        let r = self.disk.read(blob);
        if self.read_hold.load(Ordering::SeqCst) == 1 && self.read_arrived.swap(1, Ordering::SeqCst) == 0 {
            while self.read_hold.load(Ordering::SeqCst) == 1 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        r
    }
    fn remove(&self, digest: &Digest) -> Result<bool, StoreError> {
        let r = self.disk.remove(digest);
        if self.remove_fails.load(Ordering::SeqCst) == 1 {
            return Err(StoreError::Io("answer lost".to_string()));
        }
        r
    }
    fn contains(&self, digest: &Digest) -> Result<bool, StoreError> {
        self.disk.contains(digest)
    }
}

/// One database and `n` `Files` handles on it, each with its own write handle (`db.split()`).
/// `shared`: every handle after the first comes from `Files::handle` (one critical section);
/// otherwise each is its own `Files::new`, as two processes on one root and one database are.
fn open_handles<S: BlobStore + Clone>(store: S, n: usize, shared: bool) -> (Db<MemBackend>, Vec<Files<MemBackend, S>>) {
    let schema = match Schema::new(vec![reference_def("upload")]) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    };
    let mut db = match Db::open(MemBackend::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("db"),
    };
    if db.migrate(MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    let def = match db.schema().entity(0) {
        Some(d) => d.clone(),
        None => panic!("entity"),
    };
    let mut out: Vec<Files<MemBackend, S>> = Vec::new();
    for _ in 0..n {
        let made = match out.first() {
            Some(first) if shared => first.handle(db.split()),
            _ => Files::new(db.split(), def.clone(), 0, store.clone()),
        };
        match made {
            Ok(f) => out.push(f),
            Err(e) => panic!("files: {}", e),
        }
    }
    (db, out)
}

fn pdf(tag: &str, size: usize) -> Vec<u8> {
    let mut v = format!("%PDF-1.7 {} ", tag).into_bytes();
    v.extend(std::iter::repeat(b'z').take(size));
    v
}

type Ref = (i64, u64, u64);

/// Every reference in `ids` opens and reads back exactly `content` (no torn or missing blob).
fn all_readable<S: BlobStore>(files: &Files<MemBackend, S>, ids: &[Ref], content: &[u8]) -> bool {
    ids.iter().all(|(id, account, owner)| match about(*owner, *account, READ, *id, *account, *owner) {
        Some(ev) => match files.open(&ev) {
            Ok(Some(b)) => matches!(files.read(&b), Ok(ref bytes) if bytes.as_slice() == content),
            _ => false,
        },
        None => false,
    })
}

fn delete_refs<S: BlobStore>(files: &mut Files<MemBackend, S>, ids: &[Ref]) -> u64 {
    let mut ok = 0;
    for (id, account, owner) in ids {
        if let Some(ev) = about(*owner, *account, DELETE, *id, *account, *owner) {
            if matches!(files.delete(&ev), Ok(true)) {
                ok += 1;
            }
        }
    }
    ok
}

/// Each handle, on its own thread, saves `content`, reads it back at once and deletes it,
/// `rounds` times, and keeps its last upload. Returns the handles, the kept references, and
/// how many saves that had returned did not read back at once.
fn churn<S: BlobStore + 'static>(writers: Vec<Files<MemBackend, S>>, u: &Arc<Uploads>, content: &Arc<Vec<u8>>, rounds: u32) -> (Vec<Files<MemBackend, S>>, Vec<Ref>, u64) {
    let unreadable = Arc::new(AtomicU64::new(0));
    let mut threads = Vec::new();
    for (t, mut files) in writers.into_iter().enumerate() {
        let (u, x, unreadable) = (u.clone(), content.clone(), unreadable.clone());
        let t = t as u64;
        threads.push(std::thread::spawn(move || {
            let mut kept = Vec::new();
            for round in 0..rounds {
                let a = accepted(&u, b"receipt", b"x.pdf", &x);
                let b = match files.save(&create(200 + t, 1), &a) {
                    Ok(b) => b,
                    Err(e) => panic!("interleaved save {}", e.code()),
                };
                if !matches!(files.read(&b), Ok(ref bytes) if bytes.as_slice() == x.as_slice()) {
                    unreadable.fetch_add(1, Ordering::SeqCst);
                }
                if round + 1 == rounds {
                    kept.push((b.id(), 1u64, 200 + t));
                } else {
                    match about(200 + t, 1, DELETE, b.id(), 1, 200 + t) {
                        Some(ev) => {
                            if !matches!(files.delete(&ev), Ok(true)) {
                                panic!("interleaved delete");
                            }
                        }
                        None => panic!("evidence"),
                    }
                }
            }
            (files, kept)
        }));
    }
    let mut writers = Vec::new();
    let mut kept = Vec::new();
    for h in threads {
        match h.join() {
            Ok((f, k)) => {
                writers.push(f);
                kept.extend(k);
            }
            Err(_) => panic!("churn thread"),
        }
    }
    (writers, kept, unreadable.load(Ordering::SeqCst))
}

/// Saves and deletes of the same content interleaved over eight handles on eight threads
/// (25 rounds each: 200 saves), with a pause between each save's blob and its reference row,
/// so one handle's delete of the last reference lands inside another's save.
///
/// Regression test for the blob-removal race: a delete counted zero references, then removed
/// the blob that a save on another handle had just put and was about to reference, leaving a
/// committed reference without its blob (on the code before the fix: dozens of the 200 saves
/// did not read back, and kept references stayed unreadable after the writers stopped).
fn check_churn(c: &mut Checks, dir: &str, shared: bool) {
    let label = if shared { "shared" } else { "independent" };
    let root = match Root::new(format!("{}/churn-{}", dir, label).as_bytes()) {
        Some(r) => r,
        None => panic!("root"),
    };
    let disk = match DiskStore::open(root) {
        Ok(s) => Arc::new(s),
        Err(_) => panic!("open"),
    };
    let store = Pausing::new(disk.clone(), 2);
    let pause = store.pause_ms.clone();
    let (mut db, mut writers) = open_handles(store, 9, shared);
    let mut look = match writers.pop() {
        Some(f) => f,
        None => panic!("handles"),
    };
    let u = Arc::new(uploads());
    let x = Arc::new(pdf(label, 20_000));
    let d_x = Digest::of(&x);
    let (writers, kept, lost) = churn(writers, &u, &x, 25);
    pause.store(0, Ordering::SeqCst);
    println!("churn over {} handles: {} of 200 saves did not read back at once", label, lost);
    if shared {
        c.check(lost == 0, "shared handles: every save that returned reads back at once");
    }
    c.check(kept.len() == 8 && look.references(&d_x).unwrap_or(0) == 8, "churn: 8 kept references");
    c.check(all_readable(&look, &kept, &x), "churn: every kept reference reads back once the writers stop");
    let tmp_left = std::fs::read_dir(format!("{}/churn-{}/tmp", dir, label)).map(|r| r.count()).unwrap_or(99);
    c.check(tmp_left == 0, "churn: no temp files");
    c.check(delete_refs(&mut look, &kept) == 8 && look.references(&d_x).unwrap_or(1) == 0, "churn: kept references deleted");
    c.check(!disk.contains(&d_x).unwrap_or(true), "churn: no orphaned blob after the final deletes");
    drop(writers);
    drop(look);
    db.shutdown();
    println!("save/delete churn ({:<11}) ok", label);
}

/// The same race, made deterministic: handle B holds the only reference to some content;
/// handle A starts a save of the same content and is stopped right after its blob `put`;
/// B deletes its reference (count zero, blob removed); A goes on and commits its reference.
/// A's blob must read back, at once and afterwards.
fn check_delete_under_save(c: &mut Checks, dir: &str, shared: bool) {
    let label = if shared { "shared" } else { "independent" };
    let root = match Root::new(format!("{}/under-{}", dir, label).as_bytes()) {
        Some(r) => r,
        None => panic!("root"),
    };
    let disk = match DiskStore::open(root) {
        Ok(s) => Arc::new(s),
        Err(_) => panic!("open"),
    };
    let store = Pausing::new(disk.clone(), 0);
    let (hold, arrived) = (store.hold.clone(), store.arrived.clone());
    let (mut db, mut hs) = open_handles(store, 2, shared);
    let mut a = match hs.pop() {
        Some(f) => f,
        None => panic!("handles"),
    };
    let mut b = match hs.pop() {
        Some(f) => f,
        None => panic!("handles"),
    };
    let u = Arc::new(uploads());
    let x = Arc::new(pdf(&format!("under-{}", label), 5_000));
    let d_x = Digest::of(&x);
    let first = match b.save(&create(301, 1), &accepted(&u, b"receipt", b"b.pdf", &x)) {
        Ok(blob) => blob,
        Err(e) => panic!("save b {}", e.code()),
    };
    hold.store(1, Ordering::SeqCst);
    let (u2, x2) = (u.clone(), x.clone());
    let saving = std::thread::spawn(move || {
        let r = a.save(&create(302, 1), &accepted(&u2, b"receipt", b"a.pdf", &x2));
        let at_once = match &r {
            Ok(blob) => matches!(a.read(blob), Ok(ref bytes) if bytes.as_slice() == x2.as_slice()),
            Err(_) => false,
        };
        (a, r.map(|blob| blob.id()).ok(), at_once)
    });
    while arrived.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let deleted = match about(301, 1, DELETE, first.id(), 1, 301) {
        Some(ev) => matches!(b.delete(&ev), Ok(true)),
        None => false,
    };
    hold.store(0, Ordering::SeqCst);
    let (a, id, at_once) = match saving.join() {
        Ok(v) => v,
        Err(_) => panic!("saving thread"),
    };
    c.check(deleted, "delete under save: B's reference deleted");
    c.check(id.is_some() && b.references(&d_x).unwrap_or(0) == 1, "delete under save: A's reference committed");
    c.check(at_once, "delete under save: A's save reads back at once");
    let later = match id {
        Some(id) => all_readable(&b, &[(id, 1, 302)], &x),
        None => false,
    };
    c.check(later, "delete under save: A's reference reads back afterwards");
    drop(a);
    drop(b);
    db.shutdown();
    println!("delete under save ({:<11}) ok", label);
}

/// What a crash leaves, and how it is cleaned: a blob with no reference (a crash between a
/// save's put and its insert, or between a delete's row and its blob) and a temp file (a
/// crash between create and rename). Uses `Arc<DiskStore>` as the shared store directly.
/// A delete whose blob removal takes effect but reports an error (a remote store's lost
/// answer) must still recount. Schedule over two handles without a shared critical section:
/// delete D (handle B) counts zero references and is stopped before its removal; save S
/// (handle A) of the same content runs to the end (its re-check finds the blob); D removes the
/// blob, gets an error, and must recount, see S's reference and put the bytes back.
fn check_failed_removal(c: &mut Checks, dir: &str) {
    let root = match Root::new(format!("{}/failed-removal", dir).as_bytes()) {
        Some(r) => r,
        None => panic!("root"),
    };
    let disk = match DiskStore::open(root) {
        Ok(s) => Arc::new(s),
        Err(_) => panic!("open"),
    };
    let store = Pausing::new(disk.clone(), 0);
    let (read_hold, read_arrived, remove_fails) = (store.read_hold.clone(), store.read_arrived.clone(), store.remove_fails.clone());
    let (mut db, mut hs) = open_handles(store, 2, false);
    let mut a = match hs.pop() {
        Some(f) => f,
        None => panic!("handles"),
    };
    let mut b = match hs.pop() {
        Some(f) => f,
        None => panic!("handles"),
    };
    let u = uploads();
    let x = pdf("failed-removal", 5_000);
    let d_x = Digest::of(&x);
    let first = match b.save(&create(401, 1), &accepted(&u, b"receipt", b"b.pdf", &x)) {
        Ok(blob) => blob,
        Err(e) => panic!("save b {}", e.code()),
    };
    read_hold.store(1, Ordering::SeqCst);
    remove_fails.store(1, Ordering::SeqCst);
    let deleting = std::thread::spawn(move || {
        let r = match about(401, 1, DELETE, first.id(), 1, 401) {
            Some(ev) => b.delete(&ev).map_err(|e| e.code()),
            None => Err("evidence"),
        };
        (b, r)
    });
    while read_arrived.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let saved = a.save(&create(402, 1), &accepted(&u, b"receipt", b"a.pdf", &x));
    read_hold.store(0, Ordering::SeqCst);
    let (b, deleted) = match deleting.join() {
        Ok(v) => v,
        Err(_) => panic!("deleting thread"),
    };
    remove_fails.store(0, Ordering::SeqCst);
    c.check(saved.is_ok() && b.references(&d_x).unwrap_or(0) == 1, "failed removal: S's reference committed");
    c.check(deleted.is_err(), "failed removal: the delete reports the store's error");
    let later = match &saved {
        Ok(blob) => matches!(a.read(blob), Ok(ref bytes) if bytes.as_slice() == x.as_slice()),
        Err(_) => false,
    };
    c.check(later, "failed removal: S's reference still reads back (the delete recounted)");
    drop(a);
    drop(b);
    db.shutdown();
    println!("failed removal recount       ok");
}

fn check_crash_leftovers(c: &mut Checks, dir: &str) {
    let root = match Root::new(format!("{}/crash", dir).as_bytes()) {
        Some(r) => r,
        None => panic!("root"),
    };
    let disk = match DiskStore::open(root) {
        Ok(s) => Arc::new(s),
        Err(_) => panic!("open"),
    };
    let (mut db, mut hs) = open_handles(disk.clone(), 2, true);
    let mut other = match hs.pop() {
        Some(f) => f,
        None => panic!("handles"),
    };
    let mut files = match hs.pop() {
        Some(f) => f,
        None => panic!("handles"),
    };
    let u = uploads();
    let orphan = pdf("orphan", 1000);
    let (d, _) = match disk.put(&orphan) {
        Ok(x) => x,
        Err(_) => panic!("put"),
    };
    c.check(matches!(files.collect(&d), Ok(true)) && !disk.contains(&d).unwrap_or(true), "collect removes an unreferenced blob");
    c.check(matches!(files.collect(&d), Ok(false)), "collect of an absent blob is false");
    let kept = match other.save(&create(5, 2), &accepted(&u, b"receipt", b"k.pdf", &orphan)) {
        Ok(b) => b,
        Err(_) => panic!("save"),
    };
    c.check(matches!(files.collect(&d), Ok(false)) && disk.contains(&d).unwrap_or(false), "collect keeps a referenced blob");
    c.check(matches!(files.read(&kept), Ok(ref b) if b.as_slice() == orphan.as_slice()), "the referenced blob still reads");
    let stale = format!("{}/crash/tmp/upload-crashed", dir);
    let _ = std::fs::write(&stale, b"half a file");
    c.check(matches!(disk.clear_temp(), Ok(1)) && std::fs::metadata(&stale).is_err(), "clear_temp removes a crashed save's temp file");
    c.check(disk.contains(&d).unwrap_or(false), "clear_temp leaves blobs alone");
    // A save of content whose blob vanished (the residual crash window) puts it back.
    let _ = disk.remove(&d);
    let again = match other.save(&create(5, 2), &accepted(&u, b"receipt", b"k2.pdf", &orphan)) {
        Ok(b) => b,
        Err(_) => panic!("save"),
    };
    c.check(matches!(files.read(&kept), Ok(_)) && matches!(files.read(&again), Ok(_)), "a later save of the same content restores the blob");
    drop(files);
    drop(other);
    db.shutdown();
    println!("crash leftovers              ok");
}

fn check_corrupt(c: &mut Checks, dir: &str) {
    let root = match Root::new(format!("{}/corrupt", dir).as_bytes()) {
        Some(r) => r,
        None => panic!("root"),
    };
    let store = match DiskStore::open(root) {
        Ok(s) => s,
        Err(_) => panic!("open"),
    };
    let mut files = open_files(store);
    let u = uploads();
    let a = accepted(&u, b"receipt", b"x.pdf", b"%PDF-1.7 original");
    let b = match files.save(&create(1, 1), &a) {
        Ok(b) => b,
        Err(_) => panic!("save"),
    };
    let path = String::from_utf8_lossy(&blob_path(files.store().root(), b.digest())).to_string();
    let _ = std::fs::write(&path, b"%PDF-1.7 tampered");
    c.check(matches!(files.read(&b), Err(ref e) if e.code() == "files.store.corrupt"), "tampered blob is refused");
    let _ = std::fs::remove_file(&path);
    c.check(matches!(files.read(&b), Err(ref e) if e.code() == "files.store.missing"), "missing blob");
    println!("corruption                   ok");
}

fn check_describe(c: &mut Checks) {
    let u = uploads();
    let md = describe_markdown(&u);
    c.check(md.contains("| receipt | png, pdf | 5242880 | tenant-private | png |"), "markdown row for receipt");
    c.check(md.contains("| avatar | png, jpeg | 2097152 | public | png, jpeg |"), "markdown row for avatar");
    let js = String::from_utf8_lossy(&describe_json(&u)).to_string();
    c.check(js.starts_with("{\"crate\":\"cascabel_files\"") && js.contains("\"max_bytes\":5242880"), "json describe");
    c.check(cascabel_json::decode(js.as_bytes()).is_ok(), "json describe decodes");
    println!("{}", md);
    println!("{}", js);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = if args.len() > 1 { args[1].clone() } else { "files_store_check.d".to_string() };
    let dir = if dir.starts_with('/') {
        dir
    } else {
        match std::env::current_dir() {
            Ok(p) => format!("{}/{}", p.display(), dir),
            Err(_) => panic!("cwd"),
        }
    };
    let mut c = Checks { passed: 0, failed: 0 };
    check_disk(&mut c, &dir);
    check_files(&mut c, &mut open_files(MemStore::new()), "MemStore");
    let root = match Root::new(format!("{}/files", dir).as_bytes()) {
        Some(r) => r,
        None => panic!("root"),
    };
    match DiskStore::open(root) {
        Ok(s) => check_files(&mut c, &mut open_files(s), "DiskStore"),
        Err(e) => c.check(false, e.code()),
    }
    check_concurrent(&mut c, &dir);
    check_churn(&mut c, &dir, true);
    check_churn(&mut c, &dir, false);
    check_delete_under_save(&mut c, &dir, true);
    check_delete_under_save(&mut c, &dir, false);
    check_failed_removal(&mut c, &dir);
    check_crash_leftovers(&mut c, &dir);
    check_corrupt(&mut c, &dir);
    check_describe(&mut c);
    let _ = std::fs::remove_dir_all(&dir);
    println!("files_store_check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
