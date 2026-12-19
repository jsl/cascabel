#!/usr/bin/env python3
"""Test-level mutation sweep of the in-memory test sink (mailer/src/testing.rs and its routes
in deliver.rs, decl.rs): each mutant must make `mail_test_sink_check` fail (or not compile).

These are TESTED-level mutants, not planted bugs for a verified build: the mailer shell is
Rust dialect and unproved, so `planted.json` (refused by `bazel build`) does not list them.

  OUT=/some/scratch/dir python3 mail/scripts/mutate_test_sink.py
Copies the crates it needs into $OUT/mut, applies one mutation at a time, builds unproved,
runs. Prints `MUTANTS k/n killed`; exit 0 only if every mutant is killed.
"""
import os, shutil, subprocess, sys
W = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.environ.get("OUT") or sys.exit("set OUT to a scratch directory (not /tmp, not a checkout)")
S = os.path.join(OUT, "mut")
R = os.environ.get("RATTLE", os.path.join(os.environ.get("RATTLE_CHECKOUT", os.path.expanduser("~/src/rattle/rattle")), "build/rattle"))
L = os.environ.get("RATTLE_LIBRARY", os.path.join(os.environ.get("RATTLE_CHECKOUT", os.path.expanduser("~/src/rattle/rattle")), "library"))
M = [
 ("is_encrypted true", "mail/mailer/src/testing.rs", "    fn is_encrypted(&self) -> bool {\n        false", "    fn is_encrypted(&self) -> bool {\n        true"),
 ("start_tls succeeds", "mail/mailer/src/testing.rs", "    fn start_tls(&mut self, _server: &Domain) -> Result<(), MailError> {\n        Err(MailError::TlsUnavailable)", "    fn start_tls(&mut self, _server: &Domain) -> Result<(), MailError> {\n        Ok(())"),
 ("Temporary is 551", "mail/mailer/src/testing.rs", "Some((Verb::Message, 451))", "Some((Verb::Message, 551))"),
 ("Permanent is 451", "mail/mailer/src/testing.rs", "Some((Verb::Message, 550))", "Some((Verb::Message, 451))"),
 ("ReplyCode accepts 2xx", "mail/mailer/src/testing.rs", "if code >= 400 && code <= 599", "if code >= 200 && code <= 599"),
 ("script popped from the end", "mail/mailer/src/testing.rs", "Some(s.script.remove(0))", "s.script.pop()"),
 ("Unreachable accepted", "mail/mailer/src/testing.rs", "        if failure == Some(Failure::Unreachable) {\n            return Err(MailError::Io(Io::Connect));\n        }\n", ""),
 ("refused recipients ignored", "mail/mailer/src/testing.rs", "None => self.sink.refused(&address).map(|c| c.get()),", "None => None,"),
 ("stored without unstuffing", "mail/mailer/src/testing.rs", "bytes: dot_unstuff(&raw),", "bytes: raw.clone(),"),
 ("captured on a refusal too", "mail/mailer/src/testing.rs", "Some(code) => self.reply(format!(\"{} refused by the test sink\\r\\n\", code)),", "Some(code) => { self.sink.store(Captured { sender: self.sender.clone(), recipients: self.recipients.clone(), bytes: raw.clone() }); self.reply(format!(\"{} refused by the test sink\\r\\n\", code)) }"),
 ("rcpt injection ignored", "mail/mailer/src/testing.rs", "let refused = match self.injected_at(Verb::Rcpt) {", "let refused = match None::<u16> {"),
 ("attempts not counted", "mail/mailer/src/testing.rs", "            s.attempts += 1;\n", ""),
 ("is_test_sink false", "mail/mailer/src/deliver.rs", "            Route::TestSink(_) => true,\n            _ => false,", "            _ => false,"),
 ("connect routes the sink to TCP", "mail/mailer/src/deliver.rs", "            Route::TestSink(sink) => sink.connect().map(Connection::TestSink),\n            Route::LocalRelay", "            Route::TestSink(_) => self.connect_tcp().map(Connection::Tcp),\n            Route::LocalRelay"),
 ("smtp mailer may connect to the sink", "mail/mailer/src/deliver.rs", "            Route::TestSink(sink) => sink.connect(),\n            _ => Err(MailError::Io(Io::Connect)),", "            Route::TestSink(sink) => sink.connect(),\n            _ => MemSink::new().connect(),"),
 ("no banner in markdown", "mail/mailer/src/decl.rs", "        if self.test_sink {\n", "        if false {\n"),
 ("sent_to always true", "mail/mailer/src/testing.rs", "self.recipients.iter().any(|r| same_address(r, address.as_bytes()))", "true"),
 ("admits any transport", "mail/mailer/src/deliver.rs", "                Some(t) if t.is_on(sink) => Ok(()),\n                _ => Err(MailError::TlsUnavailable),", "                _ => Ok(()),"),
 ("admits any sink", "mail/mailer/src/testing.rs", "        self.sink.same(sink)", "        let _ = sink;\n        true"),
 ("Mailer::deliver skips admits", "mail/mailer/src/deliver.rs", "        self.admits(&*transport)?;\n", ""),
 ("send_job bypasses Mailer::deliver", "mail/mailer/src/outbox.rs", "    let sent = mailer.deliver(&mut transport, job.envelope.clone(), job.message.clone(), &mut |code| {", "    let sent = crate::deliver::deliver(&mut transport, mailer.session(job.envelope.clone(), job.message.clone()), mailer.tls_name(), &mut |code| {"),
 ("queue attempt bypasses Mailer::deliver", "mail/queue/src/lib.rs", "            mailer.deliver(&mut transport, rendered.envelope.clone(), rendered.message.clone(), &mut |_code| {})", "            cascabel_mailer::deliver(&mut transport, mailer.session(rendered.envelope.clone(), rendered.message.clone()), mailer.tls_name(), &mut |_code| {})"),
 ("Connection hides its sink", "mail/mailer/src/deliver.rs", "            Connection::TestSink(t) => Some(t),", "            Connection::TestSink(_) => None,"),
 ("refusals match exact bytes", "mail/mailer/src/testing.rs", "            if same_address(a, address) {", "            if a.as_slice() == address {"),
 ("sent_to matches exact bytes", "mail/mailer/src/testing.rs", "self.recipients.iter().any(|r| same_address(r, address.as_bytes()))", "self.recipients.iter().any(|r| r.as_slice() == address.as_bytes())"),
]
def build(root, name, out):
    c = ["core=%s/core/src/lib.rt"%L,"os=%s/os/src/lib.rt,core"%L,"access=%s/access/src/lib.rt,core,os"%L,"heap=%s/heap/src/lib.rt,core,access,os"%L,"global=%s/global/src/lib.rt,core"%L,"alloc=%s/alloc/src/lib.rt,core,global"%L,"std=%s/std/src/lib.rt,core,access,alloc,global,heap,os"%L,
     f"cascabel_core={root}/core/src/lib.rt,core,std", f"cascabel_json={root}/json/src/lib.rt,core,std", f"cascabel_authz={root}/authz/src/lib.rt,core,std",
     f"cascabel_observe={root}/observe/src/lib.rt,core,std,cascabel_json,cascabel_authz", f"cascabel_mail={root}/mail/src/lib.rt,core,std,cascabel_core",
     f"cascabel_mailer={root}/mail/mailer/src/lib.rs,core,std,cascabel_json,cascabel_mail,cascabel_observe",
     f"db_schema={root}/db/schema/src/lib.rt,core,std", f"db_query={root}/db/query/src/lib.rt,core,std,db_schema",
     f"db_sqlite={root}/db/sqlite/src/lib.rs,core,std,db_schema,db_query", f"db_runtime={root}/db/runtime/src/lib.rs,core,std,db_schema,db_query",
     f"cascabel_jobs={root}/jobs/src/lib.rt,core,std",
     f"cascabel_jobs_worker={root}/jobs/worker/src/lib.rs,core,std,cascabel_jobs,cascabel_json,cascabel_observe,db_schema,db_query,db_runtime",
     f"cascabel_mail_queue={root}/mail/queue/src/lib.rs,core,std,cascabel_mail,cascabel_mailer,cascabel_jobs,cascabel_jobs_worker",
     f"{name}={root}/mail/tests/test_sink_check.rs,core,std,cascabel_core,cascabel_mail,cascabel_mailer,cascabel_mail_queue,cascabel_jobs,cascabel_jobs_worker,db_schema,db_query,db_runtime,db_sqlite"]
    return subprocess.run([R,"build","--unproved","--crate-name",name,"--output",out,"--library-crates","core,os,access,heap,global,alloc,std"]+c, capture_output=True, text=True)
killed = 0
for (label, f, old, new) in M:
    if os.path.exists(S): shutil.rmtree(S)
    os.makedirs(S)
    for d in ["core","json","authz","observe","mail","db","jobs"]:
        shutil.copytree(os.path.join(W,d), os.path.join(S,d), ignore=shutil.ignore_patterns("build","*.log"))
    p = os.path.join(S,f); s = open(p).read()
    assert s.count(old) == 1, label
    open(p,"w").write(s.replace(old,new))
    b = build(S, "m", os.path.join(S,"m.bin"))
    if b.returncode != 0:
        print("KILLED (does not compile):", label); killed += 1; continue
    r = subprocess.run([os.path.join(S,"m.bin")], capture_output=True, text=True)
    fails = [l for l in r.stdout.splitlines() if l.startswith("FAIL")]
    if r.returncode != 0:
        killed += 1; print("KILLED:", label, "|", fails[0] if fails else r.stderr.strip()[:80])
    else:
        print("SURVIVED:", label)
print(f"MUTANTS {killed}/{len(M)} killed")
shutil.rmtree(S)
sys.exit(0 if killed == len(M) else 1)
