// The two islands of DESIGN.md §8, used by all three client crates.
// Rust dialect (`.rs`): a bad literal name or a failed check panics, which
// for fixed example code is a programming error.

use super::{Builder, Checked, Name, MAX_INT};
use super::hole::TextPath;
use super::wire::{Bound, ChanSig, FieldShape, ProcKind, ProcSig, Shape};
use cascabel_core::{AttrName, Flag, Href, Tag, UrlAttr, VoidTag};

fn n(text: &str) -> Name {
    Name::new(text.as_bytes()).expect("example name")
}

/// `counter`: field `count`; messages `inc` (0), `dec` (1), `reset` (2).
/// Nodes t0..t6 in the order of §8, then the three text literals.
pub fn counter() -> Checked {
    let mut b = Builder::new(n("counter"));
    let count = b.field_int(n("count"));
    let inc = b.msg(n("inc"));
    let dec = b.msg(n("dec"));
    let reset = b.msg(n("reset"));

    let t0 = b.get_int(count);
    let t1 = b.int(1);
    let t2 = b.add(t0, t1);
    let t3 = b.sub(t0, t1);
    let t4 = b.int(0);
    let t5 = b.show(t0);
    let t6 = b.eq_int(t0, t4);
    let minus = b.str(b"-");
    let plus = b.str(b"+");
    let reset_label = b.str(b"reset");

    let s = b.set_int(count, t2);
    b.on(inc.tag(), vec![s], vec![]);
    let s = b.set_int(count, t3);
    b.on(dec.tag(), vec![s], vec![]);
    let s = b.set_int(count, t4);
    b.on(reset.tag(), vec![s], vec![]);

    let a_dec = b.on_click(dec);
    let t_minus = b.text(minus);
    let v_dec = b.el(Tag::Button, vec![a_dec], vec![t_minus]);
    let a_count = b.attr(AttrName::Class, b"count");
    let t_count = b.text(t5);
    let v_count = b.el(Tag::SpanElement, vec![a_count], vec![t_count]);
    let a_inc = b.on_click(inc);
    let t_plus = b.text(plus);
    let v_inc = b.el(Tag::Button, vec![a_inc], vec![t_plus]);
    let a_dis = b.flag(Flag::Disabled, t6);
    let a_reset = b.on_click(reset);
    let t_reset = b.text(reset_label);
    let v_reset = b.el(Tag::Button, vec![a_dis, a_reset], vec![t_reset]);
    let a_root = b.attr(AttrName::Class, b"counter");
    let root = b.el(Tag::Div, vec![a_root], vec![v_dec, v_count, v_inc, v_reset]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("counter does not check"),
    }
}

/// `stopwatch`: fields `running started_at banked now skew`; messages
/// `mounted` (0), `tick` (1), `start` (2), `stop` (3), `reset` (4).
pub fn stopwatch() -> Checked {
    let action = Href::from_static(b"/timer/stop").expect("static href");
    stopwatch_at(&action)
}

/// `stopwatch` whose `save` form posts to `action`. An app passes the link from
/// its own typed route (`examples/stopwatch` does), so the island's form and the
/// server's handler can't disagree on the path.
pub fn stopwatch_at(action: &Href) -> Checked {
    let mut b = Builder::new(n("stopwatch"));
    let running = b.field_bool(n("running"));
    let started_at = b.field_int(n("started_at"));
    let banked = b.field_int(n("banked"));
    let now_f = b.field_int(n("now"));
    let skew = b.field_int(n("skew"));
    let mounted = b.msg(n("mounted"));
    let tick = b.msg(n("tick"));
    let start = b.msg(n("start"));
    let stop = b.msg(n("stop"));
    let reset = b.msg(n("reset"));
    let save = n("save");
    let entries = n("entries");

    // here = now() - skew: the browser's time on the server's clock.
    let now_msg = b.now();
    let g_skew = b.get_int(skew);
    let here = b.sub(now_msg, g_skew);
    let g_now = b.get_int(now_f);
    let g_running = b.get_bool(running);
    let g_started = b.get_int(started_at);
    let g_banked = b.get_int(banked);
    let zero = b.int(0);
    let yes = b.bool(true);
    let no = b.bool(false);

    // mounted: skew = now() - get now
    let new_skew = b.sub(now_msg, g_now);
    let s = b.set_int(skew, new_skew);
    b.on(mounted.tag(), vec![s], vec![]);
    b.on_mount(mounted);
    // tick: now = here
    let s = b.set_int(now_f, here);
    b.on(tick.tag(), vec![s], vec![]);
    // start: running = true, started_at = here, now = here
    let s1 = b.set_bool(running, yes);
    let s2 = b.set_int(started_at, here);
    let s3 = b.set_int(now_f, here);
    b.on(start.tag(), vec![s1, s2, s3], vec![]);
    // stop: running = false, banked += max(0, here - started_at), now = here; refresh(save, entries)
    let run = b.sub(here, g_started);
    let run = b.max(zero, run);
    let new_banked = b.add(g_banked, run);
    let s1 = b.set_bool(running, no);
    let s2 = b.set_int(banked, new_banked);
    let s3 = b.set_int(now_f, here);
    let fx = b.refresh(&save, &entries, None, None);
    b.on(stop.tag(), vec![s1, s2, s3], vec![fx]);
    // reset: banked = 0, started_at = here, now = here
    let s1 = b.set_int(banked, zero);
    let s2 = b.set_int(started_at, here);
    let s3 = b.set_int(now_f, here);
    b.on(reset.tag(), vec![s1, s2, s3], vec![]);

    // Derived, for the view.
    let since = b.sub(g_now, g_started);
    let since = b.max(zero, since);
    let current = b.if_int(g_running, since, zero);
    let elapsed = b.add(g_banked, current);
    let thousand = b.int(1000);
    let secs = b.div(elapsed, thousand);
    let k3600 = b.int(3600);
    let k60 = b.int(60);
    let hours = b.div(secs, k3600);
    let hh = b.pad2(hours);
    let mins = b.div(secs, k60);
    let mins = b.rem(mins, k60);
    let mm = b.pad2(mins);
    let ss = b.rem(secs, k60);
    let ss = b.pad2(ss);
    let colon = b.str(b":");
    let clock = b.concat(hh, colon);
    let clock = b.concat(clock, mm);
    let clock = b.concat(clock, colon);
    let clock = b.concat(clock, ss);
    let not_running = b.not(g_running);
    let elapsed_text = b.show(elapsed);

    b.every(250, g_running, tick);

    let l_start = b.str(b"Start");
    let l_stop = b.str(b"Stop");
    let l_reset = b.str(b"Reset");

    let a1 = b.attr(AttrName::Class, b"elapsed");
    let a2 = b.attr(AttrName::Role, b"timer");
    let t = b.text(clock);
    let v_clock = b.el(Tag::SpanElement, vec![a1, a2], vec![t]);

    let a1 = b.flag(Flag::Hidden, g_running);
    let a2 = b.on_click(start);
    let t = b.text(l_start);
    let v_start = b.el(Tag::Button, vec![a1, a2], vec![t]);

    let a1 = b.flag(Flag::Hidden, not_running);
    let a2 = b.on_click(stop);
    let t = b.text(l_stop);
    let v_stop = b.el(Tag::Button, vec![a1, a2], vec![t]);

    let a1 = b.flag(Flag::Disabled, g_running);
    let a2 = b.on_click(reset);
    let t = b.text(l_reset);
    let v_reset = b.el(Tag::Button, vec![a1, a2], vec![t]);

    let i1 = b.attr(AttrName::Type, b"hidden");
    let i2 = b.attr(AttrName::Name, b"elapsed_ms");
    let i3 = b.attr_dyn(AttrName::Value, elapsed_text);
    let v_input = b.void(VoidTag::Input, vec![i1, i2, i3]);
    let f1 = b.id(&save);
    let f2 = b.attr(AttrName::Method, b"post");
    let f3 = b.url(UrlAttr::Action, action);
    let v_form = b.el(Tag::Form, vec![f1, f2, f3], vec![v_input]);

    let u1 = b.id(&entries);
    let u2 = b.attr(AttrName::Class, b"entries");
    let v_slot = b.slot(Tag::Ul, vec![u1, u2]);

    let a_root = b.attr(AttrName::Class, b"stopwatch");
    let root = b.el(Tag::Div, vec![a_root], vec![v_clock, v_start, v_stop, v_reset, v_form, v_slot]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("stopwatch does not check"),
    }
}

// ---------------------------------------------------------------------------
// Typed procedures and push (DESIGN-SERVER-CALLS.md §3.6, §9.2)
// ---------------------------------------------------------------------------

fn shape(fields: Vec<(&str, Bound)>) -> Shape {
    let mut out = Vec::new();
    for (name, bound) in fields {
        out.push(FieldShape { name: n(name), bound });
    }
    Shape::new(out).expect("example shape")
}

/// `{count: Int 0..=MAX_INT}`: the result of `save_lap` and the event of `laps`.
fn count_shape() -> Shape {
    shape(vec![("count", Bound::Int { min: 0, max: MAX_INT })])
}

/// `save_lap`: Write, args `{elapsed_ms: Int 0..=31536000000}`, result `{count: Int 0..=MAX_INT}`.
/// Hash `7144cc62abb20877`.
pub fn save_lap_sig() -> ProcSig {
    let args = shape(vec![("elapsed_ms", Bound::Int { min: 0, max: 31536000000 })]);
    ProcSig::new(n("save_lap"), ProcKind::Write, args, count_shape())
}

/// `laps`: event `{count: Int 0..=MAX_INT}`. Hash `975604f5868c7ef3`.
pub fn laps_sig() -> ChanSig {
    ChanSig::new(n("laps"), count_shape())
}

/// `stopwatch` (as `stopwatch_at(stop)`) plus laps (§9.2): field `laps` (the 6th);
/// messages `lap` (5), `lap_saved` (6, record), `lap_failed` (7, error),
/// `lap_event` (8, record), `lap_resync` (9). `lap` calls `save_lap` with the
/// elapsed time; a saved lap or a `laps` event sets the count, and an event or
/// a resync reloads the slot `lap_list` from `laps`. Every node of the old
/// island comes first, in the same order.
pub fn stopwatch_laps(stop: &Href, laps: &Href) -> Checked {
    let mut b = Builder::new(n("stopwatch"));
    let running = b.field_bool(n("running"));
    let started_at = b.field_int(n("started_at"));
    let banked = b.field_int(n("banked"));
    let now_f = b.field_int(n("now"));
    let skew = b.field_int(n("skew"));
    let laps_f = b.field_int(n("laps"));
    let mounted = b.msg(n("mounted"));
    let tick = b.msg(n("tick"));
    let start = b.msg(n("start"));
    let stop_m = b.msg(n("stop"));
    let reset = b.msg(n("reset"));
    let lap = b.msg(n("lap"));
    let save_lap = save_lap_sig();
    let laps_chan = laps_sig();
    let lap_saved = b.msg_rec(n("lap_saved"), save_lap.result());
    let lap_failed = b.msg_err(n("lap_failed"));
    let lap_event = b.msg_rec(n("lap_event"), laps_chan.event());
    let lap_resync = b.msg(n("lap_resync"));
    let save = n("save");
    let entries = n("entries");
    let lap_list = n("lap_list");

    let now_msg = b.now();
    let g_skew = b.get_int(skew);
    let here = b.sub(now_msg, g_skew);
    let g_now = b.get_int(now_f);
    let g_running = b.get_bool(running);
    let g_started = b.get_int(started_at);
    let g_banked = b.get_int(banked);
    let zero = b.int(0);
    let yes = b.bool(true);
    let no = b.bool(false);

    let new_skew = b.sub(now_msg, g_now);
    let s = b.set_int(skew, new_skew);
    b.on(mounted.tag(), vec![s], vec![]);
    b.on_mount(mounted);
    let s = b.set_int(now_f, here);
    b.on(tick.tag(), vec![s], vec![]);
    let s1 = b.set_bool(running, yes);
    let s2 = b.set_int(started_at, here);
    let s3 = b.set_int(now_f, here);
    b.on(start.tag(), vec![s1, s2, s3], vec![]);
    let run = b.sub(here, g_started);
    let run = b.max(zero, run);
    let new_banked = b.add(g_banked, run);
    let s1 = b.set_bool(running, no);
    let s2 = b.set_int(banked, new_banked);
    let s3 = b.set_int(now_f, here);
    let fx = b.refresh(&save, &entries, None, None);
    b.on(stop_m.tag(), vec![s1, s2, s3], vec![fx]);
    let s1 = b.set_int(banked, zero);
    let s2 = b.set_int(started_at, here);
    let s3 = b.set_int(now_f, here);
    b.on(reset.tag(), vec![s1, s2, s3], vec![]);

    let since = b.sub(g_now, g_started);
    let since = b.max(zero, since);
    let current = b.if_int(g_running, since, zero);
    let elapsed = b.add(g_banked, current);
    let thousand = b.int(1000);
    let secs = b.div(elapsed, thousand);
    let k3600 = b.int(3600);
    let k60 = b.int(60);
    let hours = b.div(secs, k3600);
    let hh = b.pad2(hours);
    let mins = b.div(secs, k60);
    let mins = b.rem(mins, k60);
    let mm = b.pad2(mins);
    let ss = b.rem(secs, k60);
    let ss = b.pad2(ss);
    let colon = b.str(b":");
    let clock = b.concat(hh, colon);
    let clock = b.concat(clock, mm);
    let clock = b.concat(clock, colon);
    let clock = b.concat(clock, ss);
    let not_running = b.not(g_running);
    let elapsed_text = b.show(elapsed);

    b.every(250, g_running, tick);

    let l_start = b.str(b"Start");
    let l_stop = b.str(b"Stop");
    let l_reset = b.str(b"Reset");

    // Laps.
    let arg = b.with_int(b"elapsed_ms", elapsed);
    let call = b.call(&save_lap, yes, vec![arg], lap_saved, lap_failed);
    b.on(lap.tag(), vec![], vec![call]);
    let saved_count = b.rec_int(lap_saved, b"count");
    let s = b.set_int(laps_f, saved_count);
    b.on(lap_saved.tag(), vec![s], vec![]);
    let event_count = b.rec_int(lap_event, b"count");
    let s = b.set_int(laps_f, event_count);
    let fx = b.reload(&lap_list, laps, None, None);
    b.on(lap_event.tag(), vec![s], vec![fx]);
    let fx = b.reload(&lap_list, laps, None, None);
    b.on(lap_resync.tag(), vec![], vec![fx]);
    b.listen(&laps_chan, yes, lap_event, Some(lap_resync));
    let g_laps = b.get_int(laps_f);
    let laps_text = b.show(g_laps);
    let l_lap = b.str(b"Lap");

    let a1 = b.attr(AttrName::Class, b"elapsed");
    let a2 = b.attr(AttrName::Role, b"timer");
    let t = b.text(clock);
    let v_clock = b.el(Tag::SpanElement, vec![a1, a2], vec![t]);

    let a1 = b.flag(Flag::Hidden, g_running);
    let a2 = b.on_click(start);
    let t = b.text(l_start);
    let v_start = b.el(Tag::Button, vec![a1, a2], vec![t]);

    let a1 = b.flag(Flag::Hidden, not_running);
    let a2 = b.on_click(stop_m);
    let t = b.text(l_stop);
    let v_stop = b.el(Tag::Button, vec![a1, a2], vec![t]);

    let a1 = b.flag(Flag::Disabled, g_running);
    let a2 = b.on_click(reset);
    let t = b.text(l_reset);
    let v_reset = b.el(Tag::Button, vec![a1, a2], vec![t]);

    let i1 = b.attr(AttrName::Type, b"hidden");
    let i2 = b.attr(AttrName::Name, b"elapsed_ms");
    let i3 = b.attr_dyn(AttrName::Value, elapsed_text);
    let v_input = b.void(VoidTag::Input, vec![i1, i2, i3]);
    let f1 = b.id(&save);
    let f2 = b.attr(AttrName::Method, b"post");
    let f3 = b.url(UrlAttr::Action, stop);
    let v_form = b.el(Tag::Form, vec![f1, f2, f3], vec![v_input]);

    let u1 = b.id(&entries);
    let u2 = b.attr(AttrName::Class, b"entries");
    let v_slot = b.slot(Tag::Ul, vec![u1, u2]);

    let a1 = b.on_click(lap);
    let t = b.text(l_lap);
    let v_lap = b.el(Tag::Button, vec![a1], vec![t]);
    let a1 = b.attr(AttrName::Class, b"laps");
    let t = b.text(laps_text);
    let v_laps = b.el(Tag::SpanElement, vec![a1], vec![t]);
    let o1 = b.id(&lap_list);
    let v_lap_list = b.slot(Tag::Ol, vec![o1]);

    let a_root = b.attr(AttrName::Class, b"stopwatch");
    let root = b.el(Tag::Div, vec![a_root],
        vec![v_clock, v_start, v_stop, v_reset, v_form, v_slot, v_lap, v_laps, v_lap_list]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("stopwatch_laps does not check"),
    }
}

/// `echo`: Write, args `{name: Str 20, age: Int 0..=150}`, result `{id: Int 1..=MAX_INT}`.
/// The procedure of `echo_form`.
pub fn echo_sig() -> ProcSig {
    let args = shape(vec![("name", Bound::Str { max_bytes: 20 }), ("age", Bound::Int { min: 0, max: 150 })]);
    let result = shape(vec![("id", Bound::Int { min: 1, max: MAX_INT })]);
    ProcSig::new(n("echo"), ProcKind::Write, args, result)
}

/// A two-field form for traces: fields `name`, `age` (text), `tried`, `busy`, `saved`,
/// `e_name`, `e_age`, `base`, `code`; messages `in_name` (0), `in_age` (1), `submit` (2),
/// `ok` (3, record), `failed` (4, error). `submit` calls `echo` only when the name is
/// 1 to 20 bytes and the age is an integer text in 0..=150, and not while busy.
pub fn echo_form() -> Checked {
    let mut b = Builder::new(n("echo_form"));
    let name = b.field_str(n("name"));
    let age = b.field_str(n("age"));
    let tried = b.field_bool(n("tried"));
    let busy = b.field_bool(n("busy"));
    let saved = b.field_int(n("saved"));
    let e_name = b.field_str(n("e_name"));
    let e_age = b.field_str(n("e_age"));
    let base = b.field_str(n("base"));
    let code = b.field_int(n("code"));
    let in_name = b.msg_str(n("in_name"));
    let in_age = b.msg_str(n("in_age"));
    let submit = b.msg(n("submit"));
    let sig = echo_sig();
    let ok = b.msg_rec(n("ok"), sig.result());
    let failed = b.msg_err(n("failed"));

    let g_name = b.get_str(name);
    let g_age = b.get_str(age);
    let g_tried = b.get_bool(tried);
    let g_busy = b.get_bool(busy);
    let g_saved = b.get_int(saved);
    let g_e_name = b.get_str(e_name);
    let g_e_age = b.get_str(e_age);
    let g_base = b.get_str(base);
    let yes = b.bool(true);
    let no = b.bool(false);
    let empty = b.str(b"");

    // Client checks.
    let one = b.int(1);
    let twenty = b.int(20);
    let zero = b.int(0);
    let k150 = b.int(150);
    let name_len = b.utf8_len(g_name);
    let name_short = b.lt(name_len, one);
    let name_long = b.gt(name_len, twenty);
    let name_bad = b.or(name_short, name_long);
    let age_num = b.is_int(g_age);
    let age_val = b.to_int(g_age);
    let age_low = b.lt(age_val, zero);
    let age_high = b.gt(age_val, k150);
    let age_range = b.or(age_low, age_high);
    let age_not_num = b.not(age_num);
    let age_bad = b.or(age_not_num, age_range);
    let any_bad = b.or(name_bad, age_bad);
    let valid = b.not(any_bad);
    let not_busy = b.not(g_busy);
    let fire = b.and(valid, not_busy);
    let busy_next = b.or(g_busy, valid);

    let arg = b.arg_str(in_name);
    let s = b.set_str(name, arg);
    b.on(in_name.tag(), vec![s], vec![]);
    let arg = b.arg_str(in_age);
    let s = b.set_str(age, arg);
    b.on(in_age.tag(), vec![s], vec![]);

    let a1 = b.with_int(b"age", age_val);
    let a2 = b.with_str(b"name", g_name);
    let call = b.call(&sig, fire, vec![a1, a2], ok, failed);
    let s1 = b.set_bool(tried, yes);
    let s2 = b.set_bool(busy, busy_next);
    let s3 = b.set_str(e_name, empty);
    let s4 = b.set_str(e_age, empty);
    let s5 = b.set_str(base, empty);
    b.on(submit.tag(), vec![s1, s2, s3, s4, s5], vec![call]);

    let id = b.rec_int(ok, b"id");
    let s1 = b.set_bool(busy, no);
    let s2 = b.set_int(saved, id);
    let s3 = b.set_bool(tried, no);
    b.on(ok.tag(), vec![s1, s2, s3], vec![]);

    let issue_name = b.err_issue(failed, b"name");
    let issue_age = b.err_issue(failed, b"age");
    let issue_base = b.err_issue(failed, b"");
    let err = b.err_code(failed);
    let s1 = b.set_bool(busy, no);
    let s2 = b.set_str(e_name, issue_name);
    let s3 = b.set_str(e_age, issue_age);
    let s4 = b.set_str(base, issue_base);
    let s5 = b.set_int(code, err);
    b.on(failed.tag(), vec![s1, s2, s3, s4, s5], vec![]);

    // View: the server's message wins; the client's shows once tried.
    let m_name = b.str(b"1 to 20 bytes");
    let m_age = b.str(b"a whole number from 0 to 150");
    let show_name = b.and(g_tried, name_bad);
    let show_age = b.and(g_tried, age_bad);
    let c_name = b.if_str(show_name, m_name, empty);
    let c_age = b.if_str(show_age, m_age, empty);
    let srv_name_empty = b.is_empty(g_e_name);
    let srv_age_empty = b.is_empty(g_e_age);
    let t_name = b.if_str(srv_name_empty, c_name, g_e_name);
    let t_age = b.if_str(srv_age_empty, c_age, g_e_age);
    let saved_zero = b.eq_int(g_saved, zero);
    let saved_text = b.show(g_saved);

    let i1 = b.attr(AttrName::Type, b"text");
    let i2 = b.attr(AttrName::Name, b"name");
    let i3 = b.attr_dyn(AttrName::Value, g_name);
    let i4 = b.on_input(in_name);
    let v_name = b.void(VoidTag::Input, vec![i1, i2, i3, i4]);
    let e1 = b.attr(AttrName::Class, b"error");
    let t = b.text(t_name);
    let v_e_name = b.el(Tag::SpanElement, vec![e1], vec![t]);
    let i1 = b.attr(AttrName::Type, b"text");
    let i2 = b.attr(AttrName::Name, b"age");
    let i3 = b.attr_dyn(AttrName::Value, g_age);
    let i4 = b.on_input(in_age);
    let v_age = b.void(VoidTag::Input, vec![i1, i2, i3, i4]);
    let e1 = b.attr(AttrName::Class, b"error");
    let t = b.text(t_age);
    let v_e_age = b.el(Tag::SpanElement, vec![e1], vec![t]);
    let e1 = b.attr(AttrName::Class, b"error base");
    let t = b.text(g_base);
    let v_base = b.el(Tag::SpanElement, vec![e1], vec![t]);
    let l_send = b.str(b"Send");
    let a1 = b.attr(AttrName::Type, b"submit");
    let a2 = b.flag(Flag::Disabled, g_busy);
    let t = b.text(l_send);
    let v_button = b.el(Tag::Button, vec![a1, a2], vec![t]);
    let a1 = b.attr(AttrName::Class, b"saved");
    let a2 = b.flag(Flag::Hidden, saved_zero);
    let t = b.text(saved_text);
    let v_saved = b.el(Tag::SpanElement, vec![a1, a2], vec![t]);
    let f1 = b.on_submit(submit);
    let root = b.el(Tag::Form, vec![f1], vec![v_name, v_e_name, v_age, v_e_age, v_base, v_button, v_saved]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("echo_form does not check"),
    }
}

/// Form controls and a model-dependent reload (client/DESIGN.md §12). Fields: `topic` (the chosen
/// option), `topics` and `names` (the options' values and labels), `note` (a textarea), `tried`,
/// `status`. Messages: `pick` (0, Str: the select's value), `typed` (1, Str: the textarea's
/// text), `show` (2: re-fetch the live region), `loaded` (3), `missing` (4), `clear` (5: empty
/// the note from the model, so the textarea's typed-in value must follow). `pick` and `show`
/// GET `live` with the topic as its one segment into the slot `live`; a topic that is not a path
/// segment fetches nothing and dispatches `missing`.
pub fn topic_notes_at(live: &TextPath) -> Checked {
    topic_island("topic_notes", Some(live))
}

/// `topic_notes` without the reload (its `pick` and `show` change only the model): the form
/// controls alone, for a backend that refuses `ReloadAt` (the WebAssembly one, §12.2).
pub fn topic_form() -> Checked {
    topic_island("topic_form", None)
}

fn topic_island(island: &str, live: Option<&TextPath>) -> Checked {
    let mut b = Builder::new(n(island));
    let topic = b.field_str(n("topic"));
    let topics = b.field_strs(n("topics"));
    let names = b.field_strs(n("names"));
    let note = b.field_str(n("note"));
    let tried = b.field_bool(n("tried"));
    let status = b.field_str(n("status"));
    let pick = b.msg_str(n("pick"));
    let typed = b.msg_str(n("typed"));
    let show = b.msg(n("show"));
    let loaded = b.msg(n("loaded"));
    let missing = b.msg(n("missing"));
    let clear = b.msg(n("clear"));

    let g_topic = b.get_str(topic);
    let g_topics = b.get_strs(topics);
    let g_names = b.get_strs(names);
    let g_note = b.get_str(note);
    let g_tried = b.get_bool(tried);
    let g_status = b.get_str(status);
    let yes = b.bool(true);
    let live_id = n("live");

    let arg = b.arg_str(pick);
    let s = b.set_str(topic, arg);
    let mut effects = Vec::new();
    match live {
        Some(path) => effects.push(b.reload_text(&live_id, path, arg, Some(loaded.tag()), Some(missing.tag()))),
        None => {}
    }
    b.on(pick.tag(), vec![s], effects);
    let arg = b.arg_str(typed);
    let s1 = b.set_str(note, arg);
    let s2 = b.set_bool(tried, yes);
    b.on(typed.tag(), vec![s1, s2], vec![]);
    let mut effects = Vec::new();
    match live {
        Some(path) => effects.push(b.reload_text(&live_id, path, g_topic, Some(loaded.tag()), Some(missing.tag()))),
        None => {}
    }
    let s = b.set_bool(tried, yes);
    b.on(show.tag(), vec![s], effects);
    let ok_text = b.str(b"loaded");
    let s = b.set_str(status, ok_text);
    b.on(loaded.tag(), vec![s], vec![]);
    let bad_text = b.str(b"no such topic");
    let s = b.set_str(status, bad_text);
    b.on(missing.tag(), vec![s], vec![]);
    let empty = b.str(b"");
    let no = b.bool(false);
    let s1 = b.set_str(note, empty);
    let s2 = b.set_bool(tried, no);
    b.on(clear.tag(), vec![s1, s2], vec![]);

    // View.
    let note_empty = b.is_empty(g_note);
    let show_err = b.and(g_tried, note_empty);
    let a1 = b.label_for(&n("topic"));
    let t = b.str(b"Topic");
    let t = b.text(t);
    let l_topic = b.el(Tag::Label, vec![a1], vec![t]);
    let a1 = b.id(&n("topic"));
    let a2 = b.attr(AttrName::Name, b"topic");
    let a3 = b.on_input(pick);
    let v_select = b.select(vec![a1, a2, a3], g_topics, g_names, g_topic);
    let a1 = b.label_for(&n("note"));
    let t = b.str(b"Note");
    let t = b.text(t);
    let l_note = b.el(Tag::Label, vec![a1], vec![t]);
    let a1 = b.id(&n("note"));
    let a2 = b.attr(AttrName::Name, b"note");
    let a3 = b.attr(AttrName::Rows, b"3");
    let a4 = b.flag(Flag::Required, yes);
    let a5 = b.on_input(typed);
    let v_note = b.textarea(vec![a1, a2, a3, a4, a5], g_note);
    let a1 = b.attr(AttrName::Type, b"button");
    let a2 = b.on_click(clear);
    let t = b.str(b"Clear");
    let t = b.text(t);
    let v_clear = b.el(Tag::Button, vec![a1, a2], vec![t]);
    let a1 = b.attr(AttrName::Class, b"error");
    let a2 = b.attr(AttrName::Role, b"alert");
    let t = b.str(b"Write a note");
    let t = b.text(t);
    let v_err = b.el(Tag::SpanElement, vec![a1, a2], vec![t]);
    let v_when = b.when(show_err, vec![v_err]);
    let a1 = b.attr(AttrName::Type, b"button");
    let a2 = b.on_click(show);
    let t = b.str(b"Show");
    let t = b.text(t);
    let v_show = b.el(Tag::Button, vec![a1, a2], vec![t]);
    let a1 = b.attr(AttrName::Class, b"status");
    let t = b.text(g_status);
    let v_status = b.el(Tag::SpanElement, vec![a1], vec![t]);
    let a1 = b.id(&live_id);
    let a2 = b.attr(AttrName::Class, b"live");
    let v_live = b.slot(Tag::Div, vec![a1, a2]);
    let a1 = b.attr(AttrName::Class, b"notes");
    let root = b.el(Tag::Div, vec![a1], vec![l_topic, v_select, l_note, v_note, v_clear, v_when, v_show, v_status, v_live]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("topic island does not check"),
    }
}

/// `topic_notes_at` with the live region at `/topics/{topic}/live`.
pub fn topic_notes() -> Checked {
    match TextPath::from_pattern(b"/topics/{topic}/live") {
        Some(p) => topic_notes_at(&p),
        None => panic!("topic_notes: bad pattern"),
    }
}
