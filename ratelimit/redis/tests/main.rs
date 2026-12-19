use cascabel_redis_bucket::RedisScript;
use cascabel_redis_bucket::{Bucket, Decision, Error, RedisBuckets, RedisMarkers, RedisRecords};
use cascabel_redis_bucket::{LeaseScope, RedisLeases};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Barrier};
use std::time::Duration;

fn bucket(id: u8, n: u32) -> Bucket {
    Bucket::new([id; 32], n, 60000).unwrap()
}

fn client(port: u16) -> RedisBuckets {
    RedisBuckets::loopback("test:budget", port, Duration::from_secs(2)).unwrap()
}

fn fake(answer: &'static [u8], expected: Result<Decision, Error>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut input = [0; 4096];
        let mut used = 0;
        while !input[..used].ends_with(b"$5\r\n60000\r\n") {
            let n = stream.read(&mut input[used..]).unwrap();
            assert!(n != 0);
            used += n;
        }
        assert!(input[..used].starts_with(b"*6\r\n$4\r\nEVAL\r\n"));
        if answer.is_empty() {
            assert_eq!(stream.read(&mut input).unwrap(), 0);
        } else {
            stream.write_all(answer).unwrap();
        }
    });
    let limit = if answer.is_empty() { 150 } else { 1500 };
    let backend =
        RedisBuckets::loopback("test:budget", port, Duration::from_millis(limit)).unwrap();
    assert_eq!(backend.spend(&[bucket(1, 1)]), expected);
    handler.join().unwrap();
}

fn offline() {
    channel_checks();
    script_checks();
    lease_checks();
    record_checks();
    assert!(RedisBuckets::loopback("x", 0, Duration::from_secs(1)).is_err());
    assert!(RedisBuckets::loopback("x", 1, Duration::from_secs(0)).is_err());
    for invalid in ["", "bad key", "bad:", "bad\r\n"] {
        assert!(RedisBuckets::loopback(invalid, 6379, Duration::from_secs(1)).is_err());
    }
    assert!(Bucket::new([1; 32], 0, 1).is_err());
    assert!(Bucket::new([1; 32], 1, 0).is_err());
    assert!(Bucket::new([1; 32], 65537, 1).is_err());
    assert!(Bucket::new([1; 32], 1, 4294967297).is_err());
    assert_eq!(client(1).spend(&[]), Err(Error::Configuration));
    assert_eq!(
        client(1).spend(&[bucket(1, 1), bucket(1, 1)]),
        Err(Error::Configuration)
    );
    let many: Vec<_> = (0..33).map(|i| bucket(i, 1)).collect();
    assert_eq!(client(1).spend(&many), Err(Error::Configuration));
    fake(b":1\r\n", Ok(Decision::Allowed));
    fake(b":0\r\n", Ok(Decision::Exhausted));
    fake(b":2\r\n", Err(Error::Unavailable));
    fake(b"-ERR\r\n", Err(Error::Unavailable));
    fake(b":1", Err(Error::Unavailable));
    fake(b"", Err(Error::Unavailable));
    println!("configuration, decisions, errors, truncation and timeout passed");
}

fn live() {
    channel_cost();
    live_script();
    live_leases();
    live_records();
    let db = client(6379);
    let full: Vec<_> = (32..64).map(|i| bucket(i, 1)).collect();
    assert_eq!(db.spend(&full), Ok(Decision::Allowed));
    assert_eq!(
        db.spend(&[bucket(32, 1), bucket(12, 1)]),
        Err(Error::Unavailable)
    );
    assert_eq!(db.spend(&[bucket(1, 1)]), Ok(Decision::Allowed));
    assert_eq!(
        db.spend(&[bucket(2, 1), bucket(1, 1)]),
        Ok(Decision::Exhausted)
    );
    assert_eq!(db.spend(&[bucket(2, 1)]), Ok(Decision::Allowed));
    assert_eq!(
        db.spend(&[bucket(3, 1), bucket(1, 2)]),
        Err(Error::Unavailable)
    );
    assert_eq!(db.spend(&[bucket(3, 1)]), Ok(Decision::Allowed));
    assert_eq!(db.spend(&[bucket(4, 1)]), Ok(Decision::Allowed));
    assert_eq!(db.spend(&[bucket(5, 1)]), Err(Error::Unavailable));
    assert_eq!(db.spend(&[bucket(6, 1)]), Err(Error::Unavailable));
    assert_eq!(db.spend(&[bucket(7, 1)]), Ok(Decision::Exhausted));
    assert_eq!(
        db.spend(&[bucket(8, 2), bucket(9, 2)]),
        Ok(Decision::Allowed)
    );
    let start = Arc::new(Barrier::new(12));
    let mut workers = Vec::new();
    for _ in 0..12 {
        let gate = start.clone();
        workers.push(std::thread::spawn(move || {
            let store = client(6379);
            gate.wait();
            store.spend(&[bucket(10, 4), bucket(11, 7)]).unwrap()
        }));
    }
    let mut allowed = 0;
    for w in workers {
        if w.join().unwrap() == Decision::Allowed {
            allowed += 1;
        }
    }
    assert_eq!(allowed, 4);
    for _ in 0..3 {
        assert_eq!(db.spend(&[bucket(11, 7)]), Ok(Decision::Allowed));
    }
    assert_eq!(db.spend(&[bucket(11, 7)]), Ok(Decision::Exhausted));
    println!("atomic debit, refill, drift, malformed state, clock rollback and 12 workers passed");
}

fn main() {
    if std::env::args().any(|s| s == "--live") {
        live();
    } else {
        offline();
    }
}

fn records(port: u16) -> RedisRecords {
    RedisRecords::loopback("test:records", port, Duration::from_secs(2)).unwrap()
}

fn record_reply(answer: &'static [u8]) -> Result<Option<Vec<u8>>, Error> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let expected = format!(
            "*2\r\n$6\r\nGETDEL\r\n$77\r\ntest:records:{}\r\n",
            "09".repeat(32)
        );
        let mut data = vec![0; expected.len()];
        stream.read_exact(&mut data).unwrap();
        assert_eq!(data, expected.as_bytes());
        stream.write_all(answer).unwrap();
    });
    let result = records(port).take(&[9; 32]);
    handler.join().unwrap();
    result
}

fn record_checks() {
    let id = [9; 32];
    for (value, ttl) in [
        (b"".as_slice(), 1),
        (b"x", 0),
        (b"x", 86401),
        (&[1; 4097], 1),
    ] {
        assert_eq!(
            records(1).reserve(&id, value, ttl),
            Err(Error::Configuration)
        );
    }
    assert_eq!(record_reply(b"$-1\r\n"), Ok(None));
    assert_eq!(record_reply(b"$3\r\nA\0B\r\n"), Ok(Some(b"A\0B".to_vec())));
    for malformed in [
        b"$0\r\n\r\n".as_slice(),
        b"$-2\r\n",
        b"$01\r\nx\r\n",
        b"$4097\r\n",
        b"$12345\r\n",
        b"$+\r\n",
        b"$2\r\na",
        b"$1\r\nax\n",
        b"-ERR\r\n",
    ] {
        assert_eq!(record_reply(malformed), Err(Error::Unavailable));
    }
    println!("record configuration, binary payloads, malformed replies and truncation passed");
}

fn live_records() {
    let db = records(6379);
    let marks = RedisMarkers::loopback("test:marks", 6379, Duration::from_secs(2)).unwrap();
    let id = [13; 32];
    assert_eq!(marks.mark(&id, 0), Err(Error::Configuration));
    assert_eq!(marks.contains(&id), Ok(false));
    marks.mark(&id, 10).unwrap();
    marks.mark(&id, 300).unwrap();
    assert_eq!(db.take(&id), Ok(None));
    let value = vec![99; 4096];
    assert!(db.reserve(&id, &value, 120).unwrap());
    assert!(!db.reserve(&id, b"replacement", 120).unwrap());
    let gate = Arc::new(Barrier::new(12));
    let mut jobs = Vec::new();
    for _ in 0..12 {
        let start = gate.clone();
        jobs.push(std::thread::spawn(move || {
            start.wait();
            records(6379).take(&id).unwrap()
        }));
    }
    let mut delivered = 0;
    for j in jobs {
        if let Some(bytes) = j.join().unwrap() {
            assert_eq!(bytes, value);
            delivered += 1;
        }
    }
    assert_eq!(delivered, 1);
    assert_eq!(db.take(&id), Ok(None));
    assert_eq!(marks.contains(&id), Ok(true));
    assert!(db.reserve(&id, b"next\r\n\0", 120).unwrap());
    println!("record collision, 12 concurrent consumers, marker isolation and renewal passed");
}

fn lease(id: u8) -> LeaseScope {
    LeaseScope {
        id: [id; 32],
        limit: 1,
    }
}
fn leases(port: u16) -> RedisLeases {
    RedisLeases::loopback("test:lease", port, Duration::from_secs(2), 60000).unwrap()
}
fn lease_checks() {
    let db = leases(1);
    let bad = Err(Error::Configuration);
    for scopes in [
        vec![],
        vec![lease(1); 2],
        vec![LeaseScope {
            id: [2; 32],
            limit: 0,
        }],
        (0..33).map(lease).collect(),
    ] {
        assert_eq!(db.join(b"member", &scopes), bad);
    }
    for member in [&[][..], &[0; 257]] {
        assert_eq!(db.renew(member, &[lease(1)]), bad);
    }
    for duration in [0, 999, 86_400_001] {
        assert!(matches!(
            RedisLeases::loopback("test", 1, Duration::from_secs(1), duration),
            Err(Error::Configuration)
        ));
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut data = [0; 4096];
        let mut n = 0;
        while !data[..n].ends_with(b"\r\n60000\r\n$1\r\n1\r\n") {
            let got = stream.read(&mut data[n..]).unwrap();
            assert!(got > 0);
            n += got;
        }
        drop(stream);
    });
    assert_eq!(
        leases(port).join(b"member", &[lease(1)]),
        Err(Error::Unavailable)
    );
    server.join().unwrap();
    println!("lease input checks and lost response passed");
}

fn live_leases() {
    let db = leases(6379);
    let gate = Arc::new(Barrier::new(12));
    let mut jobs = Vec::new();
    for i in 1u8..=12 {
        let gate = gate.clone();
        jobs.push(std::thread::spawn(move || {
            gate.wait();
            (i, leases(6379).join(&[i], &[lease(i), lease(20)]).unwrap())
        }));
    }
    let mut winners = Vec::new();
    for job in jobs {
        let (id, won) = job.join().unwrap();
        assert_eq!(db.renew(&[id], &[lease(id)]), Ok(won));
        if won {
            winners.push(id);
        }
    }
    assert_eq!(winners.len(), 1);
    let winner = winners[0];
    assert_eq!(db.join(&[winner], &[lease(20)]), Ok(false));
    db.leave(&[winner], &[lease(20)]).unwrap();
    assert_eq!(db.join(b"next", &[lease(20)]), Ok(true));
    db.leave(&[winner], &[lease(20)]).unwrap();
    assert_eq!(db.renew(b"next", &[lease(20)]), Ok(true));
    assert_eq!(db.renew(b"old", &[lease(21), lease(22)]), Ok(false));
    assert_eq!(db.join(b"fresh", &[lease(22)]), Ok(true));
    assert_eq!(
        db.join(b"broken", &[lease(23), lease(24)]),
        Err(Error::Unavailable)
    );
    assert_eq!(db.join(b"ok", &[lease(23)]), Ok(true));
    println!("12 concurrent multi-scope claims, late leave, expired renewal and wrong type passed");
}

fn script_reply(data: Vec<u8>) -> Result<Vec<Vec<u8>>, Error> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut request = [0; 256];
        let mut n = 0;
        while !request[..n].ends_with(b"$4\r\nlast\r\n") {
            let size = s.read(&mut request[n..]).unwrap();
            assert!(size > 0);
            n += size;
        }
        let _ = s.write_all(&data);
    });
    let db = RedisScript::loopback("return ARGV", port, Duration::from_secs(2)).unwrap();
    let result = db.run(&[b"key"], &[b"last"]);
    handler.join().unwrap();
    result
}

fn script_checks() {
    let db = RedisScript::loopback("return ARGV", 1, Duration::from_secs(1)).unwrap();
    let bad = Err(Error::Configuration);
    assert_eq!(db.run(&[], &[]), bad);
    assert_eq!(db.run(&[b""], &[]), bad);
    assert_eq!(db.run(&[&[1; 257]], &[]), bad);
    assert_eq!(db.run(&[b"k"; 33], &[]), bad);
    assert_eq!(db.run(&[b"k"], &[b""; 65]), bad);
    assert_eq!(db.run(&[b"k"], &[&[1; 4097]]), bad);
    assert_eq!(db.run(&[b"k"], &[&[1; 4096]; 16]), bad);
    for input in [
        b"*-1\r\n".as_slice(),
        b"*01\r\n",
        b"*257\r\n",
        b"*1\r\n$4097\r\n",
        b"*1\r\n$-1\r\n",
        b"*1\r\n*0\r\n",
        b"*1\r\n:1\r\n",
        b"*1\r\n$1\r\nx\n\n",
        b"*2\r\n$0\r\n\r\n",
        b"-ERR\r\n",
    ] {
        assert_eq!(script_reply(input.to_vec()), Err(Error::Unavailable));
    }
    let mut oversize = b"*17\r\n".to_vec();
    for _ in 0..16 {
        oversize.extend_from_slice(b"$4096\r\n");
        oversize.extend_from_slice(&[0; 4096]);
        oversize.extend_from_slice(b"\r\n");
    }
    oversize.extend_from_slice(b"$1\r\nx\r\n");
    assert_eq!(script_reply(oversize), Err(Error::Unavailable));
    println!("script request bounds and malformed or oversized flat replies passed");
}

fn live_script() {
    let db = RedisScript::loopback(
        "return {KEYS[1],ARGV[1],ARGV[2]}",
        6379,
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        db.run(&[b"key"], &[b"", b"a\r\n\0b"]).unwrap(),
        vec![b"key".to_vec(), vec![], b"a\r\n\0b".to_vec()]
    );
    let db = RedisScript::loopback("return ARGV", 6379, Duration::from_secs(2)).unwrap();
    assert!(db.run(&[b"key"], &[]).unwrap().is_empty());
    let db = RedisScript::loopback("return {1}", 6379, Duration::from_secs(2)).unwrap();
    assert_eq!(db.run(&[b"key"], &[]), Err(Error::Unavailable));
    println!("static scripts, binary arguments, empty and unsupported replies passed");
}

fn channel_checks() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = std::thread::spawn(move || {
        let read = |sock: &mut std::net::TcpStream, id: u8| {
            sock.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut data = [0; 256];
            let mut n = 0;
            while !data[..n].ends_with(&[b'$', b'1', 13, 10, id, 13, 10]) {
                let got = sock.read(&mut data[n..]).unwrap();
                assert!(got > 0);
                n += got;
            }
        };
        let (mut s, _) = listener.accept().unwrap();
        read(&mut s, b'a');
        s.write_all(b"*1\r\n$1\r\na\r\n").unwrap();
        read(&mut s, b'b');
        s.write_all(b"*1\r\n:1\r\n").unwrap();
        assert_eq!(s.read(&mut [0u8; 1]).unwrap(), 0);
        let (mut next, _) = listener.accept().unwrap();
        read(&mut next, b'c');
        next.write_all(b"*0\r\n").unwrap();
    });
    let db = RedisScript::loopback("return ARGV", port, Duration::from_secs(2)).unwrap();
    let mut channel = db.channel();
    assert_eq!(channel.run(&[b"k"], &[b"a"]).unwrap(), vec![b"a".to_vec()]);
    assert_eq!(channel.run(&[b"k"], &[b"b"]), Err(Error::Unavailable));
    assert_eq!(channel.run(&[b"k"], &[b"c"]), Ok(vec![]));
    handler.join().unwrap();
    println!(
        "same socket reused, malformed reply retired without replay, next call connected afresh"
    );
}

fn channel_cost() {
    let db = RedisScript::loopback("return ARGV", 6379, Duration::from_secs(2)).unwrap();
    let mut channel = db.channel();
    for reuse in [false, true, true, false] {
        let start = std::time::Instant::now();
        for i in 0..256u32 {
            let bytes = i.to_be_bytes();
            let result = if reuse {
                channel.run(&[b"key"], &[&bytes])
            } else {
                db.run(&[b"key"], &[&bytes])
            };
            assert_eq!(result.unwrap(), vec![bytes.to_vec()]);
        }
        println!(
            "256 script calls reuse={} elapsed_us={}",
            reuse,
            start.elapsed().as_micros()
        );
    }
}
