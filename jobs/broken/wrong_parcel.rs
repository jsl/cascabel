// expect: expected `&Note`, found `&Vec<u8
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: posting raw bytes to an outbox kind declared for `Note`. The parcel's
// type is part of the declaration, so a sender never sees an item of another shape.
use cascabel_jobs_worker::{Backoff, Jobs, Key, OutboxDecl, Parcel};
use db_query::Connection;
use db_runtime::WriteTx;

struct Note(u64);

impl Parcel for Note {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.0 as u8);
    }
    fn decode(bytes: &[u8]) -> Option<Note> {
        bytes.first().map(|b| Note(*b as u64))
    }
}

fn post<C: Connection>(jobs: &Jobs, tx: &mut WriteTx<C>, decl: &OutboxDecl<Note>, key: &Key) {
    let raw: Vec<u8> = vec![1, 2, 3];
    let _ = jobs.post(tx, decl, key, &raw);
}

fn main() {
    let _ = Backoff::fixed(1000);
}
