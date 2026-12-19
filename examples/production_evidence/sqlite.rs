//! Tested foreign adapter, separate from both Bazel proof roots.
use db_query::Evolution;
use db_sqlite::{SqliteBackend, migration};
use production_store::{run, schema};

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    let path = "app.sqlite3";
    if mode == "upgrade" {
        let plan = migration::preview(path, &schema(true), &Evolution::none())
            .ok()
            .unwrap();
        let applied = migration::apply(
            path,
            &plan,
            &migration::ApplyOptions::backup_to("before.sqlite3"),
        )
        .ok()
        .unwrap();
        assert!(
            applied.steps > 0 && applied.from_hash != applied.to_hash && applied.backup.is_some()
        );
        println!("upgraded");
        return;
    }
    let upgraded = if std::fs::metadata(path).is_ok() {
        let (current, _) = migration::stored(path).ok().unwrap();
        current.entity(0).map_or(false, |def| def.fields.len() == 4)
    } else {
        false
    };
    println!(
        "{}",
        run(
            SqliteBackend::file(path),
            SqliteBackend::file("queue.sqlite3"),
            upgraded,
            &mode
        )
    );
}
