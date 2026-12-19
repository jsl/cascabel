//! The minimal app-side use of cascabel_files: declare, receive, save, open, download.
//! Built and run by files/check-with-rattle.sh (binary `files_example`).

use cascabel_authz::{authorize, issue_session, open_session, Hmac, Policy, Rule, Subject, Target, ANY_ROLE};
use cascabel_files::{receive, Kind, UploadDecl, Uploads, MB};
use cascabel_files_store::{reference_def, DiskStore, Files};
use cascabel_files::Root;
use db_query::MigratePolicy;
use db_runtime::{default_config, Db};
use db_schema::Schema;
use db_sqlite::MemBackend;

const FILE: u8 = 1;
const CREATE: u8 = 1;
const READ: u8 = 2;

fn subject() -> Subject {
    let key = Hmac::new(b"example key, thirty-two bytes!!!");
    let cookie = issue_session(&key, &[1u8; 16], 5, 3, 1, 2000);
    match open_session(&key, &cookie, 1000) {
        Some(o) => o.subject(),
        None => panic!("session"),
    }
}

fn main() {
    // 1. Declare what each upload field accepts.
    let uploads = match Uploads::new(&[UploadDecl::private(b"receipt", &[Kind::Pdf, Kind::Png, Kind::Jpeg], 5 * MB)]) {
        Ok(u) => u,
        Err(e) => panic!("{}", e.code()),
    };

    // 2. Open the reference table and the blob store.
    let schema = match Schema::new(vec![reference_def("upload")]) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    };
    let mut db = match Db::open(MemBackend::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("db"),
    };
    let _ = db.migrate(MigratePolicy::Safe);
    let def = match db.schema().entity(0) {
        Some(d) => d.clone(),
        None => panic!("entity"),
    };
    let dir = format!("{}/files_example.d", std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default());
    let root = match Root::new(dir.as_bytes()) {
        Some(r) => r,
        None => panic!("root must be absolute, [A-Za-z0-9/_.-], no dot segments: {}", dir),
    };
    let mut files = match DiskStore::open(root).map_err(|e| e.code().to_string()).and_then(|s| Files::new(db, def, 0, s)) {
        Ok(f) => f,
        Err(e) => panic!("{}", e),
    };

    // 3. In the handler: the server gives the Content-Type and the raw body.
    let content_type = b"multipart/form-data; boundary=XyZ";
    let body = b"--XyZ\r\nContent-Disposition: form-data; name=\"receipt\"; filename=\"C:\\\\tmp\\\\march.pdf\"\r\nContent-Type: text/html\r\n\r\n%PDF-1.7 march receipt\r\n--XyZ--\r\n";
    let received = match receive(&uploads, content_type, body) {
        Ok(r) => r,
        Err(e) => {
            println!("400 {}", e.code());
            return;
        }
    };

    // 4. Save with evidence from cascabel_authz (normally from the router's guard).
    let policy = Policy::new(vec![
        Rule { resource: FILE, action: CREATE, role: ANY_ROLE, owner_only: false },
        Rule { resource: FILE, action: READ, role: ANY_ROLE, owner_only: false },
    ]);
    let s = subject();
    let create = match authorize(&policy, s.clone(), Target { resource: FILE, action: CREATE, object: 0, account: 3, owner: 5 }) {
        Some(a) => a,
        None => panic!("forbidden"),
    };
    for file in received.files() {
        let blob = match files.save(&create, file) {
            Ok(b) => b,
            Err(e) => panic!("{}", e.code()),
        };
        println!("saved #{} {} as {} ({} bytes)", blob.id(), String::from_utf8_lossy(blob.name()), blob.kind().name(), blob.size());

        // 5. Later: open by id with object evidence, and download.
        let read = match authorize(&policy, s.clone(), Target { resource: FILE, action: READ, object: blob.id() as u64, account: 3, owner: 5 }) {
            Some(a) => a,
            None => panic!("forbidden"),
        };
        if let Ok(Some(b)) = files.open(&read) {
            if let Ok((h, bytes)) = files.download(&b, true) {
                println!("Content-Type: {}", String::from_utf8_lossy(h.content_type()));
                println!("Content-Disposition: {}", String::from_utf8_lossy(h.disposition()));
                println!("X-Content-Type-Options: {}", String::from_utf8_lossy(h.content_type_options()));
                println!("{} bytes", bytes.len());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
