//! Self-check of `cascabel_concurrency` (Rust dialect).
//!
//! Exercises the lock hierarchy, linear capability receipts/outcomes, Write/Outbox/Hub/Reader
//! state-machine ordering contracts, and cursor + HTTP target parsing helpers.

use cascabel_concurrency::{
    abort_step, abort_tx, acquire_app, acquire_hub, acquire_hub_root, acquire_lock, acquire_nested,
    acquire_queue, acquire_queue_app, acquire_queue_root, begin_request, begin_tx, can_acquire,
    can_acquire_level, commit_step, commit_tx, deliver_next, enter_app, enter_root, exit_app,
    exit_root, finish_write, format_cursor, held_lock_level, held_lock_parent, parse_cursor,
    parse_u64_strict, release_app, release_hub, release_lock, release_queue, reply_req_id,
    round_trip_cursor, send_reply, snapshot_read, split_target_spans, stage_begin, stage_set,
    trim_ascii, tx_token_id, CommittedVersion, Cursor, HeldLock, HubLog, PendingOutbox, ReplyReceipt,
    SubView, TargetSpans, TxOutcome, WriteStep, LEVEL_APP, LEVEL_HUB, LEVEL_NONE, LEVEL_QUEUE,
};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL: {}", what);
        }
    }
}

/// Independent reference matching `server/src/push.rs::Cursor::parse` (before trim).
fn ref_parse_cursor(text: &str) -> Option<Cursor> {
    let bytes = text.trim().as_bytes();
    let mut dot: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'.' {
            if dot.is_some() {
                return None;
            }
            dot = Some(i);
        }
        i += 1;
    }
    let at = dot?;
    let lhs = std::str::from_utf8(&bytes[..at]).ok()?;
    let rhs = std::str::from_utf8(&bytes[at + 1..]).ok()?;
    if lhs.is_empty() || rhs.is_empty() || lhs.len() > 20 || rhs.len() > 20 {
        return None;
    }
    if !lhs.bytes().all(|b| b.is_ascii_digit()) || !rhs.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let epoch = lhs.parse::<u64>().ok()?;
    let seq = rhs.parse::<u64>().ok()?;
    Some(Cursor { epoch, seq })
}

fn expect_no_lock(opt: Option<cascabel_concurrency::HeldLock>) -> bool {
    match opt {
        Some(g) => {
            release_lock(g);
            false
        }
        None => true,
    }
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };

    // (A) Levelled lock hierarchy
    c.check(LEVEL_NONE == 0 && LEVEL_APP == 1 && LEVEL_HUB == 2 && LEVEL_QUEUE == 3, "level constants");
    for held in 0u8..=4 {
        for target in 0u8..=4 {
            c.check(can_acquire(held, target) == (held < target), "can_acquire matches <");
            c.check(
                can_acquire_level(held, target) == (held < target && target <= LEVEL_QUEUE),
                "can_acquire_level matches valid_edge",
            );
        }
    }

    // Typed linear rank tokens
    let r0 = enter_root();
    let (r0, l1) = enter_app(r0);
    let l2 = acquire_hub(&l1);
    let l3 = acquire_queue(&l2);
    release_queue(l3);
    release_hub(l2);
    let r0 = exit_app(r0, l1);
    let l1b = acquire_app(&r0);
    let l3b = acquire_queue_app(&l1b);
    release_queue(l3b);
    release_app(l1b);
    let l2b = acquire_hub_root(&r0);
    release_hub(l2b);
    let l3c = acquire_queue_root(&r0);
    release_queue(l3c);
    exit_root(r0);
    c.check(true, "typed linear lock transitions");

    // Dynamic linear HeldLock
    c.check(expect_no_lock(acquire_lock(LEVEL_APP, LEVEL_APP)), "self-lock refused");
    c.check(expect_no_lock(acquire_lock(LEVEL_HUB, LEVEL_APP)), "reverse-lock refused");
    c.check(expect_no_lock(acquire_lock(LEVEL_QUEUE, 4)), "out-of-hierarchy target refused");
    let g1 = acquire_lock(LEVEL_NONE, LEVEL_APP).unwrap();
    c.check(held_lock_parent(&g1) == LEVEL_NONE && held_lock_level(&g1) == LEVEL_APP, "g1 bounds");
    let g2 = acquire_nested(&g1, LEVEL_HUB).unwrap();
    c.check(held_lock_parent(&g2) == LEVEL_APP && held_lock_level(&g2) == LEVEL_HUB, "g2 bounds");
    c.check(expect_no_lock(acquire_nested(&g2, LEVEL_APP)), "nested reverse refused");
    let g3 = acquire_nested(&g2, LEVEL_QUEUE).unwrap();
    c.check(release_lock(g3) == LEVEL_HUB, "release g3");
    c.check(release_lock(g2) == LEVEL_APP, "release g2");
    c.check(release_lock(g1) == LEVEL_NONE, "release g1");

    // (B) Linear capability tokens
    let rtok = begin_request(99);
    c.check(reply_req_id(&rtok) == 99, "reply_req_id");
    let receipt = send_reply(rtok, 200);
    c.check(receipt == ReplyReceipt { req_id: 99, status: 200 }, "send_reply receipt");

    let tx1 = begin_tx(7);
    c.check(tx_token_id(&tx1) == 7, "tx_token_id 1");
    let out1 = commit_tx(tx1);
    c.check(out1 == TxOutcome { tx_id: 7, committed: true }, "commit_tx outcome");

    let tx2 = begin_tx(8);
    c.check(tx_token_id(&tx2) == 8, "tx_token_id 2");
    let out2 = abort_tx(tx2);
    c.check(out2 == TxOutcome { tx_id: 8, committed: false }, "abort_tx outcome");

    // (C) Write / Outbox / Hub / Reader ordering contracts
    let mut hub = HubLog::new();
    let mut refused_outbox = PendingOutbox::new();
    refused_outbox.push(1, 100);
    refused_outbox.push(2, 200);
    c.check(refused_outbox.len() == 2 && refused_outbox.events().len() == 2, "outbox len");
    hub = finish_write(hub, refused_outbox, false);
    c.check(hub.head() == 0 && hub.events().is_empty(), "refused write publishes nothing");

    let mut outbox1 = PendingOutbox::new();
    outbox1.push(1, 101);
    outbox1.push(2, 102);
    outbox1.push(1, 103);
    hub = finish_write(hub, outbox1, true);
    c.check(hub.head() == 3 && hub.events().len() == 3, "committed write appends 3");
    c.check(
        hub.events()[0].seq == 1 && hub.events()[1].seq == 2 && hub.events()[2].seq == 3,
        "sequential seqs 1..=3",
    );

    let mut sub_all = SubView::all();
    let mut sub_ch1 = SubView::for_channel(1);
    let mut sub_all_2 = SubView::all();

    let e1 = deliver_next(&mut sub_all, &hub).unwrap();
    let e2 = deliver_next(&mut sub_all, &hub).unwrap();
    let e3 = deliver_next(&mut sub_all, &hub).unwrap();
    c.check(deliver_next(&mut sub_all, &hub).is_none(), "sub_all drained");
    c.check(e1.seq == 1 && e2.seq == 2 && e3.seq == 3, "sub_all monotonic order");

    let c1 = deliver_next(&mut sub_ch1, &hub).unwrap();
    let c2 = deliver_next(&mut sub_ch1, &hub).unwrap();
    c.check(deliver_next(&mut sub_ch1, &hub).is_none(), "sub_ch1 drained");
    c.check(c1.seq == 1 && c1.payload_id == 101 && c2.seq == 3 && c2.payload_id == 103, "sub_ch1 subsequence");
    c.check(sub_ch1.cursor() == 3 && sub_ch1.delivered().len() == 2, "sub_ch1 cursor & delivered");

    // Another write while sub_all_2 lags behind
    let mut outbox2 = PendingOutbox::new();
    outbox2.push(1, 104);
    hub = finish_write(hub, outbox2, true);
    let mut seqs_2 = Vec::new();
    while let Some(ev) = deliver_next(&mut sub_all_2, &hub) {
        seqs_2.push(ev.seq);
    }
    c.check(seqs_2 == vec![1, 2, 3, 4], "sub_all_2 sees exact same monotonic total order");

    // Reader never sees a half-applied write
    let mut ws = WriteStep::new(10);
    c.check(!ws.is_staging(), "initially not staging");
    c.check(snapshot_read(&ws) == CommittedVersion { version: 0, value: 10 }, "initial snapshot");
    stage_begin(&mut ws);
    c.check(ws.is_staging(), "staging active");
    stage_set(&mut ws, 42);
    c.check(snapshot_read(&ws) == CommittedVersion { version: 0, value: 10 }, "reader misses staged 42");
    stage_set(&mut ws, 99);
    c.check(snapshot_read(&ws) == CommittedVersion { version: 0, value: 10 }, "reader misses staged 99");
    abort_step(&mut ws);
    c.check(!ws.is_staging(), "aborted staging inactive");
    c.check(snapshot_read(&ws) == CommittedVersion { version: 0, value: 10 }, "aborted write unchanged");

    stage_begin(&mut ws);
    stage_set(&mut ws, 777);
    let committed = commit_step(&mut ws);
    c.check(committed == CommittedVersion { version: 1, value: 777 }, "commit_step returns new version");
    c.check(snapshot_read(&ws) == CommittedVersion { version: 1, value: 777 }, "snapshot_read sees committed");

    // (D) Cursor & HTTP helper parsing
    let samples = [
        "0.0",
        "1734567890123.42",
        "007.01",
        "18446744073709551615.18446744073709551615",
        "18446744073709551615.0",
        "0.18446744073709551615",
        "  12.34\t\r\n",
        "",
        ".",
        "1.",
        ".2",
        "1.2.3",
        "1..2",
        "-1.2",
        "1.+2",
        "1 . 2",
        "18446744073709551616.0",
        "0.18446744073709551616",
        "000000000000000000001.1",
        "abc.1",
    ];
    for s in samples.iter() {
        let trimmed = trim_ascii(s.as_bytes());
        let got = parse_cursor(trimmed);
        let want = ref_parse_cursor(s);
        c.check(got == want, &format!("cursor differential for {:?}", s));
        if let Some(cur) = got {
            if !s.starts_with("00") && !s.contains(' ') {
                let fmt = format_cursor(cur);
                c.check(fmt == s.as_bytes(), &format!("format_cursor matches {:?}", s));
            }
            c.check(round_trip_cursor(cur) == Some(cur), &format!("round_trip_cursor {:?}", s));
        }
    }
    c.check(parse_cursor(b" 1.2").is_none(), "parse_cursor itself is strict (no leading ws)");
    c.check(parse_u64_strict(b"18446744073709551615") == Some(u64::MAX), "parse_u64_strict MAX");
    c.check(parse_u64_strict(b"18446744073709551616").is_none(), "parse_u64_strict MAX+1");

    let rt_vals = [0u64, 1, 9, 10, 99, 100, 1844674407370955161, u64::MAX - 1, u64::MAX];
    for &e in rt_vals.iter() {
        for &s in rt_vals.iter() {
            let cur = Cursor { epoch: e, seq: s };
            c.check(round_trip_cursor(cur) == Some(cur), "round_trip boundary grid");
        }
    }

    c.check(trim_ascii(b"  \t\r\n ") == b"", "trim_ascii all ws");
    c.check(trim_ascii(b" \t abc \n ") == b"abc", "trim_ascii both sides");

    let t1 = split_target_spans(b"/items/42?a=1&b=2#frag");
    c.check(t1 == TargetSpans { path_end: 9, query_start: 10, query_end: 17 }, "split_target_spans path+query+frag");
    let t2 = split_target_spans(b"/items#frag?notquery");
    c.check(t2 == TargetSpans { path_end: 6, query_start: 6, query_end: 6 }, "split_target_spans frag before ?");
    let t3 = split_target_spans(b"/?x=1");
    c.check(t3 == TargetSpans { path_end: 1, query_start: 2, query_end: 5 }, "split_target_spans root+query");
    let t4 = split_target_spans(b"#only");
    c.check(t4 == TargetSpans { path_end: 0, query_start: 0, query_end: 0 }, "split_target_spans only frag");

    println!("concurrency self_check: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
