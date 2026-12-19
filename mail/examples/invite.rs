//! The minimal app-side use of cascabel_mail: declare a mail, describe it, compose one,
//! and enqueue it. USAGE.md quotes the part between the usage markers, and
//! check-with-rattle.sh checks that the quote is this file's text and that this runs.

// usage:begin
use cascabel_mailer::{
    describe, stamp, text, Body, Domain, FixedClock, MailArgs, MailDecl, MailJob, MailKey, Mailbox, Mailer,
    MemOutbox, Outbox, Param, ParamKind, PlainBody, SeqEntropy, Text,
};

/// The typed arguments of the invitation mail.
struct Invite {
    team: Text,
    inviter: Text,
}

impl MailArgs for Invite {
    fn params() -> Vec<Param> {
        vec![
            Param { name: "team", kind: ParamKind::Text, note: "the team's name" },
            Param { name: "inviter", kind: ParamKind::Text, note: "who invited" },
        ]
    }
    fn example() -> Invite {
        Invite { team: Text::new(b"Builders").unwrap(), inviter: Text::new(b"Ann").unwrap() }
    }
}

/// The declaration a reviewer reads (with `describe`).
const INVITE: MailDecl<Invite> = MailDecl {
    name: "team_invite",
    purpose: "Invites a person to join a team.",
    subject: |a| text(&[b"Join ", a.team.as_bytes()]),
    body: |a| {
        let words = [a.inviter.as_bytes(), b" invited you to ", a.team.as_bytes(), b"."].concat();
        Some(Body::text(PlainBody::new(&words)?))
    },
};

fn main() {
    let helo = Domain::parse(b"app.example.com").unwrap();
    let from = Mailbox::new(cascabel_mailer::Address::parse(b"noreply@example.com").unwrap());
    // TLS is required unless the opt-out is named: here, a relay on 127.0.0.1:2525.
    let mailer = Mailer::local_relay_plaintext(2525, helo, from.clone());
    print!("{}", describe(&[&INVITE], Some(&mailer)).markdown());

    let to = Mailbox::new(cascabel_mailer::Address::parse(b"ann@example.org").unwrap());
    let args = Invite { team: Text::new("Café crew".as_bytes()).unwrap(), inviter: Text::new(b"Bo").unwrap() };
    let message = match INVITE.compose(&args, from, to) {
        Ok(m) => m,
        Err(e) => panic!("{}", e.code()),
    };
    // Rendered once, with an injected clock and randomness; a retry resends these bytes.
    let job = match MailJob::new(MailKey::new(b"invite:42").unwrap(), &message, &stamp(&FixedClock(1797595200), &mut SeqEntropy(0))) {
        Ok(j) => j,
        Err(e) => panic!("{}", e.code()),
    };
    let mut outbox = MemOutbox::new();
    if let Err(e) = outbox.enqueue(job) {
        panic!("{}", e.code());
    }
    let head = String::from_utf8_lossy(&outbox.jobs[0].message).to_string();
    for line in head.lines().take(7) {
        println!("{}", line);
    }
}
// usage:end
