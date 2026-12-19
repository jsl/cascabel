// An app's mail test through the in-memory test sink (USAGE.md quotes the part between the
// usage markers; check-with-rattle.sh builds and runs this file).
// usage:begin
use cascabel_mailer::{
    send_job, text, Body, Domain, Failure, MailArgs, MailDecl, MailJob, MailKey, Mailbox, Mailer, MemDeliveryLog, MemSink,
    Outcome, Param, ParamKind, PlainBody, ReplyCode, Stamp, Text,
};

struct Reset {
    link: Text,
}

impl MailArgs for Reset {
    fn params() -> Vec<Param> {
        vec![Param { name: "link", kind: ParamKind::Link, note: "the one-time reset link" }]
    }
    fn example() -> Reset {
        Reset { link: Text::new(b"https://app.example.com/reset/abc").unwrap() }
    }
}

const RESET: MailDecl<Reset> = MailDecl {
    name: "password_reset",
    purpose: "Sends a one-time link to choose a new password.",
    subject: |_| text(&[b"Reset your password"]),
    body: |a| Some(Body::text(PlainBody::new(&[b"Open ".as_slice(), a.link.as_bytes()].concat())?)),
};

fn main() {
    // The test's mailer: the named opt-in. `describe` shows it as a TEST SINK.
    let sink = MemSink::new();
    let from = Mailbox::new(cascabel_mailer::Address::parse(b"noreply@example.com").unwrap());
    let mailer = Mailer::in_memory_test_sink(&sink, Domain::parse(b"app.example.com").unwrap(), from.clone());

    let to = Mailbox::new(cascabel_mailer::Address::parse(b"ann@example.org").unwrap());
    let message = RESET.compose(&Reset { link: Text::new(b"https://app.example.com/reset/k3y").unwrap() }, from, to).ok().unwrap();
    let job = MailJob::new(MailKey::new(b"reset:ann:1").unwrap(), &message, &Stamp { unix: 1797595200, random: [7; 16] }).ok().unwrap();
    let mut log = MemDeliveryLog::new();
    let mut connect = |m: &Mailer| m.connect_test_sink();

    // A temporary refusal first (451): the worker's retry path.
    sink.fail_next(Failure::Temporary);
    let first = send_job(&job, &mut log, &mailer, &mut connect);
    assert!(matches!(first, Err(e) if e.transient()));
    assert!(sink.count() == 0);

    // The retry is accepted; the test reads what was sent, decoded.
    assert!(matches!(send_job(&job, &mut log, &mailer, &mut connect), Ok(Outcome::Sent(250))));
    let sent = sink.last().unwrap();
    assert!(sent.recipients() == vec!["ann@example.org"]);
    assert!(sent.subject() == "Reset your password");
    assert!(sent.text().contains("https://app.example.com/reset/k3y"));
    assert!(sent.mail_name() == Some(String::from("password_reset")));

    // A permanent refusal of one address, on every attempt.
    sink.refuse_recipient(&cascabel_mailer::Address::parse(b"gone@example.org").unwrap(), ReplyCode::new(550).unwrap());
    println!("{} sent, {} attempts", sink.count(), sink.attempts());
}
// usage:end
