//! Self-check of cascabel_mail and cascabel_mailer (Rust dialect; run by
//! check-with-rattle.sh as `mail_check`).
//!
//! What the proofs do not cover is checked here: base64 against RFC 4648's vectors and a
//! decoder round trip, the message writer against its reader (every field, encoded words,
//! attachments up to 5 MiB), injection attempts in every field, the SMTP session against a
//! sink in memory and over a loopback socket (TLS policy, AUTH, malformed replies, STARTTLS
//! injection, SIZE, refusals), idempotent delivery, and `describe`.
//! Last line: `mail self-check: N passed, 0 failed` and a JSON summary for status.json.

mod sink;

use std::sync::{Arc, Mutex};

use cascabel_mail::reply::{ehlo_caps, parse_reply, Fault, Reply};
use cascabel_mail::wire::{base64_decode, base64_encode, base64_lines, data_block, dot_stuff, dot_unstuff, wrap76};
use cascabel_mail::text::{Folded, MAX_TEXT};
use cascabel_mailer::{
    connect_any, connect_within, deliver, describe, read, send_job, text, Address, DeliveryLog, Attachment, Body, Credentials, Domain, ExtName, MailArgs,
    MailDecl, MailError, MailJob, MailKey, Mailbox, Mailer, Media, MemDeliveryLog, MemoryInbox, MemoryTransport, Message,
    Outcome, Param, ParamKind, PlainBody, Security, Session, Stamp, Step, Text, Transport,
};
use sink::{Conf, Fake};

struct Checks {
    passed: u64,
    failed: u64,
    section: &'static str,
    counts: Vec<(&'static str, u64)>,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL [{}] {}", self.section, what);
        }
        if let Some(last) = self.counts.last_mut() {
            if last.0 == self.section {
                last.1 += 1;
                return;
            }
        }
        self.counts.push((self.section, 1));
    }
    fn section(&mut self, name: &'static str) {
        self.section = name;
    }
}

/// xorshift64*, for reproducible random inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() >> 56) as u8).collect()
    }
    fn from(&mut self, alphabet: &[u8], n: usize) -> Vec<u8> {
        (0..n).map(|_| alphabet[self.below(alphabet.len() as u64) as usize]).collect()
    }
}

fn t(s: &str) -> Text {
    Text::new(s.as_bytes()).unwrap()
}
fn addr(s: &str) -> Address {
    Address::parse(s.as_bytes()).unwrap()
}
fn dom(s: &str) -> Domain {
    Domain::parse(s.as_bytes()).unwrap()
}
fn plain(s: &str) -> PlainBody {
    PlainBody::new(s.as_bytes()).unwrap()
}
fn stamp(n: u8) -> Stamp {
    let mut random = [0u8; 16];
    for i in 0..16 {
        random[i] = (i as u8).wrapping_mul(17).wrapping_add(n);
    }
    Stamp { unix: 1797595200, random }
}
fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

/// The header field names of a rendered message, in order (up to the blank line).
fn field_names(msg: &[u8]) -> Vec<Vec<u8>> {
    let mut names = Vec::new();
    let mut i = 0;
    while i < msg.len() {
        if msg[i..].starts_with(b"\r\n") {
            break;
        }
        let line_end = i + msg[i..].windows(2).position(|w| w == b"\r\n").unwrap_or(msg.len() - i);
        if msg[i] != b' ' && msg[i] != b'\t' {
            let colon = msg[i..line_end].iter().position(|&b| b == b':').unwrap_or(0);
            names.push(msg[i..i + colon].to_vec());
        }
        i = line_end + 2;
    }
    names
}

/// The longest line (without CR LF) and whether every CR is followed by LF and every LF
/// preceded by CR.
fn lines_info(msg: &[u8]) -> (usize, bool) {
    let mut longest = 0;
    let mut cur = 0;
    let mut ok = true;
    for i in 0..msg.len() {
        let b = msg[i];
        if b == b'\r' {
            if i + 1 >= msg.len() || msg[i + 1] != b'\n' {
                ok = false;
            }
        } else if b == b'\n' {
            if i == 0 || msg[i - 1] != b'\r' {
                ok = false;
            }
            longest = longest.max(cur);
            cur = 0;
        } else {
            cur += 1;
        }
    }
    (longest.max(cur), ok)
}

fn check_wire(c: &mut Checks) {
    c.section("base64");
    let vectors: [(&str, &str); 7] =
        [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")];
    for (plain, enc) in vectors.iter() {
        c.check(base64_encode(plain.as_bytes()) == enc.as_bytes(), &format!("RFC 4648 vector {:?}", plain));
        c.check(base64_decode(enc.as_bytes()).map(|d| d == plain.as_bytes()).unwrap_or(false), &format!("decode {:?}", enc));
    }
    let mut rng = Rng(0x9E3779B97F4A7C15);
    for n in 0..400usize {
        let data = rng.bytes(n);
        let lines = base64_lines(&data);
        let (longest, crlf) = lines_info(&lines);
        c.check(longest <= 76 && crlf && lines.ends_with(b"\r\n"), "base64_lines: lines <= 76, CRLF");
        let unwrapped: Vec<u8> = lines.iter().cloned().filter(|&b| b != b'\r' && b != b'\n').collect();
        c.check(unwrapped == base64_encode(&data), "base64_lines is base64 with line breaks");
        c.check(base64_decode(&lines).map(|d| d == data).unwrap_or(false), "decode(base64_lines(x)) == x");
    }
    for bad in [&b"Zg="[..], b"Z===", b"Zg=a", b"Zh==", b"Zm9=", b"Zm9v\n", b"Zm9v\r", b"Zm9v====", b"Zm 9v"] {
        c.check(base64_decode(bad).is_none(), &format!("decode refuses {:?}", s(bad)));
    }
    c.section("wrap");
    let w = wrap76(&[b'A'; 152]);
    c.check(w.len() == 156 && &w[76..78] == b"\r\n" && w.ends_with(b"\r\n"), "wrap76 at exactly 2 lines");
    c.check(wrap76(b"") == b"\r\n", "wrap76 of nothing is one CRLF");

    c.section("dot-stuffing");
    let cases: [(&[u8], &[u8]); 6] = [
        (b".", b".."),
        (b"a\r\n.\r\nb", b"a\r\n..\r\nb"),
        (b"..x", b"...x"),
        (b"x.y\r\n.z", b"x.y\r\n..z"),
        (b"", b""),
        (b"\n.", b"\n.."),
    ];
    for (body, stuffed) in cases.iter() {
        c.check(dot_stuff(body) == *stuffed, &format!("stuff {:?}", s(body)));
        c.check(dot_unstuff(stuffed) == *body, &format!("unstuff {:?}", s(stuffed)));
    }
    let alphabet = b".\r\nab";
    for n in 0..3000usize {
        let body = rng.from(alphabet, n % 40);
        let st = dot_stuff(&body);
        c.check(dot_unstuff(&st) == body, "unstuff(stuff(x)) == x");
        let block = data_block(&body);
        let end = block.windows(5).position(|w| w == b"\r\n.\r\n");
        c.check(end == Some(block.len() - 5) && !block.starts_with(b".\r\n"), "the terminator occurs only at the end");
    }
}

fn check_reply(c: &mut Checks) {
    c.section("reply parser");
    let good: [(&[u8], u16, usize); 5] = [
        (b"220 ready\r\n", 220, 1),
        (b"250-a\r\n250-b\r\n250 c\r\n", 250, 3),
        (b"354\r\n", 354, 1),
        (b"550 5.1.1 no such user\r\nEXTRA", 550, 1),
        (b"221 bye\r\n", 221, 1),
    ];
    for (bytes, code, lines) in good.iter() {
        match parse_reply(bytes) {
            Reply::Complete(h) => c.check(h.code == *code && h.lines == *lines && h.size <= bytes.len(), "complete reply"),
            _ => c.check(false, &format!("complete {:?}", s(bytes))),
        }
        // Every proper prefix of a reply's own bytes is incomplete.
        let whole = match parse_reply(bytes) {
            Reply::Complete(h) => h.size,
            _ => 0,
        };
        for k in 0..whole {
            c.check(matches!(parse_reply(&bytes[..k]), Reply::Incomplete), "prefix is incomplete");
        }
    }
    let bad: [(&[u8], Fault); 7] = [
        (b"250 ok\n", Fault::BareLf),
        (b"25\r\n", Fault::BadCode),
        (b"650 x\r\n", Fault::BadCode),
        (b"2a0 x\r\n", Fault::BadCode),
        (b"250-a\r\n251 b\r\n", Fault::MixedCodes),
        (b"250_x\r\n", Fault::BadSeparator),
        (b"\n", Fault::BareLf),
    ];
    for (bytes, fault) in bad.iter() {
        let ok = match parse_reply(bytes) {
            Reply::Malformed(f) => f.code() == fault.code(),
            _ => false,
        };
        c.check(ok, &format!("malformed {:?} -> {}", s(bytes), fault.code()));
    }
    let long = vec![b'2'; 600];
    c.check(matches!(parse_reply(&long), Reply::Malformed(Fault::TooLong)), "a line over 512 bytes");
    let mut many = Vec::new();
    for _ in 0..200 {
        many.extend_from_slice(b"250-x\r\n");
    }
    c.check(matches!(parse_reply(&many), Reply::Malformed(Fault::TooManyLines)), "more than 128 lines");
    // Hostile bytes: whatever comes back respects the contract.
    let mut rng = Rng(77);
    let alphabet = b"0123456789 -\r\n25x";
    for n in 0..60000usize {
        let bytes = if n % 2 == 0 { rng.from(alphabet, (n % 97) as usize) } else { rng.bytes(n % 64) };
        match parse_reply(&bytes) {
            Reply::Complete(h) => {
                c.check(h.size <= bytes.len() && h.size > 4 && h.code >= 200 && h.code <= 559 && h.lines >= 1, "fuzz: Complete is sane")
            }
            _ => c.check(true, "fuzz"),
        }
    }
    c.section("ehlo");
    let r = b"250-mx.example greets\r\n250-PIPELINING\r\n250-SIZE 1000\r\n250-starttls\r\n250-AUTH LOGIN PLAIN\r\n250 8BITMIME\r\n";
    let caps = ehlo_caps(r, r.len());
    c.check(caps.starttls && caps.auth_plain && caps.auth_login && caps.pipelining && caps.eight_bit && caps.size == 1000, "every capability");
    let r2 = b"250-STARTTLS greets\r\n250 AUTHX PLAINLY\r\n";
    let caps2 = ehlo_caps(r2, r2.len());
    c.check(!caps2.starttls && !caps2.auth_plain, "the greeting line and partial words do not count");
}

fn check_values(c: &mut Checks) {
    c.section("values");
    for good in ["a@b.co", "first.last+tag@sub.example.com", "x_y!#$%&'*/=?^`{|}~@a-b.c-d.org"] {
        c.check(Address::parse(good.as_bytes()).is_some(), &format!("address {}", good));
    }
    for bad in [
        "", "a", "@b.co", "a@", "a@b", "a..b@c.co", ".a@b.co", "a.@b.co", "a@-b.co", "a@b-.co", "a@b..co", "a@.b.co",
        "a b@c.co", "\"a\"@b.co", "a@b.co.", "a<b@c.co", "a@[1.2.3.4]", "ä@b.co", "a@b_c.co", "a@b.co\r\nBcc: x@y.z",
        "a\r\n@b.co", "a@b.co\n", "a@b.co\0",
    ] {
        c.check(Address::parse(bad.as_bytes()).is_none(), &format!("refuses address {:?}", bad));
    }
    let long_local = format!("{}@b.co", "a".repeat(65));
    c.check(Address::parse(long_local.as_bytes()).is_none(), "local part over 64");
    let long_label = format!("a@{}.co", "b".repeat(64));
    c.check(Address::parse(long_label.as_bytes()).is_none(), "label over 63");
    for bad in ["Hello\r\nBcc: victim@x.co", "a\nb", "a\rb", "tab\there", "nul\0", "del\x7f"] {
        c.check(Text::new(bad.as_bytes()).is_none(), &format!("text refuses {:?}", bad));
    }
    c.check(Text::new(&[0xC3, 0x28]).is_none(), "text refuses invalid UTF-8");
    c.check(Text::new(&vec![b'a'; MAX_TEXT + 1]).is_none() && Text::new(&vec![b'a'; MAX_TEXT]).is_some(), "text length limit");
    for good in ["X-Campaign", "x-a1"] {
        c.check(ExtName::parse(good.as_bytes()).is_some(), &format!("ext name {}", good));
    }
    for bad in ["Subject", "From", "X-", "X-a b", "X-a:b", "X-a\r\nB", "Y-a"] {
        c.check(ExtName::parse(bad.as_bytes()).is_none(), &format!("refuses ext name {:?}", bad));
    }
    c.check(Credentials::new(b"user\r\nX", b"p").is_none() && Credentials::new(b"u", b"p\0").is_none(), "credentials refuse NUL and CR LF");
}

/// A message with every field.
fn full_message(subject: &str, name: &str, attachments: Vec<Attachment>) -> Message {
    let mut m = Message::new(
        Mailbox::named(t(name), addr("sender@example.com")),
        Mailbox::named(t("Ann Lee"), addr("ann@example.org")),
        t(subject),
        Body::text(plain("Hello,\n.\nline two\r\n..end")),
    );
    m = m.to(Mailbox::new(addr("bob@example.net"))).unwrap();
    m = m.cc(Mailbox::named(t("Zoë Ñúñez, Esq."), addr("zoe@example.org"))).unwrap();
    m = m.bcc(addr("hidden@example.org")).unwrap();
    m = m.reply_to(Mailbox::new(addr("replies@example.com")));
    m = m.header(ExtName::parse(b"X-Campaign").unwrap(), t("spring =?sale?= 2026")).unwrap();
    for a in attachments {
        m = m.attach(a).unwrap();
    }
    m
}

fn check_message(c: &mut Checks) {
    c.section("message round trip");
    let subjects = [
        "Plain subject",
        "Ünïcödé subject with a long tail that must be split into several encoded words, each whole ✓✓✓✓✓✓✓✓",
        "=?UTF-8?B?ZmFrZQ==?= looks encoded",
        "日本語のメール件名はエンコードされた単語に分割されなければなりません。全部で七十五バイト以下です。",
        "",
    ];
    let mut rng = Rng(5);
    for (k, subj) in subjects.iter().enumerate() {
        let att = vec![
            Attachment::new(t("report Q1 (final).pdf"), Media::Pdf, rng.bytes(3000)).unwrap(),
            Attachment::new(t("données.csv"), Media::Csv, b"a,b\r\n1,2\r\n".to_vec()).unwrap(),
        ];
        let m = full_message(subj, "Café Ops", att);
        let bytes = m.render(&stamp(k as u8));
        let (longest, crlf) = lines_info(&bytes);
        c.check(crlf, "every line break is CR LF");
        c.check(longest <= 998, "no line over 998");
        c.check(bytes.iter().all(|&b| b < 128), "7-bit");
        let names = field_names(&bytes);
        let expected: Vec<&[u8]> =
            vec![b"Date", b"Message-ID", b"From", b"To", b"Cc", b"Reply-To", b"Subject", b"X-Campaign", b"MIME-Version", b"Content-Type"];
        c.check(names.iter().map(|n| n.as_slice()).collect::<Vec<_>>() == expected, "exactly the header fields written");
        c.check(!bytes.windows(4).any(|w| w == b"Bcc:" || w == b"hidd"), "Bcc is not in the message");
        // Every encoded word is at most 75 bytes.
        let mut i = 0;
        let mut words_ok = true;
        while let Some(p) = bytes[i..].windows(10).position(|w| w == b"=?UTF-8?B?") {
            let start = i + p;
            let end = start + bytes[start..].windows(2).position(|w| w == b"?=").map(|q| q + 2).unwrap_or(1000);
            if end - start > 75 {
                words_ok = false;
            }
            i = end;
        }
        c.check(words_ok, "encoded words are at most 75 bytes");
        match read(&bytes) {
            Some(r) => {
                c.check(r.subject == subj.as_bytes(), &format!("subject round trip {:?}", subj));
                c.check(r.from.name == "Café Ops".as_bytes() && r.from.address == b"sender@example.com", "from");
                c.check(r.to.len() == 2 && r.to[0].name == b"Ann Lee" && r.to[1].address == b"bob@example.net", "to");
                c.check(r.cc.len() == 1 && r.cc[0].name == "Zoë Ñúñez, Esq.".as_bytes(), "cc with a comma in the name");
                c.check(r.reply_to.len() == 1 && r.reply_to[0].address == b"replies@example.com", "reply-to");
                c.check(r.text == b"Hello,\r\n.\r\nline two\r\n..end", "text body, line breaks made CRLF");
                c.check(r.html.is_none(), "no html");
                c.check(r.attachments.len() == 2 && r.attachments[0].name == b"report Q1 (final).pdf", "attachment names");
                c.check(r.attachments[1].name == "données.csv".as_bytes() && r.attachments[1].media == b"text/csv", "attachment 2");
                c.check(r.attachments[1].bytes == b"a,b\r\n1,2\r\n", "attachment bytes");
                let campaign = cascabel_mail::read::field(&r.fields, b"X-Campaign").map(|v| v.to_vec());
                c.check(campaign.and_then(|v| cascabel_mail::read::decode_text(&v)) == Some(b"spring =?sale?= 2026".to_vec()), "extension header");
            }
            None => c.check(false, "read(render(m)) parses"),
        }
    }
    // The date.
    let dates: [(u64, &str); 5] = [
        (0, "Thu, 1 Jan 1970 00:00:00 +0000"),
        (951782400, "Tue, 29 Feb 2000 00:00:00 +0000"),
        (1797595200, "Fri, 18 Dec 2026 12:00:00 +0000"),
        (4102444799, "Thu, 31 Dec 2099 23:59:59 +0000"),
        (u64::MAX, "Fri, 31 Dec 9999 23:59:59 +0000"),
    ];
    for (unix, want) in dates.iter() {
        let mut f = Folded::new();
        cascabel_mailer::push_date(&mut f, *unix);
        c.check(f.as_bytes() == want.as_bytes(), &format!("date {} = {}", unix, want));
    }
    // Text with an HTML alternative; Html is built by cascabel_core only.
    let html = cascabel_core::Html::text(b"<b>hi</b> & bye");
    let m = Message::new(
        Mailbox::new(addr("a@example.com")),
        Mailbox::new(addr("b@example.com")),
        t("alt"),
        Body::alternative(plain("hi & bye"), html),
    );
    let bytes = m.render(&stamp(9));
    match read(&bytes) {
        Some(r) => {
            c.check(r.text == b"hi & bye", "alternative: text");
            c.check(r.html.as_deref() == Some(&b"&lt;b&gt;hi&lt;/b&gt; &amp; bye"[..]), "alternative: html is escaped Html");
        }
        None => c.check(false, "alternative parses"),
    }
    // A large attachment.
    let big = rng.bytes(5 * 1024 * 1024 + 7);
    let m = full_message("big", "Ops", vec![Attachment::new(t("big.bin"), Media::Octet, big.clone()).unwrap()]);
    let bytes = m.render(&stamp(1));
    let (longest, crlf) = lines_info(&bytes);
    c.check(crlf && longest <= 998, "large: lines");
    c.check(read(&bytes).map(|r| r.attachments.len() == 1 && r.attachments[0].bytes == big).unwrap_or(false), "large attachment round trip");
    c.check(Attachment::new(t("x"), Media::Octet, vec![0u8; 20971521]).is_none(), "attachment limit");
    // The same stamp gives the same bytes (a retry resends the same message).
    let a = full_message("same", "Ops", Vec::new()).render(&stamp(3));
    let b = full_message("same", "Ops", Vec::new()).render(&stamp(3));
    c.check(a == b, "rendering is a function of the message and the stamp");
    // Random subjects and names round trip.
    let pool = ["a", "Z", " ", "é", "✓", "日", "=?", "?=", "\"", ",", "<", ">", "(", "\\", ";", ":", "=", "?", "_", "😀"];
    for k in 0..300 {
        let mut subj = String::new();
        let mut name = String::new();
        for _ in 0..rng.below(80) {
            subj.push_str(pool[rng.below(pool.len() as u64) as usize]);
        }
        for _ in 0..rng.below(30) {
            name.push_str(pool[rng.below(pool.len() as u64) as usize]);
        }
        let (st, nt) = match (Text::new(subj.as_bytes()), Text::new(name.as_bytes())) {
            (Some(a), Some(b)) => (a, b),
            _ => continue,
        };
        let m = Message::new(Mailbox::named(nt, addr("s@example.com")), Mailbox::new(addr("r@example.com")), st, Body::text(plain("x")));
        let bytes = m.render(&stamp(k as u8));
        let r = read(&bytes);
        let ok = r.map(|r| r.subject == subj.as_bytes() && r.from.name == name.trim_end_matches(' ').as_bytes()).unwrap_or(false);
        c.check(ok || name.ends_with(' '), &format!("random round trip {:?} / {:?}", subj, name));
        c.check(field_names(&bytes).len() == 8, "random: no extra header field");
    }
}

/// Drives a session over the in-memory sink.
fn run(conf: Conf, can_tls: bool, security: Security, message: &[u8]) -> (Result<u16, MailError>, Fake) {
    let envelope = cascabel_mail::Envelope::new(addr("from@example.com"), vec![addr("a@example.org"), addr("b@example.org")]).unwrap();
    let session = Session::new(dom("client.example.com"), security, envelope, message.to_vec(), false);
    let mut fake = Fake::new(conf, can_tls);
    let mut accepted = 0u16;
    let r = cascabel_mailer::deliver(&mut fake, session, &dom("sink.test"), &mut |code| accepted = code);
    (r, fake)
}

fn code_of(r: &Result<u16, MailError>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn check_session(c: &mut Checks) {
    c.section("smtp session");
    let msg = b"Subject: x\r\n\r\n.hello\r\n.\r\nbye";
    let creds = || Credentials::new(b"mailer", b"s3cret").unwrap();

    let (r, f) = run(Conf::plain(), false, Security::LocalRelayPlaintext, msg);
    c.check(r.as_ref().map(|c| *c == 250).unwrap_or(false), "local relay: delivered");
    c.check(f.state.messages.len() == 1 && f.state.messages[0] == b"Subject: x\r\n\r\n.hello\r\n.\r\nbye\r\n", "sink got the message, unstuffed");
    c.check(f.state.recipients.len() == 2 && f.state.saw(b"QUIT"), "two RCPT and QUIT");

    // TLS required (the default) and the server does not offer STARTTLS: nothing after EHLO.
    let (r, f) = run(Conf::plain(), true, Security::Tls(None), msg);
    c.check(code_of(&r) == "mail.tls.unavailable", "no STARTTLS offered -> mail.tls.unavailable");
    c.check(!f.state.saw(b"MAIL"), "and no MAIL was sent");

    // TLS required, offered, but the transport cannot encrypt (plain TCP): no AUTH, ever.
    let mut conf = Conf::plain();
    conf.starttls = true;
    conf.auth = "PLAIN LOGIN";
    let (r, f) = run(conf.clone(), false, Security::Tls(Some(creds())), msg);
    c.check(code_of(&r) == "mail.tls.unavailable", "transport cannot encrypt -> mail.tls.unavailable");
    c.check(!f.state.saw(b"AUTH") && !f.state.saw(b"MAIL"), "credentials never sent in plain text");

    // With an encrypting transport: STARTTLS, EHLO again, AUTH PLAIN, then mail.
    let (r, f) = run(conf.clone(), true, Security::Tls(Some(creds())), msg);
    c.check(code_of(&r) == "ok", "STARTTLS + AUTH PLAIN: delivered");
    let order: Vec<Vec<u8>> = f.state.commands.iter().map(|c| c.split(|&b| b == b' ').next().unwrap_or(&[]).to_vec()).collect();
    c.check(order.len() >= 4 && order[0] == b"EHLO" && order[1] == b"STARTTLS" && order[2] == b"EHLO" && order[3] == b"AUTH", "EHLO STARTTLS EHLO AUTH");
    let auth = f.state.commands.iter().find(|c| c.starts_with(b"AUTH PLAIN ")).cloned().unwrap_or_default();
    c.check(base64_decode(&auth[11..]).map(|d| d == b"\0mailer\0s3cret").unwrap_or(false), "AUTH PLAIN carries NUL user NUL password");

    // AUTH LOGIN when PLAIN is not offered.
    let mut login = conf.clone();
    login.auth = "LOGIN";
    let (r, f) = run(login, true, Security::Tls(Some(creds())), msg);
    c.check(code_of(&r) == "ok" && f.state.saw(b"AUTH LOGIN"), "AUTH LOGIN: delivered");
    c.check(f.state.commands.iter().any(|l| l.as_slice() == b"bWFpbGVy") && f.state.commands.iter().any(|l| l.as_slice() == b"czNjcmV0"), "AUTH LOGIN sends user and password in base64");

    // Credentials and a server with no AUTH mechanism we know.
    let mut noauth = conf.clone();
    noauth.auth = "CRAM-MD5";
    let (r, _) = run(noauth, true, Security::Tls(Some(creds())), msg);
    c.check(code_of(&r) == "mail.auth.unavailable", "no PLAIN or LOGIN -> mail.auth.unavailable");

    // STARTTLS injection: bytes after the 220, before the handshake.
    let mut inj = conf.clone();
    inj.inject_after_starttls = b"250-evil\r\n".to_vec();
    let (r, f) = run(inj, true, Security::Tls(Some(creds())), msg);
    c.check(code_of(&r) == "mail.tls.injection" && !f.state.saw(b"AUTH"), "STARTTLS injection refused");

    // Refusals and malformed replies.
    let mut c550 = Conf::plain();
    c550.rcpt_code = 550;
    let (r, f) = run(c550, false, Security::LocalRelayPlaintext, msg);
    c.check(code_of(&r) == "mail.smtp.recipient_rejected" && !r.as_ref().err().map(|e| e.transient()).unwrap_or(true), "550 at RCPT: permanent");
    c.check(!f.state.saw(b"DATA"), "and no DATA");
    let mut c451 = Conf::plain();
    c451.message_code = 451;
    let (r, _) = run(c451, false, Security::LocalRelayPlaintext, msg);
    c.check(code_of(&r) == "mail.smtp.message_rejected" && r.as_ref().err().map(|e| e.transient()).unwrap_or(false), "451 after DATA: transient");
    let mut greet = Conf::plain();
    greet.greeting = b"554 go away\r\n".to_vec();
    let (r, _) = run(greet, false, Security::LocalRelayPlaintext, msg);
    c.check(code_of(&r) == "mail.smtp.greeting_rejected", "554 greeting");
    let malformed: [(&[u8], &str); 5] = [
        (b"220 ok\n", "mail.reply.bare_lf"),
        (b"2x0 ok\r\n", "mail.reply.bad_code"),
        (b"220-a\r\n250 b\r\n", "mail.reply.mixed_codes"),
        (b"220\tx\r\n", "mail.reply.bad_separator"),
        (b"220 ok\r\n250 surprise\r\n", "mail.smtp.unexpected_data"),
    ];
    for (g, code) in malformed.iter() {
        let mut m = Conf::plain();
        m.greeting = g.to_vec();
        let (r, _) = run(m, false, Security::LocalRelayPlaintext, msg);
        c.check(code_of(&r) == *code, &format!("greeting {:?} -> {}", s(g), code));
    }
    let mut endless = Conf::plain();
    endless.greeting = vec![b'2'; 70000];
    let (r, _) = run(endless, false, Security::LocalRelayPlaintext, msg);
    c.check(code_of(&r) == "mail.reply.too_long", "an endless line -> mail.reply.too_long");
    let mut ehlo = Conf::plain();
    ehlo.ehlo_reply = Some(b"250-x\r\n".to_vec());
    let (r, _) = run(ehlo, false, Security::LocalRelayPlaintext, msg);
    c.check(code_of(&r) == "mail.io.timeout", "a reply that never ends -> the read times out");
    let mut small = Conf::plain();
    small.size = 10;
    let (r, f) = run(small, false, Security::LocalRelayPlaintext, msg);
    c.check(code_of(&r) == "mail.size.too_large" && !f.state.saw(b"MAIL"), "SIZE smaller than the message");
    let mut sized = Conf::plain();
    sized.size = 100000;
    let (_, f) = run(sized, false, Security::LocalRelayPlaintext, msg);
    c.check(f.state.senders.first().map(|s| s.ends_with(b" SIZE=28")).unwrap_or(false), "MAIL FROM carries SIZE");

    // A session fed byte by byte reaches the same end.
    let envelope = cascabel_mail::Envelope::new(addr("from@example.com"), vec![addr("a@example.org")]).unwrap();
    let mut s1 = Session::new(dom("c.example.com"), Security::LocalRelayPlaintext, envelope, msg.to_vec(), false);
    let mut sink = sink::State::new(Conf::plain());
    let mut pending: Vec<u8> = Conf::plain().greeting;
    let mut done = false;
    let mut steps = 0;
    while !done && steps < 10000 {
        steps += 1;
        let step = if pending.is_empty() { s1.advance() } else { let b = pending.remove(0); s1.receive(&[b]) };
        match step {
            Step::Send(bytes) => pending.extend(sink.on_bytes(&bytes)),
            Step::Wait => {}
            Step::Accepted(_) => {}
            Step::Closed => done = true,
            Step::Failed(_) | Step::StartTls => break,
        }
    }
    c.check(done && sink.messages.len() == 1, "byte-at-a-time conversation completes");
}

fn check_socket(c: &mut Checks) {
    c.section("loopback sink");
    let (listener, port) = sink::bind();
    let log: Arc<Mutex<Vec<sink::State>>> = Arc::new(Mutex::new(Vec::new()));
    let mut bad = Conf::plain();
    bad.message_code = 451;
    // Five connections: delivery, retry of an acknowledged job (no connection), a 451, the retry
    // after it, a big message, and TLS-required to the same plain sink.
    let handle = sink::serve(listener, Conf::plain(), 3, log.clone());
    let mlog = Arc::new(cascabel_mailer::MemoryLog::new());
    let mailer = Mailer::local_relay_plaintext(port, dom("app.example.com"), Mailbox::new(addr("noreply@example.com")))
        .logging(mlog.clone());
    let m = full_message("socket", "Ops", Vec::new());
    let job = MailJob::new(MailKey::new(b"invite:42").unwrap(), &m, &stamp(4)).ok().unwrap();
    let mut dlog = MemDeliveryLog::new();
    let mut connect = |mm: &Mailer| mm.connect_tcp();
    let r1 = send_job(&job, &mut dlog, &mailer, &mut connect);
    c.check(r1.as_ref().map(|o| *o == Outcome::Sent(250)).unwrap_or(false), "send_job: sent");
    let r2 = send_job(&job, &mut dlog, &mailer, &mut connect);
    c.check(r2.as_ref().map(|o| *o == Outcome::AlreadySent).unwrap_or(false), "send_job again: already sent, nothing sent");
    let ev = mlog.events();
    c.check(ev.len() == 2 && matches!(ev[0], cascabel_mailer::MailEvent::Sent { code: 250, recipients: 4, bytes } if bytes == job.message.len() as u64)
        && ev[1] == cascabel_mailer::MailEvent::AlreadySent, "send_job: logged sent (code, count, size), then already sent");
    let big = Rng(9).bytes(2 * 1024 * 1024);
    let mb = full_message("big", "Ops", vec![Attachment::new(t("big.bin"), Media::Octet, big.clone()).unwrap()]);
    let job2 = MailJob::new(MailKey::new(b"big").unwrap(), &mb, &stamp(5)).ok().unwrap();
    let r3 = send_job(&job2, &mut dlog, &mailer, &mut connect);
    c.check(r3.is_ok(), "big message over TCP");
    // TLS required, to a sink that offers no STARTTLS: fails closed.
    let strict = Mailer::smtp(dom("localhost.test"), port, Some(Credentials::new(b"u", b"p").unwrap()), dom("app.example.com"), Mailbox::new(addr("noreply@example.com")));
    let job3 = MailJob::new(MailKey::new(b"strict").unwrap(), &m, &stamp(6)).ok().unwrap();
    let mut connect_local = |_m: &Mailer| -> Result<cascabel_mailer::TcpTransport, MailError> { mailer.connect_tcp() };
    let r4 = send_job(&job3, &mut dlog, &strict, &mut connect_local);
    c.check(r4.err().map(|e| e.code()) == Some("mail.tls.unavailable"), "Mailer::smtp to a plain server: mail.tls.unavailable");
    c.check(!dlog.acknowledged(&MailKey::new(b"strict").unwrap()), "and nothing recorded");
    let _ = handle.join();
    let states = log.lock().unwrap();
    c.check(states.len() == 3, "three connections were made (the acknowledged retry made none)");
    if states.len() == 3 {
        c.check(states[0].messages.len() == 1 && states[0].messages[0] == job.message, "the captured message is the rendered bytes");
        c.check(read(&states[0].messages[0]).map(|r| r.subject == b"socket").unwrap_or(false), "and reads back");
        c.check(states[1].messages.len() == 1 && read(&states[1].messages[0]).map(|r| r.attachments[0].bytes == big).unwrap_or(false), "big attachment intact");
        c.check(states[2].messages.is_empty() && !states[2].saw(b"AUTH") && !states[2].saw(b"MAIL"), "strict: no AUTH, no MAIL on the wire");
    }

    // A 451 at the end of DATA: not recorded, so a retry sends again.
    let (listener, port) = sink::bind();
    let log2: Arc<Mutex<Vec<sink::State>>> = Arc::new(Mutex::new(Vec::new()));
    let h2 = sink::serve(listener, bad, 1, log2.clone());
    let mailer2 = Mailer::local_relay_plaintext(port, dom("app.example.com"), Mailbox::new(addr("noreply@example.com")));
    let job4 = MailJob::new(MailKey::new(b"retry").unwrap(), &m, &stamp(7)).ok().unwrap();
    let r5 = send_job(&job4, &mut dlog, &mailer2, &mut connect);
    c.check(r5.err().map(|e| e.transient()) == Some(true), "451: transient error");
    c.check(!dlog.acknowledged(&MailKey::new(b"retry").unwrap()), "451: not recorded, so it will be retried");
    let _ = h2.join();
}

struct Invite {
    team: Text,
    inviter: Text,
}

impl MailArgs for Invite {
    fn params() -> Vec<Param> {
        vec![
            Param { name: "team", kind: ParamKind::Text, note: "the team's display name" },
            Param { name: "inviter", kind: ParamKind::Text, note: "who sent the invitation" },
        ]
    }
    fn example() -> Invite {
        Invite { team: t("Builders"), inviter: t("Ann") }
    }
}

fn check_describe(c: &mut Checks) {
    c.section("describe");
    let invite: MailDecl<Invite> = MailDecl {
        name: "team_invite",
        purpose: "Invites someone to join a team.",
        subject: |a| text(&[b"Join ", a.team.as_bytes()]),
        body: |a| Some(Body::text(PlainBody::new(&[a.inviter.as_bytes(), b" invited you to ", a.team.as_bytes(), b"."].concat())?)),
    };
    let dup: MailDecl<Invite> = MailDecl { name: "team_invite", purpose: "again", subject: |a| text(&[a.team.as_bytes()]), body: |_| None };
    let cat = describe(&[&invite], None);
    c.check(cat.ok() && cat.rows.len() == 1, "one sound mail");
    let md = cat.markdown();
    c.check(md.contains("| `team_invite` | Invites someone to join a team. | `team`: text, `inviter`: text | Join Builders | Ann invited you to Builders. | no |"), "markdown row");
    let json = cat.json();
    c.check(cascabel_json::decode(&json).is_ok(), "describe JSON decodes");
    c.check(s(&json).contains("\"name\":\"team_invite\"") && s(&json).contains("\"count\":1"), "JSON fields");
    let both = describe(&[&invite, &dup], None);
    let probs = both.problems();
    c.check(!both.ok() && probs.iter().any(|p| p.1 == "mail.decl.duplicate"), "duplicate name found");
    let m = invite.compose(&Invite { team: t("Q\u{e9}"), inviter: t("Bo") }, Mailbox::new(addr("a@example.com")), Mailbox::new(addr("b@example.com")));
    let ok = match m {
        Ok(msg) => read(&msg.render(&stamp(2)))
            .map(|r| r.subject == "Join Qé".as_bytes() && cascabel_mail::read::field(&r.fields, b"X-Cascabel-Mail") == Some(&b"team_invite"[..]))
            .unwrap_or(false),
        Err(_) => false,
    };
    c.check(ok, "compose: subject and X-Cascabel-Mail");
    let evil = invite.compose(&Invite { team: t("x"), inviter: t("y") }, Mailbox::new(addr("a@example.com")), Mailbox::new(addr("b@example.com")));
    c.check(evil.is_ok(), "compose ok");
    c.check(text(&[b"Join ", b"x\r\nBcc: v@x.co"]).is_none(), "a builder cannot smuggle CR LF into a subject");
    let mailer = Mailer::smtp(dom("smtp.example.com"), 587, Some(Credentials::new(b"apikey", b"hunter2").unwrap()), dom("app.example.com"), Mailbox::new(addr("noreply@example.com")));
    let cat2 = describe(&[&invite], Some(&mailer));
    let md2 = cat2.markdown();
    c.check(md2.contains("TLS required") && md2.contains("AUTH as apikey") && !md2.contains("hunter2"), "transport rows; the password never shown");
}

fn check_memory_transport(c: &mut Checks) {
    c.section("memory transport");
    let creds = Credentials::new(b"apikey", b"hunter2").unwrap();
    let mailer = Mailer::smtp(
        dom("smtp.example.com"),
        587,
        Some(creds),
        dom("app.example.com"),
        Mailbox::new(addr("noreply@example.com")),
    );

    // 1. Successful Mailer::smtp delivery with STARTTLS + AUTH PLAIN through MemoryTransport.
    let inbox = MemoryInbox::new();
    let mut msg = Message::new(
        Mailbox::new(addr("noreply@example.com")),
        Mailbox::new(addr("alice@example.org")),
        t("Reset your password"),
        Body::text(plain("Line one\r\n.dot-line\r\nLine three")),
    );
    msg = msg.to(Mailbox::new(addr("bob@example.org"))).unwrap();
    let job = MailJob::new(MailKey::new(b"reset:1").unwrap(), &msg, &stamp(10)).ok().unwrap();
    let mut dlog = MemDeliveryLog::new();
    let mut connect = |_: &Mailer| Ok(inbox.transport());
    let res = send_job(&job, &mut dlog, &mailer, &mut connect);
    c.check(res.as_ref().ok() == Some(&Outcome::Sent(250)), "memory: Mailer::smtp + STARTTLS + AUTH PLAIN succeeds");
    c.check(dlog.acknowledged(&job.key), "memory: delivery log acknowledged key");
    c.check(inbox.saw_command(b"STARTTLS") && inbox.saw_command(b"AUTH PLAIN"), "memory: STARTTLS and AUTH PLAIN ran");
    let msgs = inbox.messages();
    c.check(msgs.len() == 1, "memory: exactly one message captured");
    if msgs.len() == 1 {
        c.check(msgs[0].from == "noreply@example.com", "memory: captured sender");
        c.check(
            msgs[0].recipients == vec!["alice@example.org".to_string(), "bob@example.org".to_string()],
            "memory: captured recipients",
        );
        c.check(msgs[0].tls && msgs[0].auth_user.as_deref() == Some("apikey"), "memory: TLS and auth_user recorded");
        c.check(msgs[0].message == job.message, "memory: captured unstuffed RFC 5322 bytes match rendered message");
        c.check(
            read(&msgs[0].message).map(|r| r.subject == b"Reset your password").unwrap_or(false),
            "memory: captured message parses back cleanly",
        );
    }

    // 2. Refused STARTTLS -> credentials are NEVER sent and delivery returns error.
    let fail_tls_inbox = MemoryInbox::new().fail_starttls();
    let job_tls = MailJob::new(MailKey::new(b"reset:2").unwrap(), &msg, &stamp(11)).ok().unwrap();
    let mut connect_tls = |_: &Mailer| Ok(fail_tls_inbox.transport());
    let r_tls = send_job(&job_tls, &mut dlog, &mailer, &mut connect_tls);
    c.check(
        r_tls.as_ref().err().map(|e| e.code()) == Some("mail.smtp.starttls_rejected"),
        "memory: fail_starttls returns mail.smtp.starttls_rejected",
    );
    c.check(!fail_tls_inbox.saw_command(b"AUTH"), "memory: credentials are NEVER sent when STARTTLS is refused");
    c.check(fail_tls_inbox.is_empty() && !dlog.acknowledged(&job_tls.key), "memory: fail_starttls captures 0 messages");

    // 3. Refused AUTH -> error reported and 0 messages captured.
    let bad_auth_inbox = MemoryInbox::new().reject_auth();
    let job_auth = MailJob::new(MailKey::new(b"reset:3").unwrap(), &msg, &stamp(12)).ok().unwrap();
    let mut connect_auth = |_: &Mailer| Ok(bad_auth_inbox.transport());
    let r_auth = send_job(&job_auth, &mut dlog, &mailer, &mut connect_auth);
    c.check(
        r_auth.as_ref().err().map(|e| e.code()) == Some("mail.auth.rejected"),
        "memory: reject_auth returns mail.auth.rejected",
    );
    c.check(!bad_auth_inbox.saw_command(b"MAIL"), "memory: reject_auth stops before MAIL FROM");
    c.check(bad_auth_inbox.is_empty(), "memory: reject_auth captures 0 messages");

    // 4. Refused recipient 550 -> permanent error and 0 messages captured.
    let bad_rcpt_inbox = MemoryInbox::new().reject_recipient(550);
    let job_rcpt = MailJob::new(MailKey::new(b"reset:4").unwrap(), &msg, &stamp(13)).ok().unwrap();
    let mut connect_rcpt = |_: &Mailer| Ok(bad_rcpt_inbox.transport());
    let r_rcpt = send_job(&job_rcpt, &mut dlog, &mailer, &mut connect_rcpt);
    c.check(
        r_rcpt.as_ref().err().map(|e| (e.code(), e.transient(), e.reply_code()))
            == Some(("mail.smtp.recipient_rejected", false, 550)),
        "memory: reject_recipient(550) returns permanent mail.smtp.recipient_rejected",
    );
    c.check(!bad_rcpt_inbox.saw_command(b"DATA"), "memory: reject_recipient stops before DATA");
    c.check(bad_rcpt_inbox.is_empty(), "memory: reject_recipient captures 0 messages");

    // 5. Direct deliver() with standalone MemoryTransport::new().
    let mut direct = MemoryTransport::new();
    let session = mailer.session(job.envelope.clone(), job.message.clone());
    let r_direct = deliver(&mut direct, session, mailer.tls_name(), &mut |_| {});
    c.check(r_direct.as_ref().ok() == Some(&250) && direct.inbox().len() == 1, "memory: direct deliver() with MemoryTransport::new()");
}

fn check_codes(c: &mut Checks) {
    c.section("error codes");
    use cascabel_mail::{Io, Stage};
    let all = [
        MailError::Reply(Fault::TooLong), MailError::Reply(Fault::BareLf), MailError::Reply(Fault::BadCode),
        MailError::Reply(Fault::MixedCodes), MailError::Reply(Fault::BadSeparator), MailError::Reply(Fault::TooManyLines),
        MailError::ReplyOverflow, MailError::UnexpectedData, MailError::Rejected(Stage::Greeting, 554),
        MailError::Rejected(Stage::Ehlo, 500), MailError::Rejected(Stage::StartTls, 454), MailError::Rejected(Stage::Mail, 550),
        MailError::Rejected(Stage::Data, 554), MailError::Rejected(Stage::Message, 552), MailError::RecipientRejected(550),
        MailError::TlsUnavailable, MailError::TlsFailed, MailError::TlsInjection, MailError::AuthUnavailable,
        MailError::AuthRejected(535), MailError::TooLarge, MailError::Invalid, MailError::Io(Io::Connect), MailError::Io(Io::Read),
        MailError::Io(Io::Write), MailError::Io(Io::Timeout), MailError::Io(Io::Closed),
    ];
    let mut seen: Vec<&'static str> = Vec::new();
    for e in all.iter() {
        let code = e.code();
        c.check(code.starts_with("mail.") && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_'), &format!("code shape {}", code));
        c.check(!seen.contains(&code), &format!("code unique {}", code));
        seen.push(code);
    }
    println!("error codes: {}", seen.join(" "));
}

/// A listener that never accepts and whose queue is full drops the next SYN, so a connection to it
/// hangs like one to a host that does not answer.
/// Both parts have to be kept.
fn silent_server() -> (std::net::TcpListener, Vec<std::net::TcpStream>, bool) {
    use std::os::fd::AsRawFd;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    // The default backlog can exceed the process's file limit. Linux admits up to
    // backlog + 1 connections, so a backlog of one needs at most three probes.
    assert_eq!(std::os::linux::listen(listener.as_raw_fd() as u32, 1), 0);
    let address = listener.local_addr().unwrap();
    let mut held = Vec::new();
    for _ in 0..3 {
        match std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(200)) {
            Ok(s) => held.push(s),
            Err(e) => return (listener, held, e.kind() == std::io::ErrorKind::TimedOut),
        }
    }
    (listener, held, false)
}

/// Waits for the whole `CONNECT_LIMIT` through the route that an app uses. It runs beside the
/// other checks. Gives the seconds it took and whether it ended with `mail.io.connect`.
fn relay_limit() -> std::thread::JoinHandle<(f64, bool)> {
    std::thread::spawn(|| {
        let (listener, _held, full) = silent_server();
        let port = listener.local_addr().unwrap().port();
        let mailer = Mailer::local_relay_plaintext(port, dom("app.example.com"), Mailbox::new(addr("noreply@example.com")));
        let start = std::time::Instant::now();
        let refused = matches!(mailer.connect_tcp(), Err(e) if e.code() == "mail.io.connect");
        (start.elapsed().as_secs_f64(), full && refused)
    })
}

/// Connecting gives up in time, and one silent address leaves time for the next.
fn check_connect(c: &mut Checks) {
    use std::net::TcpListener;
    use std::time::{Duration, Instant};
    c.section("connect limit");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let place = format!("{}", address);
    let first = connect_within(&place, Duration::from_secs(5));
    c.check(first.is_ok(), "connect: a listening server is reached");
    let (silent, _held, full) = silent_server();
    let place = format!("{}", silent.local_addr().unwrap());
    c.check(full, "connect: the queue of the silent server is full");
    let start = Instant::now();
    let r = connect_within(&place, Duration::from_millis(300));
    let took = start.elapsed();
    c.check(matches!(&r, Err(e) if e.code() == "mail.io.connect"), "connect: a silent server is an error");
    c.check(took >= Duration::from_millis(250) && took < Duration::from_secs(5), "connect: and it ends within the limit");
    c.check(connect_within(&place, Duration::ZERO).is_err(), "connect: no time, no attempt");
    let start = Instant::now();
    let second = connect_any(&[silent.local_addr().unwrap(), address], Duration::from_secs(2));
    let took = start.elapsed();
    c.check(second.is_ok(), "connect: a silent address leaves time for the next one");
    c.check(took >= Duration::from_millis(900) && took < Duration::from_millis(1900), "connect: and it gets its share only");
    c.check(connect_any(&[], Duration::from_secs(1)).is_err(), "connect: no address is an error");
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0, section: "", counts: Vec::new() };
    let relay = relay_limit();
    check_wire(&mut c);
    check_reply(&mut c);
    check_values(&mut c);
    check_message(&mut c);
    check_session(&mut c);
    check_socket(&mut c);
    check_connect(&mut c);
    check_memory_transport(&mut c);
    check_describe(&mut c);
    check_codes(&mut c);
    c.section("connect limit of a relay");
    let (took, refused) = relay.join().unwrap();
    c.check(refused, "connect_tcp: a silent relay is mail.io.connect");
    c.check(took > 28.0 && took < 45.0, "connect_tcp: after about 30 seconds");
    let parts: Vec<String> = c.counts.iter().map(|(k, v)| format!("\"{}\":{}", k, v)).collect();
    println!("STATUS-TESTED {{{}}}", parts.join(","));
    println!("mail self-check: {} passed, {} failed", c.passed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
