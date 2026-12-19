//! Self-checks for `cascabel_deploy` (pure crate).

use cascabel_deploy::{
    cidr_contains, is_https_proto, is_sorted_asc, parse_ipv4, resolve_forwarded,
    select_expired_backups, valid_forwarded_host, BackupPolicy, Cidr, DeployError, Ipv4,
    Lifecycle, LifecycleState, TrustedProxies, MAX_KEEP_BACKUPS, MAX_TRUSTED_CIDRS,
};

struct Runner {
    checks: usize,
    failed: usize,
}

impl Runner {
    fn new() -> Runner {
        Runner { checks: 0, failed: 0 }
    }

    fn check(&mut self, name: &str, ok: bool) {
        self.checks += 1;
        if !ok {
            self.failed += 1;
            eprintln!("FAIL: {}", name);
        }
    }
}

fn ip(a: u8, b: u8, c: u8, d: u8) -> Ipv4 {
    Ipv4::from_octets(a, b, c, d)
}

fn ok<T>(res: Result<T, DeployError>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("unexpected DeployError: {}", e.code()),
    }
}

fn test_ipv4_and_cidr(r: &mut Runner) {
    r.check("parse 0.0.0.0", parse_ipv4(b"0.0.0.0") == Some(ip(0, 0, 0, 0)));
    r.check("parse 127.0.0.1", parse_ipv4(b"127.0.0.1") == Some(Ipv4::LOCALHOST));
    r.check("parse 255.255.255.255", parse_ipv4(b"255.255.255.255") == Some(ip(255, 255, 255, 255)));
    r.check("parse 10.20.30.40", parse_ipv4(b"10.20.30.40") == Some(ip(10, 20, 30, 40)));
    r.check("format 10.20.30.40", ip(10, 20, 30, 40).format_bytes() == b"10.20.30.40".to_vec());

    // Invalid IPv4 strings must all return None.
    let bad: &[&[u8]] = &[
        b"",
        b"1.2.3",
        b"1.2.3.4.5",
        b"1.2.3.",
        b".1.2.3",
        b"01.2.3.4",
        b"1.02.3.4",
        b"1.2.3.00",
        b"256.0.0.1",
        b"1.2.3.999",
        b"127.0.0.1:8080",
        b" 127.0.0.1",
        b"127.0.0.1 ",
        b"a.b.c.d",
        b"123.123.123.1234",
    ];
    for case in bad.iter() {
        r.check("reject bad ipv4", parse_ipv4(case).is_none());
    }

    r.check("cidr /33 rejected", Cidr::from_octets(10, 0, 0, 0, 33) == Err(DeployError::InvalidPrefixLen));

    let c8 = ok(Cidr::from_octets(10, 9, 8, 7, 8));
    r.check("cidr /8 masks host bits", c8.network() == ip(10, 0, 0, 0));
    r.check("cidr /8 contains 10.255.0.1", cidr_contains(c8, ip(10, 255, 0, 1)));
    r.check("cidr /8 excludes 11.0.0.1", !cidr_contains(c8, ip(11, 0, 0, 1)));

    let c24 = ok(Cidr::from_octets(192, 168, 10, 55, 24));
    r.check("cidr /24 contains 192.168.10.254", cidr_contains(c24, ip(192, 168, 10, 254)));
    r.check("cidr /24 excludes 192.168.11.1", !cidr_contains(c24, ip(192, 168, 11, 1)));

    let c0 = ok(Cidr::from_octets(10, 0, 0, 0, 0));
    r.check("cidr /0 matches any", cidr_contains(c0, ip(203, 0, 113, 9)));

    let c32 = Cidr::loopback();
    r.check("cidr /32 matches localhost", cidr_contains(c32, Ipv4::LOCALHOST));
    r.check("cidr /32 excludes 127.0.0.2", !cidr_contains(c32, ip(127, 0, 0, 2)));

    let mut tp = TrustedProxies::empty();
    r.check("empty trusts nothing", !tp.is_trusted(Ipv4::LOCALHOST));
    for i in 0..MAX_TRUSTED_CIDRS {
        let res = tp.add_ipv4(ip(10, 0, (i / 256) as u8, (i % 256) as u8));
        r.check("add within cap", res.is_ok());
    }
    r.check("65th cidr rejected", tp.add_ipv4(Ipv4::LOCALHOST) == Err(DeployError::TooManyCidrs));
}

fn test_proxy_spoofing(r: &mut Runner) {
    let mut proxies = TrustedProxies::loopback();
    ok(proxies.add_cidr(ok(Cidr::from_octets(10, 0, 0, 0, 8))));

    // Untrusted peer spoofing every header: ALL MUST BE IGNORED.
    let attacker = ip(198, 51, 100, 77);
    let spoofed = resolve_forwarded(
        &proxies,
        attacker,
        Some(b"203.0.113.9, 127.0.0.1"),
        Some(b"https"),
        Some(b"admin.internal.example"),
    );
    r.check("untrusted client_ip == peer", spoofed.client_ip() == attacker);
    r.check("untrusted is_https == false", !spoofed.is_https());
    r.check("untrusted host == None", spoofed.forwarded_host_bytes().is_none());
    r.check("untrusted via_trusted_proxy == false", !spoofed.via_trusted_proxy());

    // Trusted proxy: right-to-left strips trusted hops and ignores spoofed left entries.
    let chain = resolve_forwarded(
        &proxies,
        Ipv4::LOCALHOST,
        Some(b"198.51.100.99, 203.0.113.5, 10.1.2.3, 127.0.0.1"),
        Some(b"HtTpS"),
        Some(b"app.example.com:8443"),
    );
    r.check("trusted client_ip rightmost untrusted", chain.client_ip() == ip(203, 0, 113, 5));
    r.check("trusted is_https case-insensitive", chain.is_https());
    r.check("trusted forwarded_host", chain.forwarded_host() == Some("app.example.com:8443"));
    r.check("trusted via_trusted_proxy", chain.via_trusted_proxy());

    // All hops trusted -> falls back to peer_ip.
    let all_trusted = resolve_forwarded(&proxies, Ipv4::LOCALHOST, Some(b"10.1.1.1, 127.0.0.1"), Some(b"http"), None);
    r.check("all trusted -> peer_ip", all_trusted.client_ip() == Ipv4::LOCALHOST);
    r.check("http proto -> false", !all_trusted.is_https());

    // Malformed intermediate hop -> fail closed to peer_ip (must NOT skip past garbage to 198.51.100.99).
    let malformed = resolve_forwarded(
        &proxies,
        Ipv4::LOCALHOST,
        Some(b"198.51.100.99, not-an-ip, 10.0.0.2"),
        Some(b"https, http"),
        Some(b"evil.com\r\nX-Injected: 1"),
    );
    r.check("malformed hop fails closed", malformed.client_ip() == Ipv4::LOCALHOST);
    r.check("multi proto fails closed", !malformed.is_https());
    r.check("CRLF host rejected", malformed.forwarded_host_bytes().is_none());

    // Empty / trailing comma / > 16 hops / oversized XFF -> fail closed to peer_ip.
    r.check("empty xff -> peer_ip", resolve_forwarded(&proxies, Ipv4::LOCALHOST, Some(b""), None, None).client_ip() == Ipv4::LOCALHOST);
    r.check("trailing comma -> peer_ip", resolve_forwarded(&proxies, Ipv4::LOCALHOST, Some(b"203.0.113.5, "), None, None).client_ip() == Ipv4::LOCALHOST);
    let many_hops = b"1.1.1.1,10.0.0.1,10.0.0.2,10.0.0.3,10.0.0.4,10.0.0.5,10.0.0.6,10.0.0.7,10.0.0.8,10.0.0.9,10.0.0.10,10.0.0.11,10.0.0.12,10.0.0.13,10.0.0.14,10.0.0.15,10.0.0.16";
    r.check(">16 hops -> peer_ip", resolve_forwarded(&proxies, Ipv4::LOCALHOST, Some(many_hops), None, None).client_ip() == Ipv4::LOCALHOST);
    let huge = vec![b'1'; 2049];
    r.check("oversized xff -> peer_ip", resolve_forwarded(&proxies, Ipv4::LOCALHOST, Some(&huge), None, None).client_ip() == Ipv4::LOCALHOST);

    // Proto & Host edge cases.
    r.check("is_https_proto https", is_https_proto(b"https"));
    r.check("is_https_proto HTTPS", is_https_proto(b"HTTPS"));
    r.check("is_https_proto http false", !is_https_proto(b"http"));
    r.check("is_https_proto trailing space false", !is_https_proto(b"https "));

    r.check("host valid", valid_forwarded_host(b"api.example.com:443"));
    r.check("host space rejected", !valid_forwarded_host(b"bad host"));
    r.check("host tab rejected", !valid_forwarded_host(b"bad\thost"));
    r.check("host lf rejected", !valid_forwarded_host(b"bad\nhost"));
    r.check("host slash rejected", !valid_forwarded_host(b"bad/path"));
    r.check("host at rejected", !valid_forwarded_host(b"user@host"));
    r.check("host empty rejected", !valid_forwarded_host(b""));
    let host_256 = vec![b'a'; 256];
    r.check("host >255 rejected", !valid_forwarded_host(&host_256));
}

fn admit_refused(lc: &mut Lifecycle) -> bool {
    match lc.admit() {
        Some(t) => {
            lc.finish(t);
            false
        }
        None => true,
    }
}

fn test_lifecycle(r: &mut Runner) {
    r.check("zero max_in_flight rejected", Lifecycle::new(0).is_err());

    let mut lc = ok(Lifecycle::new(2));
    r.check("starts Starting", lc.state() == LifecycleState::Starting);
    r.check("Starting livez 200", lc.livez_status() == 200);
    r.check("Starting readyz 503", lc.readyz_status(true) == 503);
    r.check("Starting admit None", admit_refused(&mut lc));
    r.check("Starting can_exit false", !lc.can_exit(0));

    r.check("mark_ready true", lc.mark_ready());
    r.check("state Ready", lc.state() == LifecycleState::Ready);
    r.check("Ready readyz(true) 200", lc.readyz_status(true) == 200);
    r.check("Ready readyz(false) 503", lc.readyz_status(false) == 503);
    r.check("Ready can_exit false", !lc.can_exit(999999));

    let t1 = lc.admit().unwrap();
    let t2 = lc.admit().unwrap();
    r.check("in_flight == 2", lc.in_flight() == 2);
    r.check("at capacity admit None", admit_refused(&mut lc));
    r.check("mark_stopped refused while in_flight > 0", !lc.mark_stopped());

    lc.finish(t1);
    r.check("in_flight == 1", lc.in_flight() == 1);

    // Begin drain with grace 5000 at t=1000 -> deadline 6000.
    lc.begin_drain(1000, 5000);
    r.check("state Draining", lc.state() == LifecycleState::Draining);
    r.check("deadline == 6000", lc.deadline_ms() == 6000);
    r.check("Draining livez 200", lc.livez_status() == 200);
    r.check("Draining readyz(true) 503", lc.readyz_status(true) == 503);
    r.check("Draining admit None", admit_refused(&mut lc));
    r.check("Draining -> Ready refused", !lc.mark_ready());
    r.check("still Draining", lc.state() == LifecycleState::Draining);

    // Repeated begin_drain does not push deadline forward.
    lc.begin_drain(4000, 5000);
    r.check("deadline unchanged on 2nd drain", lc.deadline_ms() == 6000);

    r.check("can_exit false before deadline with in_flight=1", !lc.can_exit(5999));
    r.check("can_exit true at deadline even with in_flight=1", lc.can_exit(6000));

    lc.finish(t2);
    r.check("in_flight == 0", lc.in_flight() == 0);
    r.check("can_exit true when in_flight==0", lc.can_exit(1001));
    r.check("mark_stopped true", lc.mark_stopped());
    r.check("state Stopped", lc.state() == LifecycleState::Stopped);
    r.check("Stopped livez 503", lc.livez_status() == 503);
    r.check("Stopped readyz 503", lc.readyz_status(true) == 503);
    r.check("Stopped -> Ready refused", !lc.mark_ready());
    lc.begin_drain(7000, 1000);
    r.check("Stopped stays Stopped on begin_drain", lc.state() == LifecycleState::Stopped);
    r.check("Stopped can_exit true", lc.can_exit(0));

    // Saturating deadline check.
    let mut sat = ok(Lifecycle::new(1));
    sat.begin_drain(u64::MAX - 10, 100);
    r.check("saturating deadline u64::MAX", sat.deadline_ms() == u64::MAX);
}

fn test_backup_retention(r: &mut Runner) {
    r.check("keep 0 rejected", BackupPolicy::new(0) == Err(DeployError::ZeroKeepCount));
    r.check("keep > MAX rejected", BackupPolicy::new(MAX_KEEP_BACKUPS + 1) == Err(DeployError::KeepCountTooLarge));
    let p2 = ok(BackupPolicy::new(2));
    r.check("keep_count == 2", p2.keep_count() == 2);

    r.check("empty sorted", is_sorted_asc(&[]));
    r.check("single sorted", is_sorted_asc(&[100]));
    r.check("unsorted detected", !is_sorted_asc(&[200, 100]));
    r.check("unsorted rejected", select_expired_backups(&[300, 100, 200], &p2) == Err(DeployError::UnsortedBackups));

    r.check("0 backups -> prune []", select_expired_backups(&[], &p2) == Ok(Vec::new()));
    r.check("1 backup <= 2 -> prune []", select_expired_backups(&[100], &p2) == Ok(Vec::new()));
    r.check("2 backups <= 2 -> prune []", select_expired_backups(&[100, 200], &p2) == Ok(Vec::new()));
    r.check("5 backups keep 2 -> [0,1,2]", select_expired_backups(&[100, 200, 300, 400, 500], &p2) == Ok(vec![0, 1, 2]));

    let p1 = ok(BackupPolicy::new(1));
    let res = ok(select_expired_backups(&[10, 10, 20], &p1));
    r.check("equal timestamps keep newest", res == vec![0, 1]);
}

fn main() {
    let mut r = Runner::new();
    test_ipv4_and_cidr(&mut r);
    test_proxy_spoofing(&mut r);
    test_lifecycle(&mut r);
    test_backup_retention(&mut r);
    println!("deploy self-check: {} checks, {} failed", r.checks, r.failed);
    if r.failed != 0 {
        std::process::exit(1);
    }
}
