use std::sync::Arc;

use cascabel_accounts_shell::flows::MAIL_KIND;
use cascabel_accounts_shell::{
    deliver, entities, mail_outbox, AccountsDecl, NoLog, Requester, SendsAccountMail, SystemClock, SystemRandom,
};
use cascabel_crypto::{random, Key, XKey};
use cascabel_jobs_worker::{entities as job_entities, outbox_entities, NoLog as NoJobLog, Registry, SystemClock as JobClock};
use cascabel_mail_queue::{Attempt, Rendered};
use db_query::MigratePolicy;
use db_runtime::{default_config, Db};
use db_schema::Schema;
use db_sqlite::MemBackend;

struct App {
    key: XKey,
}

impl SendsAccountMail for App {
    fn mail_key(&self) -> &XKey {
        &self.key
    }
    fn send(&self, _rendered: &Rendered) -> Attempt {
        Attempt::Accepted(250) // a real app: cascabel_mail_queue::attempt(self, rendered)
    }
}

fn main() {
    // 1. Declare. A reviewer reads `describe_markdown()`, not this code.
    let plan = AccountsDecl::new("member")
        .sender(b"noreply@example.com")
        .links(b"https://app.example.com")
        .build()
        .unwrap_or_else(|issues| panic!("{}", issues[0].code));
    print!("{}", plan.describe_markdown());

    // 2. The schema holds the accounts' entities and the jobs tables.
    let mut all = entities("member");
    all.extend(job_entities());
    all.extend(outbox_entities());
    let mut db = Db::open(MemBackend::new(), Schema::new(all).ok().unwrap(), Vec::new(), default_config()).ok().unwrap();
    db.migrate(MigratePolicy::Safe).ok().unwrap();

    // 3. Open, with the mail kind registered with the jobs worker and the sealing key (an app
    //    loads it: random::load_xkey(&KeyDecl::encrypt_at_rest("account mail", "ACCOUNTS_MAIL_KEY"))).
    let registry: Registry<App> = Registry::new().deliver(&mail_outbox(MAIL_KIND).ok().unwrap(), deliver::<App>);
    let jobs = registry.open(db.schema(), Arc::new(JobClock), Arc::new(NoJobLog)).ok().unwrap();
    let mut k = [0u8; 32];
    random::fill(&mut k).ok().unwrap();
    let accounts = plan
        .open(db.schema(), jobs.clone(), XKey::new(Key::from_slice(&k).ok().unwrap()), Arc::new(SystemClock), Arc::new(SystemRandom), Arc::new(NoLog))
        .unwrap_or_else(|e| panic!("{}", e.code()));

    // 4. A handler: the reply is the same whether or not the address has an account.
    let reply = accounts.sign_up_request(&mut db, &Requester::ipv4(203, 0, 113, 7), b"ann@example.org", b"correct horse battery");
    println!("{} {}", reply.status, reply.body);

    // 5. The worker sends the mail after the commit.
    let app = App { key: XKey::new(Key::from_slice(&k).ok().unwrap()) };
    while let Ok(Some(_)) = registry.work_one(&mut db, &jobs, &app) {}
    db.shutdown();
}
