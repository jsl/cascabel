//! Persistence logic shared by the fixture backends. Only the adapter opens SQLite.
use cascabel_authz::{Allowed, Hmac, Policy, Rule, Target, authorize, issue_session, open_session};
use cascabel_command::{CommandError, ScopedDb, Table};
use cascabel_delivery::{Failure, Outcome, Reply, bind, receipt_entity};
use cascabel_delivery_jobs::enqueue;
use cascabel_jobs_worker::{
    Backoff, Claim, Delivery, JOB, JOB_TICK, JOB_UNIQUE, JobAuthority, Key, ManualClock, NoLog,
    OUTBOX, OutboxDecl, Parcel, Settled, WriteJobCx, WriteRegistry, entities, outbox_entities,
};
use cascabel_scoped_jobs::{
    Envelope, Kind, Outcome as Decision, WriteWorker, authority_of, deliver_write,
};
use db_query::{Backend, DbError, Filter, MigratePolicy};
use db_runtime::{Db, default_config};
use db_schema::{EntityDef, FieldDef, FieldType, Schema, Value};
use std::sync::Arc;

pub fn schema(upgraded: bool) -> Schema {
    let int = |name: &str| FieldDef {
        name: name.to_string(),
        ty: FieldType::Int { min: 1, max: 999 },
        nullable: false,
        default: None,
    };
    let mut fields = vec![int("account"), int("owner"), int("document")];
    if upgraded {
        let mut field = int("revision");
        field.nullable = true;
        fields.push(field);
    }
    let entry = EntityDef {
        name: "approval".to_string(),
        fields,
        checks: vec![],
        uniques: vec![],
    };
    Schema::new(vec![entry, receipt_entity()]).ok().unwrap()
}

fn open<B: Backend>(backend: B, schema: Schema) -> Db<B> {
    let mut config = default_config();
    config.readers = 1;
    let mut db = Db::open(backend, schema, vec![], config).ok().unwrap();
    assert!(db.migrate(MigratePolicy::Safe).is_ok());
    db
}

fn policy() -> Policy {
    Policy::new(vec![
        Rule {
            resource: 0,
            action: 1,
            role: 0,
            owner_only: true,
        },
        Rule {
            resource: 0,
            action: 2,
            role: 0,
            owner_only: false,
        },
    ])
}

// Resolve the fixture membership independently. The only approver of 41 is user 1.
// The adapter is private to the runner. No session cookie crosses this boundary.
fn approver() -> Option<Allowed> {
    if std::fs::read_to_string("membership-1").ok().as_deref() != Some("1 member") {
        return None;
    }
    let key = Hmac::new(std::env::var("FIXTURE_KEY").ok()?.as_bytes());
    let identity = issue_session(&key, &[0; 16], 1, 1, 0, 60);
    let subject = open_session(&key, &identity, 1)?.subject();
    authorize(
        &policy(),
        subject,
        Target {
            resource: 0,
            action: 1,
            object: 41,
            account: 1,
            owner: 1,
        },
    )
}

fn resolve(item: &Envelope) -> Option<Allowed> {
    if item.principal() != 1 || item.payload() != b"approve" {
        return None;
    }
    let grant = approver()?;
    if item.admits(&grant) && item.kind() == Kind::Delegated {
        Some(grant)
    } else {
        None
    }
}

struct Receiver;

impl<B: Backend> WriteWorker<B> for Receiver {
    fn kind(&self) -> Kind {
        Kind::Delegated
    }
    fn resolve(&self, item: &Envelope) -> Result<Allowed, Decision> {
        resolve(item).ok_or(Decision::Refused)
    }
    fn apply_write(
        &self,
        cx: &mut WriteJobCx<B>,
        key: &Key,
        grant: &Allowed,
        payload: &[u8],
    ) -> Decision {
        let expected = JobAuthority::DelegatedUser {
            account: grant.tenant().account(),
            principal: grant.subject().principal(),
        };
        if cx.authority() != expected || grant.target().object != 41 || payload != b"approve" {
            return Decision::Refused;
        }
        // Verify the claimed job lease inside a write transaction before applying the effect.
        if cx.transaction(|_| Ok(())).is_err() {
            return Decision::Retry;
        }
        // A stable, idempotent local receiver. One marker per command, even after redelivery.
        let name = format!("delivered/{}", std::str::from_utf8(key.as_bytes()).unwrap());
        if let Ok(old) = std::fs::read(&name) {
            return if old == payload {
                Decision::Accepted
            } else {
                Decision::Refused
            };
        }
        if std::fs::write("delivery.tmp", payload).is_err()
            || std::fs::rename("delivery.tmp", &name).is_err()
        {
            return Decision::Retry;
        }
        Decision::Accepted
    }
}

fn deliver_approval<B: Backend>(
    worker: &Receiver,
    delivery: Delivery<Envelope>,
    cx: &mut WriteJobCx<B>,
    claim: Claim,
) -> Settled {
    deliver_write(worker, delivery, cx, claim)
}

fn approval_table() -> Table {
    Table {
        entity: "approval",
        account: "account",
        owner: Some("owner"),
        resource: 0,
        read: 1,
        create: 2,
        update: 1,
        delete: 1,
    }
}

pub fn run<B: Backend>(backend: B, queue_backend: B, upgraded: bool, mode: &str) -> String {
    let mut db = open(backend, schema(upgraded));
    let receipt_name = receipt_entity().name;
    assert!(
        ScopedDb::strict(db.split(), policy())
            .owned(approval_table())
            .finish()
            .is_err()
    );
    let strict_db = ScopedDb::strict(db.split(), policy())
        .owned(approval_table())
        .system(&receipt_name)
        .finish()
        .unwrap();
    let (mut commands, mut relay) = bind(db.split(), policy(), vec![approval_table()]).unwrap();
    if mode == "approve 1 1 41" {
        let grant = approver().unwrap();
        let item = Envelope::new(Kind::Delegated, &grant, b"approve".to_vec());
        let expected_authority = JobAuthority::DelegatedUser {
            account: grant.tenant().account(),
            principal: grant.subject().principal(),
        };
        assert!(authority_of(&item) == expected_authority);
        let mut input = Vec::new();
        item.encode(&mut input);
        let reply: Result<Reply, Failure<u8>> = commands.execute(
            &grant,
            "approve_v1",
            "approval_41",
            input,
            move |_| {
                if resolve(&item).is_some() {
                    Ok(())
                } else {
                    Err(CommandError::Refused(1))
                }
            },
            |tx, bytes| {
                let id = tx.insert(0, &[(2, Value::Int(41))])?;
                Ok(Outcome {
                    bytes: id.to_le_bytes().to_vec(),
                    effect: Some(bytes.to_vec()),
                })
            },
        );
        let reply = reply.ok().unwrap();
        assert!(reply.bytes == 1i64.to_le_bytes() && reply.receipt == 1);
        return format!("{} {}", reply.receipt, reply.replayed);
    }
    if mode == "status" {
        let grant = approver().unwrap();
        let approvals = strict_db
            .read(&grant, |tx| {
                assert!(matches!(tx.count(1, Filter::All), Err(DbError::Misuse(_))));
                assert!(matches!(
                    tx.global_count(1, Filter::All),
                    Err(DbError::Misuse(_))
                ));
                tx.count(0, Filter::All)
            })
            .ok()
            .unwrap();
        let receipts = db.read(|tx| tx.count(1, Filter::All)).ok().unwrap();
        return format!("{} {}", approvals, receipts);
    }
    assert!(mode == "deliver" || mode == "interrupt");
    let mut defs = entities();
    defs.extend(outbox_entities());
    let mut queue = open(queue_backend, Schema::new(defs).ok().unwrap());
    assert!(
        ScopedDb::strict(queue.split(), policy())
            .system(JOB)
            .system(JOB_UNIQUE)
            .system(JOB_TICK)
            .finish()
            .is_err()
    );
    let _ = ScopedDb::strict(queue.split(), policy())
        .system(JOB)
        .system(JOB_UNIQUE)
        .system(JOB_TICK)
        .system(OUTBOX)
        .finish()
        .unwrap();
    let kind: OutboxDecl<Envelope> = OutboxDecl::new(
        "approve",
        3,
        Backoff::exponential(10, 100).ok().unwrap(),
        30000,
    )
    .ok()
    .unwrap();
    let registry = WriteRegistry::<Receiver, B>::new().deliver_write(
        &kind,
        authority_of,
        deliver_approval::<B>,
    );
    let jobs = registry
        .open(
            queue.schema(),
            Arc::new(ManualClock::at(1000)),
            Arc::new(NoLog),
        )
        .ok()
        .unwrap();
    let forwarded = relay
        .forward_one(|event| {
            assert!(
                event.account == 1
                    && event.principal == 1
                    && event.operation == "0:1:41:approve_v1"
            );
            enqueue(&mut queue, &jobs, 42, kind, event, |e| {
                Envelope::decode(&e.body).unwrap()
            })?;
            if mode == "interrupt" {
                std::process::exit(42);
            }
            Ok(())
        })
        .ok()
        .unwrap();
    let worked = registry
        .work_one(&mut queue, &jobs, &Receiver)
        .ok()
        .unwrap()
        .is_some();
    assert!(
        registry
            .work_one(&mut queue, &jobs, &Receiver)
            .ok()
            .unwrap()
            .is_none()
    );
    format!(
        "{} {} {}",
        forwarded.is_some(),
        worked,
        jobs.parcels(&queue).ok().unwrap().len()
    )
}
