// Self-check for client_expr (Rust dialect test binary).
//
//   self_check --self-check          run every check, print `ok ...` lines, exit 1 on a failure
//   self_check --prim-cases N        print N deterministic operator cases for proxy/prim_diff.js
//
// Covers DESIGN.md §8's golden HTML and the 01:02:02 trace, the §6.2 operator
// table, lists and Each, JSON, and each CheckError.

use cascabel_core::{AttrName, Flag, Href, Html, Tag, VoidTag};
use client_expr::*;
use client_expr::wire::*;
use client_expr::hole::{fill, IntPath, TextPath};

struct T {
    passed: u32,
    failed: u32,
}

impl T {
    fn check(&mut self, what: &str, ok: bool) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
    fn eq(&mut self, what: &str, got: &[u8], want: &str) {
        let ok = got == want.as_bytes();
        if !ok {
            println!("FAIL {}\n  got:  {}\n  want: {}", what, String::from_utf8_lossy(got), want);
            self.failed += 1;
        } else {
            self.passed += 1;
        }
    }
}

fn ok_or_die(r: Result<Checked, CheckError>) -> Checked {
    match r {
        Ok(c) => c,
        Err(e) => panic!("island does not check: {}", err_name(e)),
    }
}

fn n(s: &str) -> Name {
    Name::new(s.as_bytes()).unwrap()
}

fn msg(tag: u32, now: i64) -> Message {
    Message { tag, arg: Arg::None, now }
}

fn render0(c: &Checked, m: &Model) -> Vec<u8> {
    render(c, m, vec![]).into_bytes()
}

fn err_name(e: CheckError) -> &'static str {
    match e {
        CheckError::TooLarge => "TooLarge",
        CheckError::BadHandle => "BadHandle",
        CheckError::IntOutOfRange => "IntOutOfRange",
        CheckError::DuplicateName => "DuplicateName",
        CheckError::DuplicateArm => "DuplicateArm",
        CheckError::DuplicateId => "DuplicateId",
        CheckError::IllTyped => "IllTyped",
        CheckError::NeedNotMet => "NeedNotMet",
        CheckError::BadView => "BadView",
        CheckError::BadEvent => "BadEvent",
        CheckError::BadInterval => "BadInterval",
        CheckError::BadEffect => "BadEffect",
        CheckError::BadCall => "BadCall",
        CheckError::BadListen => "BadListen",
    }
}

fn result_name(r: &Result<Checked, CheckError>) -> &'static str {
    match r {
        Ok(_) => "Ok",
        Err(e) => err_name(*e),
    }
}

fn ty_name(t: Ty) -> &'static str {
    match t {
        Ty::Int => "Int",
        Ty::Bool => "Bool",
        Ty::Str => "Str",
        Ty::Ints => "Ints",
        Ty::Strs => "Strs",
    }
}

// ---------------------------------------------------------------------------

fn counter_checks(t: &mut T) {
    let c = examples::counter();
    let types: Vec<&str> = c.types().iter().map(|x| ty_name(*x)).collect();
    t.check("counter node types t0..t9", types == ["Int", "Int", "Int", "Int", "Int", "Str", "Bool", "Str", "Str", "Str"]);
    t.check("counter needs all 0", c.needs().iter().all(|x| *x == 0));
    t.check("counter node order t0..t6", matches!(
        (c.nodes()[0], c.nodes()[1], c.nodes()[2], c.nodes()[3], c.nodes()[4], c.nodes()[5], c.nodes()[6]),
        (Node::Field(0), Node::Int(1), Node::Bin(BinOp::Add, 0, 1), Node::Bin(BinOp::Sub, 0, 1), Node::Int(0),
         Node::Un(UnOp::Show, 0), Node::Bin(BinOp::Eq, 0, 4))));
    t.check("counter arms: one per message", c.arms().len() == 3 && c.msgs().len() == 3);
    t.check("counter mount -1, no subs", c.mount() == -1 && c.subs().is_empty());

    let m0 = c.model(vec![Value::Int(0)]).unwrap();
    t.eq("counter golden render (count = 0)", &render0(&c, &m0),
        r#"<div class="counter"><button>-</button><span class="count">0</span><button>+</button><button disabled>reset</button></div>"#);
    t.eq("counter model_json", &model_json(&c, &m0), r#"{"count":0}"#);

    let s = step(&c, &m0, &msg(0, 1000));
    t.eq("inc", &model_json(&c, &s.model), r#"{"count":1}"#);
    t.check("inc: no effects", s.effects.is_empty());
    t.eq("render at 1", &render0(&c, &s.model),
        r#"<div class="counter"><button>-</button><span class="count">1</span><button>+</button><button>reset</button></div>"#);
    let s = step(&c, &s.model, &msg(1, 1001));
    let s = step(&c, &s.model, &msg(1, 1002));
    t.eq("dec twice", &model_json(&c, &s.model), r#"{"count":-1}"#);
    let s2 = step(&c, &s.model, &msg(2, 1003));
    t.eq("reset", &model_json(&c, &s2.model), r#"{"count":0}"#);
    let s3 = step(&c, &s.model, &msg(99, 1004));
    t.eq("unknown tag leaves the model", &model_json(&c, &s3.model), r#"{"count":-1}"#);
    t.check("unknown tag: no effects", s3.effects.is_empty());

    let top = c.model(vec![Value::Int(MAX_INT)]).unwrap();
    let s = step(&c, &top, &msg(0, 0));
    t.eq("saturating inc at MAX_INT", &model_json(&c, &s.model), r#"{"count":9007199254740991}"#);
    let bottom = c.model(vec![Value::Int(-MAX_INT)]).unwrap();
    let s = step(&c, &bottom, &msg(1, 0));
    t.eq("saturating dec at -MAX_INT", &model_json(&c, &s.model), r#"{"count":-9007199254740991}"#);
    let huge = c.model(vec![Value::Int(i64::MAX)]).unwrap();
    t.eq("model clamps i64::MAX", &model_json(&c, &huge), r#"{"count":9007199254740991}"#);
    t.check("model rejects wrong type", c.model(vec![Value::Bool(true)]).is_none());
    t.check("model rejects wrong arity", c.model(vec![]).is_none());
}

fn stopwatch_checks(t: &mut T) {
    let c = examples::stopwatch();
    let m0 = c.model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0)]).unwrap();
    let golden0 = r#"<div class="stopwatch"><span class="elapsed" role="timer">00:00:00</span><button>Start</button><button hidden>Stop</button><button>Reset</button><form id="save" method="post" action="/timer/stop"><input type="hidden" name="elapsed_ms" value="0"></form><ul id="entries" class="entries"></ul></div>"#;
    t.eq("stopwatch initial render", &render0(&c, &m0), golden0);
    t.eq("stopwatch initial json", &model_json(&c, &m0), r#"{"running":false,"started_at":0,"banked":0,"now":0,"skew":0}"#);
    t.check("stopwatch subs inactive", active_subs(&c, &m0) == vec![false]);
    t.check("stopwatch mount = 0", c.mount() == 0);
    t.check("stopwatch sub 250ms -> tick", c.subs().len() == 1 && c.subs()[0].interval_ms == 250 && c.subs()[0].msg == 1);
    t.check("stopwatch ids", c.ids().len() == 2 && c.ids()[0].as_bytes() == b"save" && c.ids()[1].as_bytes() == b"entries");

    // start at now = 1000, tick at now = 3723500: 01:02:02.
    let s = step(&c, &m0, &msg(2, 1000));
    t.eq("start", &model_json(&c, &s.model), r#"{"running":true,"started_at":1000,"banked":0,"now":1000,"skew":0}"#);
    t.check("subs active after start", active_subs(&c, &s.model) == vec![true]);
    let s = step(&c, &s.model, &msg(1, 3723500));
    t.eq("tick", &model_json(&c, &s.model), r#"{"running":true,"started_at":1000,"banked":0,"now":3723500,"skew":0}"#);
    t.eq("render after tick: 01:02:02", &render0(&c, &s.model),
        r#"<div class="stopwatch"><span class="elapsed" role="timer">01:02:02</span><button hidden>Start</button><button>Stop</button><button disabled>Reset</button><form id="save" method="post" action="/timer/stop"><input type="hidden" name="elapsed_ms" value="3722500"></form><ul id="entries" class="entries"></ul></div>"#);
    let s = step(&c, &s.model, &msg(3, 3724000));
    t.eq("stop", &model_json(&c, &s.model), r#"{"running":false,"started_at":1000,"banked":3723000,"now":3724000,"skew":0}"#);
    t.check("stop: one effect", s.effects.len() == 1);
    t.eq("stop effect_json", &effect_json(&c, s.effects[0]), r#"["refresh","save","entries",-1,-1]"#);
    t.check("subs inactive after stop", active_subs(&c, &s.model) == vec![false]);
    let s = step(&c, &s.model, &msg(4, 5000));
    t.eq("reset", &model_json(&c, &s.model), r#"{"running":false,"started_at":5000,"banked":0,"now":5000,"skew":0}"#);

    // mounted measures skew; ticks then read the server's clock.
    let server = c.model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(100000), Value::Int(0)]).unwrap();
    let s = step(&c, &server, &msg(0, 160000));
    t.eq("mounted sets skew", &model_json(&c, &s.model), r#"{"running":false,"started_at":0,"banked":0,"now":100000,"skew":60000}"#);
    let s = step(&c, &s.model, &msg(2, 170000));
    t.eq("start under skew", &model_json(&c, &s.model), r#"{"running":true,"started_at":110000,"banked":0,"now":110000,"skew":60000}"#);
    // Negative now and a clock that went backwards: max(0, ...) holds.
    let s = step(&c, &s.model, &msg(1, -5));
    t.eq("tick with negative now", &model_json(&c, &s.model), r#"{"running":true,"started_at":110000,"banked":0,"now":-60005,"skew":60000}"#);
    let html = render0(&c, &s.model);
    t.check("clock never negative", std::str::from_utf8(&html).unwrap().contains(">00:00:00<"));
    let s = step(&c, &s.model, &msg(1, i64::MIN));
    t.eq("tick with i64::MIN now clamps", &model_json(&c, &s.model), r#"{"running":true,"started_at":110000,"banked":0,"now":-9007199254740991,"skew":60000}"#);

    // Slots get server markup; dynamic text in it was escaped by its own constructors.
    let slot = Html::element(Tag::Li, cascabel_core::Attrs::new(), Html::text(b"a<b"));
    let html = render(&c, &m0, vec![slot]).into_bytes();
    t.check("slot children rendered", std::str::from_utf8(&html).unwrap().contains(r#"<ul id="entries" class="entries"><li>a&lt;b</li></ul>"#));
}

// An island exercising every operator of §6.2 on two Int fields.
const OPS: [&str; 14] = ["add", "sub", "mul", "div", "rem", "min", "max", "neg", "lt", "le", "eq", "ne", "show", "pad2"];

fn ops_island() -> Checked {
    let mut b = Builder::new(n("ops"));
    let fa = b.field_int(n("a"));
    let fb = b.field_int(n("b"));
    let mut ints = Vec::new();
    for name in ["r_add", "r_sub", "r_mul", "r_div", "r_rem", "r_min", "r_max", "r_neg"] {
        ints.push(b.field_int(n(name)));
    }
    let mut bools = Vec::new();
    for name in ["r_lt", "r_le", "r_eq", "r_ne"] {
        bools.push(b.field_bool(n(name)));
    }
    let r_show = b.field_str(n("r_show"));
    let r_pad2 = b.field_str(n("r_pad2"));
    let go = b.msg(n("go"));
    let a = b.get_int(fa);
    let bb = b.get_int(fb);
    let vi = [b.add(a, bb), b.sub(a, bb), b.mul(a, bb), b.div(a, bb), b.rem(a, bb), b.min(a, bb), b.max(a, bb), b.neg(a)];
    let vb = [b.lt(a, bb), b.le(a, bb), b.eq_int(a, bb), b.ne_int(a, bb)];
    let vs = b.show(a);
    let vp = b.pad2(a);
    let mut sets = Vec::new();
    for k in 0..8 {
        sets.push(b.set_int(ints[k], vi[k]));
    }
    for k in 0..4 {
        sets.push(b.set_bool(bools[k], vb[k]));
    }
    sets.push(b.set_str(r_show, vs));
    sets.push(b.set_str(r_pad2, vp));
    b.on(go.tag(), sets, vec![]);
    let root = b.el(Tag::Div, vec![], vec![]);
    ok_or_die(b.finish(root))
}

/// `a b` then the 14 results, space-separated, as the JSON of each value.
fn ops_line(c: &Checked, a: i64, b: i64) -> String {
    let mut vals = vec![Value::Int(a), Value::Int(b)];
    for _ in 0..8 {
        vals.push(Value::Int(0));
    }
    for _ in 0..4 {
        vals.push(Value::Bool(false));
    }
    vals.push(Value::Str(vec![]));
    vals.push(Value::Str(vec![]));
    let m = c.model(vals).unwrap();
    let s = step(c, &m, &msg(0, 0));
    let json = String::from_utf8(model_json(c, &s.model)).unwrap();
    // {"a":1,"b":2,"r_add":3,...}: keep the values only.
    let inner = &json[1..json.len() - 1];
    let parts: Vec<&str> = inner.split(',').map(|kv| kv.splitn(2, ':').nth(1).unwrap()).collect();
    parts.join(" ")
}

fn ops_checks(t: &mut T) {
    let c = ops_island();
    let m = MAX_INT;
    let line = |a: i64, b: i64| ops_line(&c, a, b);
    // a b add sub mul div rem min max neg lt le eq ne show pad2
    let cases: Vec<(i64, i64, &str)> = vec![
        (7, 2, r#"7 2 9 5 14 3 1 2 7 -7 false false false true "7" "07""#),
        (-7, 2, r#"-7 2 -5 -9 -14 -3 -1 -7 2 7 true true false true "-7" "-07""#),
        (7, -2, r#"7 -2 5 9 -14 -3 1 -2 7 -7 false false false true "7" "07""#),
        (7, 0, r#"7 0 7 7 0 0 0 0 7 -7 false false false true "7" "07""#),
        (-1, 1, r#"-1 1 0 -2 -1 -1 0 -1 1 1 true true false true "-1" "-01""#),
        (m, 1, r#"9007199254740991 1 9007199254740991 9007199254740990 9007199254740991 9007199254740991 0 1 9007199254740991 -9007199254740991 false false false true "9007199254740991" "9007199254740991""#),
        (-m, 2, r#"-9007199254740991 2 -9007199254740989 -9007199254740991 -9007199254740991 -4503599627370495 -1 -9007199254740991 2 9007199254740991 true true false true "-9007199254740991" "-9007199254740991""#),
        (94906267, 94906267, r#"94906267 94906267 189812534 0 9007199254740991 1 0 94906267 94906267 -94906267 false true true false "94906267" "94906267""#),
        (94906266, 94906266, r#"94906266 94906266 189812532 0 9007199254740991 1 0 94906266 94906266 -94906266 false true true false "94906266" "94906266""#),
        (94906265, -94906265, r#"94906265 -94906265 0 189812530 -9007199136250225 -1 0 -94906265 94906265 -94906265 false false false true "94906265" "94906265""#),
        (-94906267, 94906267, r#"-94906267 94906267 0 -189812534 -9007199254740991 -1 0 -94906267 94906267 94906267 true true false true "-94906267" "-94906267""#),
        (0, -5, r#"0 -5 -5 5 0 0 0 -5 0 0 false false false true "0" "00""#),
        (123, 10, r#"123 10 133 113 1230 12 3 10 123 -123 false false false true "123" "123""#),
    ];
    for (a, b, want) in cases {
        let got = line(a, b);
        t.eq(&format!("ops({}, {})", a, b), got.as_bytes(), want);
    }
    t.eq("ops header order", OPS.join(" ").as_bytes(), "add sub mul div rem min max neg lt le eq ne show pad2");
}

// Lists and Each.
fn lists_island() -> Checked {
    let mut b = Builder::new(n("lists"));
    let laps = b.field_ints(n("laps"));
    let names = b.field_strs(n("names"));
    let picked = b.field_int(n("picked"));
    let picked_name = b.field_str(n("picked_name"));
    let lap = b.msg_int(n("lap"));
    let drop_at = b.msg_int(n("drop_at"));
    let pick = b.msg_int(n("pick"));
    let add_name = b.msg_str(n("add_name"));
    let gl = b.get_ints(laps);
    let gn = b.get_strs(names);
    let ai = b.arg_int(lap);
    let pushed = b.push_int(gl, ai);
    let s = b.set_ints(laps, pushed);
    b.on(lap.tag(), vec![s], vec![]);
    let removed = b.remove_int(gl, ai);
    let s = b.set_ints(laps, removed);
    b.on(drop_at.tag(), vec![s], vec![]);
    let nth = b.nth_int(gl, ai);
    let nth_s = b.nth_str(gn, ai);
    let s1 = b.set_int(picked, nth);
    let s2 = b.set_str(picked_name, nth_s);
    b.on(pick.tag(), vec![s1, s2], vec![]);
    let astr = b.arg_str(add_name);
    let pushed_s = b.push_str(gn, astr);
    let s = b.set_strs(names, pushed_s);
    b.on(add_name.tag(), vec![s], vec![]);

    let count = b.len_ints(gl);
    let count = b.show(count);
    let n_text = b.text(count);
    let p = b.el(Tag::P, vec![], vec![n_text]);

    let item = b.item_int();
    let idx = b.index();
    let item_s = b.pad2(item);
    let idx_s = b.show(idx);
    let sep = b.str(b": ");
    let line = b.concat(idx_s, sep);
    let line = b.concat(line, item_s);
    let li_text = b.text(line);
    let li = b.el(Tag::Li, vec![], vec![li_text]);
    let each = b.each_int(gl, Key::Index, li);
    let ol = b.el(Tag::Ol, vec![], vec![each]);

    let sitem = b.item_str();
    let empty = b.is_empty(sitem);
    let nonempty = b.not(empty);
    let a_cls = b.attr_dyn(AttrName::Title, sitem);
    let a_flag = b.flag(Flag::Hidden, empty);
    let st = b.text(sitem);
    let w = b.when(nonempty, vec![st]);
    let li2 = b.el(Tag::Li, vec![a_cls, a_flag], vec![w]);
    let each2 = b.each_str(gn, Key::Item, li2);
    let ul = b.el(Tag::Ul, vec![], vec![each2]);
    let root = b.el(Tag::Div, vec![], vec![p, ol, ul]);
    ok_or_die(b.finish(root))
}

fn lists_checks(t: &mut T) {
    let c = lists_island();
    let m = c.model(vec![Value::Ints(vec![]), Value::Strs(vec![]), Value::Int(0), Value::Str(vec![])]).unwrap();
    t.eq("lists empty render", &render0(&c, &m), "<div><p>0</p><ol></ol><ul></ul></div>");
    let s = step(&c, &m, &Message { tag: 0, arg: Arg::Int(5), now: 0 });
    let s = step(&c, &s.model, &Message { tag: 0, arg: Arg::Int(12), now: 0 });
    let s = step(&c, &s.model, &Message { tag: 0, arg: Arg::Int(-3), now: 0 });
    let s = step(&c, &s.model, &Message { tag: 0, arg: Arg::Str(b"x".to_vec()), now: 0 });
    t.eq("push (mistyped arg reads 0)", &model_json(&c, &s.model), r#"{"laps":[5,12,-3,0],"names":[],"picked":0,"picked_name":""}"#);
    let s = step(&c, &s.model, &Message { tag: 1, arg: Arg::Int(3), now: 0 });
    let s = step(&c, &s.model, &Message { tag: 1, arg: Arg::Int(7), now: 0 });
    let s = step(&c, &s.model, &Message { tag: 1, arg: Arg::Int(-1), now: 0 });
    t.eq("remove_at (out of range unchanged)", &model_json(&c, &s.model), r#"{"laps":[5,12,-3],"names":[],"picked":0,"picked_name":""}"#);
    t.eq("each_int render", &render0(&c, &s.model), "<div><p>3</p><ol><li>0: 05</li><li>1: 12</li><li>2: -03</li></ol><ul></ul></div>");
    let s = step(&c, &s.model, &Message { tag: 3, arg: Arg::Str("<\"&é>".as_bytes().to_vec()), now: 0 });
    let s = step(&c, &s.model, &Message { tag: 3, arg: Arg::Str(vec![]), now: 0 });
    let s = step(&c, &s.model, &Message { tag: 3, arg: Arg::None, now: 0 });
    t.eq("strings json escaped", &model_json(&c, &s.model),
        r#"{"laps":[5,12,-3],"names":["\u003C\"\u0026é\u003E","",""],"picked":0,"picked_name":""}"#);
    t.eq("each_str render, escaped, When inside Each", &render0(&c, &s.model),
        r#"<div><p>3</p><ol><li>0: 05</li><li>1: 12</li><li>2: -03</li></ol><ul><li title="&lt;&quot;&amp;é&gt;">&lt;"&amp;é&gt;</li><li title="" hidden></li><li title="" hidden></li></ul></div>"#);
    let s1 = step(&c, &s.model, &Message { tag: 2, arg: Arg::Int(1), now: 0 });
    t.eq("nth in range", &model_json(&c, &s1.model),
        r#"{"laps":[5,12,-3],"names":["\u003C\"\u0026é\u003E","",""],"picked":12,"picked_name":""}"#);
    let s2 = step(&c, &s1.model, &Message { tag: 2, arg: Arg::Int(0), now: 0 });
    t.eq("nth 0", &model_json(&c, &s2.model),
        r#"{"laps":[5,12,-3],"names":["\u003C\"\u0026é\u003E","",""],"picked":5,"picked_name":"\u003C\"\u0026é\u003E"}"#);
    let s3 = step(&c, &s2.model, &Message { tag: 2, arg: Arg::Int(9), now: 0 });
    t.eq("nth out of range: 0 and empty", &model_json(&c, &s3.model),
        r#"{"laps":[5,12,-3],"names":["\u003C\"\u0026é\u003E","",""],"picked":0,"picked_name":""}"#);
    let clamped = c.model(vec![Value::Ints(vec![i64::MIN]), Value::Strs(vec![]), Value::Int(0), Value::Str(vec![])]).unwrap();
    t.eq("model clamps list elements", &model_json(&c, &clamped), r#"{"laps":[-9007199254740991],"names":[],"picked":0,"picked_name":""}"#);
}

// ---------------------------------------------------------------------------
// The checker: every CheckError.

fn div0(b: &mut Builder) -> View {
    b.el(Tag::Div, vec![], vec![])
}

fn expect(t: &mut T, what: &str, r: Result<Checked, CheckError>, want: &str) {
    let got = result_name(&r);
    if got != want {
        println!("FAIL {}: got {}, want {}", what, got, want);
        t.failed += 1;
    } else {
        t.passed += 1;
    }
}

fn checker_checks(t: &mut T) {
    // Ok baseline.
    let mut b = Builder::new(n("x"));
    let v = div0(&mut b);
    expect(t, "minimal island", b.finish(v), "Ok");

    // TooLarge.
    let mut b = Builder::new(n("x"));
    for k in 0..5000 {
        b.int(k);
    }
    let v = div0(&mut b);
    expect(t, "5000 nodes", b.finish(v), "TooLarge");

    // IntOutOfRange.
    let mut b = Builder::new(n("x"));
    b.int(MAX_INT + 1);
    let v = div0(&mut b);
    expect(t, "literal MAX_INT + 1", b.finish(v), "IntOutOfRange");

    // DuplicateName.
    let mut b = Builder::new(n("x"));
    b.field_int(n("a"));
    b.field_bool(n("a"));
    let v = div0(&mut b);
    expect(t, "two fields named a", b.finish(v), "DuplicateName");
    let mut b = Builder::new(n("x"));
    b.msg(n("go"));
    b.msg_int(n("go"));
    let v = div0(&mut b);
    expect(t, "two messages named go", b.finish(v), "DuplicateName");

    // DuplicateArm.
    let mut b = Builder::new(n("x"));
    let m = b.msg(n("go"));
    b.on(m.tag(), vec![], vec![]);
    b.on(m.tag(), vec![], vec![]);
    let v = div0(&mut b);
    expect(t, "two arms for one message", b.finish(v), "DuplicateArm");

    // BadHandle: a handle from a bigger builder.
    let mut other = Builder::new(n("other"));
    other.int(1);
    other.int(2);
    let foreign = other.int(3);
    let mut b = Builder::new(n("x"));
    let s = b.show(foreign);
    let tx = b.text(s);
    let v = b.el(Tag::Div, vec![], vec![tx]);
    expect(t, "foreign handle out of range", b.finish(v), "BadHandle");

    // IllTyped: a foreign handle in range but of another type.
    let mut other = Builder::new(n("other"));
    let foreign_int = other.int(1);
    let mut b = Builder::new(n("x"));
    b.bool(true);
    let bad = b.add(foreign_int, foreign_int);
    let s = b.show(bad);
    let tx = b.text(s);
    let v = b.el(Tag::Div, vec![], vec![tx]);
    expect(t, "Int handle naming a Bool node", b.finish(v), "IllTyped");

    // NeedNotMet: now() in the view; item outside Each; now() in a subscription.
    let mut b = Builder::new(n("x"));
    let now = b.now();
    let s = b.show(now);
    let tx = b.text(s);
    let v = b.el(Tag::Div, vec![], vec![tx]);
    expect(t, "now() in the view", b.finish(v), "NeedNotMet");
    let mut b = Builder::new(n("x"));
    let it = b.item_str();
    let tx = b.text(it);
    let v = b.el(Tag::Div, vec![], vec![tx]);
    expect(t, "item outside Each", b.finish(v), "NeedNotMet");
    let mut b = Builder::new(n("x"));
    let f = b.field_ints(n("xs"));
    let g = b.get_ints(f);
    let it = b.item_str();
    let tx = b.text(it);
    let li = b.el(Tag::Li, vec![], vec![tx]);
    let e = b.each_int(g, Key::Index, li);
    let v = b.el(Tag::Ul, vec![], vec![e]);
    expect(t, "item_str inside each_int", b.finish(v), "NeedNotMet");
    let mut b = Builder::new(n("x"));
    let f = b.field_int(n("a"));
    let m = b.msg(n("go"));
    let now = b.now();
    let s = b.set_int(f, now);
    b.on(m.tag(), vec![s], vec![]);
    let v = div0(&mut b);
    expect(t, "now() in an arm is fine", b.finish(v), "Ok");
    let mut b = Builder::new(n("x"));
    let m = b.msg(n("go"));
    let now = b.now();
    let z = b.int(0);
    let act = b.gt(now, z);
    b.every(100, act, m);
    let v = div0(&mut b);
    expect(t, "now() in a subscription", b.finish(v), "NeedNotMet");

    // BadView.
    let mut b = Builder::new(n("x"));
    let s = b.str(b"hi");
    let v = b.text(s);
    expect(t, "root is text", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let yes = b.bool(true);
    let d1 = div0(&mut b);
    let d2 = div0(&mut b);
    let v = b.when(yes, vec![d1, d2]);
    expect(t, "root is When with two elements", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let sl = b.slot(Tag::Ul, vec![]);
    let v = b.el(Tag::Div, vec![], vec![sl]);
    expect(t, "slot without id", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let yes = b.bool(true);
    let ida = b.id(&n("s"));
    let sl = b.slot(Tag::Ul, vec![ida]);
    let w = b.when(yes, vec![sl]);
    let v = b.el(Tag::Div, vec![], vec![w]);
    expect(t, "slot inside When", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let a = b.attr(AttrName::Id, b"raw");
    let v = b.el(Tag::Div, vec![a], vec![]);
    expect(t, "AttrName::Id instead of id()", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let f = b.field_ints(n("xs"));
    let g = b.get_ints(f);
    let li = b.el(Tag::Li, vec![], vec![]);
    let inner = b.each_int(g, Key::Index, li);
    let ul = b.el(Tag::Ul, vec![], vec![inner]);
    let outer = b.each_int(g, Key::Index, ul);
    let v = b.el(Tag::Div, vec![], vec![outer]);
    expect(t, "nested Each", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let f = b.field_ints(n("xs"));
    let g = b.get_ints(f);
    let s = b.str(b"t");
    let tx = b.text(s);
    let e = b.each_int(g, Key::Index, tx);
    let v = b.el(Tag::Ul, vec![], vec![e]);
    expect(t, "Each body is text", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let mut v = div0(&mut b);
    for _ in 0..MAX_DEPTH {
        v = b.el(Tag::Div, vec![], vec![v]);
    }
    expect(t, "depth MAX_DEPTH + 1", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let mut v = div0(&mut b);
    for _ in 0..MAX_DEPTH - 1 {
        v = b.el(Tag::Div, vec![], vec![v]);
    }
    expect(t, "depth MAX_DEPTH", b.finish(v), "Ok");

    // DuplicateId.
    let mut b = Builder::new(n("x"));
    let i1 = b.id(&n("a"));
    let i2 = b.id(&n("a"));
    let d1 = b.el(Tag::P, vec![i1], vec![]);
    let d2 = b.el(Tag::P, vec![i2], vec![]);
    let v = b.el(Tag::Div, vec![], vec![d1, d2]);
    expect(t, "one id on two elements", b.finish(v), "DuplicateId");

    // BadEvent: the input event on a message with no payload (a foreign MsgStr).
    let mut other = Builder::new(n("other"));
    let foreign_str = other.msg_str(n("typed"));
    let mut b = Builder::new(n("x"));
    b.msg(n("plain"));
    let a = b.on_input(foreign_str);
    let v = b.el(Tag::Div, vec![a], vec![]);
    expect(t, "on_input on a payload-less message", b.finish(v), "BadEvent");
    let mut b = Builder::new(n("x"));
    let m = b.msg(n("plain"));
    let a = b.on_click(m);
    let v = b.el(Tag::Div, vec![a], vec![]);
    expect(t, "on_click on a plain message", b.finish(v), "Ok");

    // BadInterval.
    let mut b = Builder::new(n("x"));
    let m = b.msg(n("tick"));
    let yes = b.bool(true);
    b.every(MIN_INTERVAL_MS - 1, yes, m);
    let v = div0(&mut b);
    expect(t, "interval below MIN_INTERVAL_MS", b.finish(v), "BadInterval");

    // BadEffect: refresh with no form and no slot in the view.
    let mut b = Builder::new(n("x"));
    let m = b.msg(n("go"));
    let e = b.refresh(&n("save"), &n("list"), None, None);
    b.on(m.tag(), vec![], vec![e]);
    let v = div0(&mut b);
    expect(t, "refresh without form/slot", b.finish(v), "BadEffect");
    // ...and with them.
    let mut b = Builder::new(n("x"));
    let m = b.msg(n("go"));
    let e = b.refresh(&n("save"), &n("list"), Some(m.tag()), None);
    b.on(m.tag(), vec![], vec![e]);
    let fid = b.id(&n("save"));
    let inp = b.void(VoidTag::Input, vec![]);
    let form = b.el(Tag::Form, vec![fid], vec![inp]);
    let sid = b.id(&n("list"));
    let sl = b.slot(Tag::Ul, vec![sid]);
    let v = b.el(Tag::Div, vec![], vec![form, sl]);
    let r = b.finish(v);
    let ok = match &r {
        Ok(c) => effect_json(c, c.effects()[0]) == br#"["refresh","save","list",0,-1]"#.to_vec(),
        Err(_) => false,
    };
    expect(t, "refresh with form and slot", r, "Ok");
    t.check("effect_json with ok tag", ok);

    // Url attributes go through Href.
    let mut b = Builder::new(n("x"));
    let h = Href::from_static(b"/a/b?q=1").unwrap();
    let a = b.url(cascabel_core::UrlAttr::Href, &h);
    let s = b.str(b"link");
    let tx = b.text(s);
    let link = b.el(Tag::A, vec![a], vec![tx]);
    let v = b.el(Tag::Div, vec![], vec![link]);
    let c = ok_or_die(b.finish(v));
    let m = c.model(vec![]).unwrap();
    t.eq("url attribute", &render0(&c, &m), r#"<div><a href="/a/b?q=1">link</a></div>"#);
}

fn name_checks(t: &mut T) {
    let ok = |s: &[u8]| Name::new(s).is_some();
    t.check("name: a", ok(b"a"));
    t.check("name: a_1z", ok(b"a_1z"));
    t.check("name: 32 bytes", ok(&[b'a'; 32]));
    t.check("name: 33 bytes refused", !ok(&[b'a'; 33]));
    t.check("name: empty refused", !ok(b""));
    t.check("name: upper refused", !ok(b"Abc"));
    t.check("name: digit first refused", !ok(b"1a"));
    t.check("name: underscore first refused", !ok(b"_a"));
    t.check("name: dash refused", !ok(b"a-b"));
    t.check("name: non-ASCII refused", !ok("aé".as_bytes()));
}

// ---------------------------------------------------------------------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Mixed magnitudes: 0 to 54 bits, sometimes just under MAX_INT, either sign.
    fn pick(&mut self) -> i64 {
        let r = self.next();
        let bits = (r % 55) as u32;
        let mut v = if bits == 0 { 0 } else { (self.next() & ((1u64 << bits) - 1)) as i64 };
        if r % 7 == 0 {
            v = MAX_INT - (self.next() % 1000) as i64;
        }
        if v > MAX_INT {
            v = MAX_INT;
        }
        if self.next() % 2 == 0 { -v } else { v }
    }
}

/// Deterministic cases for prim_diff.js: edges, then mixed magnitudes.
fn prim_cases(count: u64) {
    prim_int_cases(count);
    prim_str_cases(count);
}

fn prim_int_cases(count: u64) {
    let c = ops_island();
    let edges: [i64; 14] = [0, 1, -1, MAX_INT, -MAX_INT, MAX_INT - 1, 2, -2, 3, 94906267, 94906266, -94906267, 9, 10];
    println!("{}", OPS.join(" "));
    for &a in edges.iter() {
        for &b in edges.iter() {
            println!("{}", ops_line(&c, a, b));
        }
    }
    let mut rng = Rng(0x9E3779B97F4A7C15);
    for _ in 0..count {
        let a = rng.pick();
        let b = rng.pick();
        println!("{}", ops_line(&c, a, b));
    }
}

// ---------------------------------------------------------------------------
// --antt-examples: the islands as specs/Lib.antt data, with theorems by `refl`
// that the spec twins compute exactly what this Rust code computed.

fn z(n: i64) -> String {
    if n >= 0 { format!("(pos {})", n) } else { format!("(negsuc {})", -(n + 1)) }
}

fn bytes(b: &[u8]) -> String {
    let mut s = String::from("(");
    for x in b {
        s.push_str(&format!("{} ∷ ", x));
    }
    s.push_str("[])");
    s
}

fn list(items: Vec<String>) -> String {
    let mut s = String::from("(");
    for x in items {
        s.push_str(&x);
        s.push_str(" ∷ ");
    }
    s.push_str("[])");
    s
}

fn value(v: &Value) -> String {
    match v {
        Value::Int(n) => format!("(v_int {})", z(*n)),
        Value::Bool(b) => format!("(v_bool {})", b),
        Value::Str(s) => format!("(v_str {})", bytes(s)),
        Value::Ints(xs) => format!("(v_ints {})", list(xs.iter().map(|x| z(*x)).collect())),
        Value::Strs(xs) => format!("(v_strs {})", list(xs.iter().map(|x| bytes(x)).collect())),
    }
}

fn arg(a: &Arg) -> String {
    match a {
        Arg::None => "a_none".to_string(),
        Arg::Int(n) => format!("(a_int {})", z(*n)),
        Arg::Str(s) => format!("(a_str {})", bytes(s)),
        // Not in specs/Lib.antt yet (SArg has no record or error form): fail closed.
        Arg::Rec(_) | Arg::Err(_) => panic!("--antt-examples: Arg::Rec/Err have no spec twin"),
    }
}

fn un(op: UnOp) -> &'static str {
    match op {
        UnOp::Not => "u_not", UnOp::Neg => "u_neg", UnOp::Show => "u_show", UnOp::Pad2 => "u_pad2",
        UnOp::IsEmpty => "u_is_empty", UnOp::Len => "u_len",
        UnOp::Utf8Len => "u_utf8_len", UnOp::IsInt => "u_is_int", UnOp::ToInt => "u_to_int",
    }
}

fn bin(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "b_add", BinOp::Sub => "b_sub", BinOp::Mul => "b_mul", BinOp::Div => "b_div",
        BinOp::Rem => "b_rem", BinOp::Min => "b_min", BinOp::Max => "b_max", BinOp::Lt => "b_lt",
        BinOp::Le => "b_le", BinOp::Gt => "b_gt", BinOp::Ge => "b_ge", BinOp::Eq => "b_eq", BinOp::Ne => "b_ne",
        BinOp::And => "b_and", BinOp::Or => "b_or", BinOp::Concat => "b_concat", BinOp::Push => "b_push",
        BinOp::RemoveAt => "b_remove_at", BinOp::Nth => "b_nth",
    }
}

fn node(n: Node) -> String {
    match n {
        Node::Int(v) => format!("(n_int {})", z(v)),
        Node::Bool(b) => format!("(n_bool {})", b),
        Node::Str(s) => format!("(n_str {})", s),
        Node::EmptyInts => "n_empty_ints".into(),
        Node::EmptyStrs => "n_empty_strs".into(),
        Node::Field(f) => format!("(n_field {})", f),
        Node::Now => "n_now".into(),
        Node::ArgInt => "n_arg_int".into(),
        Node::ArgStr => "n_arg_str".into(),
        Node::ItemInt => "n_item_int".into(),
        Node::ItemStr => "n_item_str".into(),
        Node::Index => "n_index".into(),
        Node::Un(op, a) => format!("(n_un {} {})", un(op), a),
        Node::Bin(op, a, b) => format!("(n_bin {} {} {})", bin(op), a, b),
        Node::If(c, a, b) => format!("(n_if {} {} {})", c, a, b),
        // Not in specs/Lib.antt's SNode yet: fail closed.
        Node::RecInt(_) | Node::RecBool(_) | Node::RecStr(_) | Node::RecInts(_) | Node::RecStrs(_)
        | Node::ErrCode | Node::ErrIssue(_) => panic!("--antt-examples: Rec*/Err* nodes have no spec twin"),
    }
}

fn attrs_of(c: &Checked, start: u32, count: u32) -> String {
    let mut out = Vec::new();
    for a in &c.attrs()[start as usize..(start + count) as usize] {
        out.push(match *a {
            AttrSpec::Static(n, s) => format!("(s_static {} {})", bytes(cascabel_core::attr_name(n)), bytes(&c.strings()[s as usize])),
            AttrSpec::Dyn(n, i) => format!("(s_dyn {} {})", bytes(cascabel_core::attr_name(n)), i),
            AttrSpec::Flag(f, i) => format!("(s_flag {} {})", bytes(cascabel_core::flag_name(f)), i),
            AttrSpec::Url(u, h) => format!("(s_url {} {})", bytes(cascabel_core::url_attr_name(u)), bytes(c.hrefs()[h as usize].as_bytes())),
            AttrSpec::Id(i) => format!("(s_static {} {})", bytes(b"id"), bytes(c.ids()[i as usize].as_bytes())),
            AttrSpec::On(_, _) => "s_on".into(),
        });
    }
    list(out)
}

fn token(c: &Checked, t: Token) -> String {
    match t {
        Token::Open(tag, s, n) => format!("(k_open {} {})", bytes(cascabel_core::tag_name(tag)), attrs_of(c, s, n)),
        Token::Close => "k_close".into(),
        Token::Void(tag, s, n) => format!("(k_void {} {})", bytes(cascabel_core::void_tag_name(tag)), attrs_of(c, s, n)),
        Token::Slot(tag, s, n) => format!("(k_slot {} {})", bytes(cascabel_core::tag_name(tag)), attrs_of(c, s, n)),
        Token::Text(i) => format!("(k_text {})", i),
        Token::When(i) => format!("(k_when {})", i),
        Token::EndWhen => "k_end_when".into(),
        Token::Each(i, _) => format!("(k_each {})", i),
        Token::EndEach => "k_end_each".into(),
        Token::Textarea(s, n, v) => format!("(k_textarea {} {})", attrs_of(c, s, n), v),
        Token::Select(s, n, vs, ls, sel, _, _) => format!("(k_select {} {} {} {})", attrs_of(c, s, n), vs, ls, sel),
        Token::Control(_, _, _) => "k_close".into(),
    }
}

fn ty_spec(t: Ty) -> &'static str {
    match t {
        Ty::Int => "t_int", Ty::Bool => "t_bool", Ty::Str => "t_str", Ty::Ints => "t_ints", Ty::Strs => "t_strs",
    }
}

/// Emits the island's tables, then for each message of `trace` a theorem that
/// `step_model` gives the Rust `step`'s model, and that `render` of the final
/// model gives the Rust `render`'s bytes.
fn dump_island(p: &str, c: &Checked, m0: Model, trace: &[Message]) {
    println!("abbrev pub {}_strs : List (List ℕ)\n{}_strs = {}\n", p, p, list(c.strings().iter().map(|s| bytes(s)).collect()));
    println!("abbrev pub {}_tys : List STy\n{}_tys = {}\n", p, p, list(c.fields().iter().map(|f| ty_spec(f.ty).to_string()).collect()));
    println!("abbrev pub {}_nodes : List SNode\n{}_nodes = {}\n", p, p, list(c.nodes().iter().map(|n| node(*n)).collect()));
    println!("abbrev pub {}_toks : List STok\n{}_toks = {}\n", p, p, list(c.tokens().iter().map(|t| token(c, *t)).collect()));
    let arms: Vec<String> = c.arms().iter().map(|arm| list(
        c.sets()[arm.sets_start as usize..(arm.sets_start + arm.sets_count) as usize]
            .iter().map(|s| format!("({} , {})", s.field, s.value)).collect())).collect();
    let arm_effects: Vec<String> = c.arms().iter().map(|arm| list(
        (arm.effects_start..arm.effects_start + arm.effects_count).map(|e| e.to_string()).collect())).collect();
    let subs: Vec<String> = c.subs().iter().map(|s| s.active.to_string()).collect();
    println!("abbrev pub {p}_checked : SChecked\n{p}_checked = record {{ strs = {p}_strs ; ftys = {p}_tys ; nodes = {p}_nodes ;\n    arms = {} ;\n    arm_effects = {} ;\n    subs = {} ; toks = {p}_toks }}\n",
        list(arms), list(arm_effects), list(subs), p = p);
    println!("pub {p}_wf : well_formed {p}_checked ≡ true\n{p}_wf = refl\n", p = p);
    let mut m = m0;
    println!("abbrev pub {}_m0 : List SValue\n{}_m0 = {}\n", p, p, list(m.values().iter().map(value).collect()));
    for (k, msg) in trace.iter().enumerate() {
        let st = step(c, &m, msg);
        let eff: Vec<String> = if (msg.tag as usize) < c.arms().len() {
            let arm = c.arms()[msg.tag as usize];
            (arm.effects_start..arm.effects_start + arm.effects_count).map(|e| e.to_string()).collect()
        } else {
            vec![]
        };
        assert_eq!(eff.len(), st.effects.len());
        println!("abbrev pub {p}_m{k1} : List SValue\n{p}_m{k1} = {}\n", list(st.model.values().iter().map(value).collect()), p = p, k1 = k + 1);
        println!("pub {p}_step{k1} : (step {p}_checked {p}_m{k} {} {} {}).model ≡ {p}_m{k1}\n{p}_step{k1} = refl\n",
            msg.tag, arg(&msg.arg), z(msg.now), p = p, k = k, k1 = k + 1);
        println!("pub {p}_effects{k1} : (step {p}_checked {p}_m{k} {} {} {}).effects ≡ {}\n{p}_effects{k1} = refl\n",
            msg.tag, arg(&msg.arg), z(msg.now), list(eff), p = p, k = k, k1 = k + 1);
        m = st.model;
    }
    let last = trace.len();
    let html = render(c, &m, vec![]).into_bytes();
    println!("pub {p}_render : render_checked {p}_checked {p}_m{l} [] ≡ {}\n{p}_render = refl\n", bytes(&html), p = p, l = last);
    let act: Vec<String> = active_subs(c, &m).iter().map(|b| b.to_string()).collect();
    println!("pub {p}_active : active {p}_checked {p}_m{l} ≡ {}\n{p}_active = refl\n", list(act), p = p, l = last);
}

fn antt_examples() {
    println!("-- GENERATED by `self_check --antt-examples` (tests/self_check.rs). Do not edit.");
    println!("-- Each theorem says that a spec twin of specs/Lib.antt computes, on the island's");
    println!("-- stored form, exactly what the Rust code computed. Checked by `refl`.\n");
    println!("from RattleGenerated.Prelude use List, [], pos, refl, true, false, ℕ, ◌∷◌, ◌≡◌");
    println!("from RattleIntegers.Integer use negsuc");
    println!("from SPECS use");
    println!("    STy, SNode, STok, SValue, SChecked, step, render_checked, active, well_formed,");
    println!("    t_int, t_bool, t_str, t_ints, t_strs, v_int, v_bool, v_str, v_ints, v_strs, a_none, a_int, a_str,");
    println!("    n_int, n_bool, n_str, n_empty_ints, n_empty_strs, n_field, n_now, n_arg_int, n_arg_str, n_item_int,");
    println!("    n_item_str, n_index, n_un, n_bin, n_if, u_not, u_neg, u_show, u_pad2, u_is_empty, u_len,");
    println!("    b_add, b_sub, b_mul, b_div, b_rem, b_min, b_max, b_lt, b_le, b_gt, b_ge, b_eq, b_ne, b_and, b_or,");
    println!("    b_concat, b_push, b_remove_at, b_nth, k_open, k_close, k_void, k_slot, k_text, k_when, k_end_when,");
    println!("    k_each, k_end_each, s_static, s_dyn, s_flag, s_url, s_on,");
    println!("    u_utf8_len, u_is_int, u_to_int, conforms, fnv1a, hex16, sb_int, sb_bool, sb_str, sb_ints, sb_strs\n");
    let c = examples::counter();
    let m0 = c.model(vec![Value::Int(0)]).unwrap();
    dump_island("counter", &c, m0, &[msg(0, 1000), msg(0, 1001), msg(1, 1002), msg(99, 1003), msg(2, 1003), msg(0, 1004)]);
    let c = examples::counter();
    let top = c.model(vec![Value::Int(MAX_INT)]).unwrap();
    dump_island("counter_sat", &c, top, &[msg(0, 0)]);
    let c = examples::stopwatch();
    let m0 = c.model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0)]).unwrap();
    dump_island("stopwatch", &c, m0, &[msg(2, 1000), msg(1, 3723500)]);
    let c = examples::stopwatch();
    let m0 = c.model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(100000), Value::Int(0)]).unwrap();
    dump_island("stopwatch_b", &c, m0, &[msg(0, 160000), msg(2, 170000), msg(1, 3893500), msg(3, 3900000), msg(4, -5)]);
    let c = lists_island();
    let m0 = c.model(vec![Value::Ints(vec![]), Value::Strs(vec![]), Value::Int(0), Value::Str(vec![])]).unwrap();
    let a = |tag: u32, arg: Arg| Message { tag, arg, now: 0 };
    dump_island("lists", &c, m0, &[a(0, Arg::Int(5)), a(0, Arg::Int(12)), a(0, Arg::Int(-3)), a(1, Arg::Int(9)),
        a(3, Arg::Str("<\"&é>".as_bytes().to_vec())), a(3, Arg::None), a(2, Arg::Int(1))]);
    let c = ops_island();
    let mut vals = vec![Value::Int(-7), Value::Int(2)];
    for _ in 0..8 { vals.push(Value::Int(0)); }
    for _ in 0..4 { vals.push(Value::Bool(false)); }
    vals.push(Value::Str(vec![]));
    vals.push(Value::Str(vec![]));
    let m0 = c.model(vals.clone()).unwrap();
    dump_island("ops_a", &c, m0, &[msg(0, 0)]);
    vals[0] = Value::Int(94906266);
    vals[1] = Value::Int(-94906266);
    let m0 = c.model(vals.clone()).unwrap();
    dump_island("ops_b", &c, m0, &[msg(0, 0)]);
    vals[0] = Value::Int(-MAX_INT);
    vals[1] = Value::Int(0);
    let m0 = c.model(vals).unwrap();
    dump_island("ops_c", &c, m0, &[msg(0, 0)]);
    wire_examples();
}

fn bound_spec(b: Bound) -> String {
    match b {
        Bound::Int { min, max } => format!("(sb_int {} {})", z(min), z(max)),
        Bound::Bool => "sb_bool".into(),
        Bound::Str { max_bytes } => format!("(sb_str {})", max_bytes),
        Bound::Ints { max_len, min, max } => format!("(sb_ints {} {} {})", max_len, z(min), z(max)),
        Bound::Strs { max_len, max_bytes } => format!("(sb_strs {} {})", max_len, max_bytes),
    }
}

/// The §3.4 string operators (on the str_ops island), `conforms` and the §2.3 hash,
/// each compared by `refl` with what this Rust code computed.
fn wire_examples() {
    let c = str_ops_island();
    let texts: [&[u8]; 9] = [b"", b"-0", b"-007", b"999999999999999", b"1234567890123456", b"+1", "\u{1F600}\u{e9}".as_bytes(), b"12a", b"-"];
    for (k, text) in texts.iter().enumerate() {
        let m0 = c.model(vec![Value::Str(text.to_vec()), Value::Int(0), Value::Bool(false), Value::Int(0)]).unwrap();
        dump_island(&format!("str_ops_{}", k), &c, m0, &[msg(0, 0)]);
    }
    let all = vec![("i", int_b(-5, 5)), ("b", Bound::Bool), ("s", Bound::Str { max_bytes: 4 }),
        ("is", Bound::Ints { max_len: 2, min: 0, max: 9 }), ("ss", Bound::Strs { max_len: 2, max_bytes: 2 })];
    let shape = sh(all.clone());
    let bounds = list(all.iter().map(|(_, b)| bound_spec(*b)).collect());
    let cases: Vec<Vec<Value>> = vec![
        vec![Value::Int(5), Value::Bool(true), Value::Str("\u{e9}".as_bytes().to_vec()), Value::Ints(vec![0, 9]), Value::Strs(vec![b"ab".to_vec()])],
        vec![Value::Int(6), Value::Bool(true), Value::Str(vec![]), Value::Ints(vec![]), Value::Strs(vec![])],
        vec![Value::Int(-5), Value::Int(0), Value::Str(vec![]), Value::Ints(vec![]), Value::Strs(vec![])],
        vec![Value::Int(0), Value::Bool(false), Value::Str(b"abcde".to_vec()), Value::Ints(vec![]), Value::Strs(vec![])],
        vec![Value::Int(0), Value::Bool(false), Value::Str(vec![0xED, 0xA0, 0x80]), Value::Ints(vec![]), Value::Strs(vec![])],
        vec![Value::Int(0), Value::Bool(false), Value::Str("\u{1F600}".as_bytes().to_vec()), Value::Ints(vec![1, 2, 3]), Value::Strs(vec![])],
        vec![Value::Int(0), Value::Bool(false), Value::Str(vec![]), Value::Ints(vec![10]), Value::Strs(vec![b"abc".to_vec()])],
        vec![Value::Int(0), Value::Bool(false), Value::Str(vec![0xF0, 0x8F, 0xBF, 0xBF]), Value::Ints(vec![]), Value::Strs(vec![vec![0xC3]])],
        vec![Value::Int(0)],
    ];
    for (k, vals) in cases.iter().enumerate() {
        let got = conforms(&shape, vals);
        println!("pub conforms_{k} : conforms {} {} ≡ {}\nconforms_{k} = refl\n", bounds, list(vals.iter().map(value).collect()), got, k = k);
    }
    let texts: Vec<Vec<u8>> = vec![vec![], sig_text(&examples::save_lap_sig()), chan_text(&examples::laps_sig()),
        sig_text(&examples::echo_sig()), b"a".to_vec()];
    for (k, text) in texts.iter().enumerate() {
        println!("pub hash_{k} : hex16 (fnv1a {}) ≡ {}\nhash_{k} = refl\n", bytes(text), bytes(&fnv1a_hex(text)), k = k);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "--antt-examples" {
        antt_examples();
        return;
    }
    if args.len() >= 3 && args[1] == "--walk" {
        walk(args[2].parse().unwrap());
        return;
    }
    if args.len() >= 3 && args[1] == "--prim-cases" {
        prim_cases(args[2].parse().unwrap());
        return;
    }
    let mut t = T { passed: 0, failed: 0 };
    // The §2.3 hash vectors come before anything else.
    hash_vector_checks(&mut t);
    wire_checks(&mut t);
    laps_checks(&mut t);
    echo_checks(&mut t);
    call_checker_checks(&mut t);
    str_ops_checks(&mut t);
    counter_checks(&mut t);
    stopwatch_checks(&mut t);
    ops_checks(&mut t);
    lists_checks(&mut t);
    checker_checks(&mut t);
    name_checks(&mut t);
    controls_checks(&mut t);
    hole_checks(&mut t);
    if t.failed > 0 {
        println!("self-check: {} passed, {} FAILED", t.passed, t.failed);
        std::process::exit(1);
    }
    println!("ok client_expr self-check: {} checks passed", t.passed);
}

// ---------------------------------------------------------------------------
// Typed procedures, push and the wire (DESIGN-SERVER-CALLS.md §2, §3)
// ---------------------------------------------------------------------------

fn sh(fields: Vec<(&str, Bound)>) -> Shape {
    Shape::new(fields.into_iter().map(|(name, bound)| FieldShape { name: n(name), bound }).collect()).unwrap()
}

fn fs(name: &str, bound: Bound) -> FieldShape {
    FieldShape { name: n(name), bound }
}

fn int_b(min: i64, max: i64) -> Bound {
    Bound::Int { min, max }
}

fn hash_vector_checks(t: &mut T) {
    t.eq("fnv1a_hex of the empty text", &fnv1a_hex(b""), "cbf29ce484222325");
    t.eq("fnv1a_hex of the save_lap text",
        &fnv1a_hex(b"proc 1 save_lap w\na elapsed_ms int 0 31536000000\nr count int 0 9007199254740991\n"), "7144cc62abb20877");
    t.eq("fnv1a_hex of the laps text", &fnv1a_hex(b"chan 1 laps\ne count int 0 9007199254740991\n"), "975604f5868c7ef3");
    let save_lap = examples::save_lap_sig();
    let laps = examples::laps_sig();
    t.eq("sig_text(save_lap)", &sig_text(&save_lap),
        "proc 1 save_lap w\na elapsed_ms int 0 31536000000\nr count int 0 9007199254740991\n");
    t.eq("save_lap_sig hash", save_lap.hash(), "7144cc62abb20877");
    t.eq("chan_text(laps)", &chan_text(&laps), "chan 1 laps\ne count int 0 9007199254740991\n");
    t.eq("laps_sig hash", laps.hash(), "975604f5868c7ef3");
}

fn issues_text(r: &Result<Record, Vec<WireIssue>>) -> String {
    match r {
        Ok(_) => "ok".to_string(),
        Err(issues) => issues.iter()
            .map(|i| format!("{}:{}", String::from_utf8_lossy(&i.field), String::from_utf8_lossy(wire_code_name(i.code))))
            .collect::<Vec<_>>().join(","),
    }
}

fn wire_checks(t: &mut T) {
    let save_lap = examples::save_lap_sig();
    let laps = examples::laps_sig();
    t.eq("ProcSig::path", &save_lap.path(), "/_cascabel/rpc/save_lap");
    t.eq("ChanSig::key", &laps.key(), "laps.975604f5868c7ef3");
    t.eq("EVENTS_PATH", EVENTS_PATH, "/_cascabel/events");
    t.check("save_lap is a write", matches!(save_lap.kind(), ProcKind::Write));
    t.check("error codes 1..5", ERR_INVALID == 1 && ERR_FORBIDDEN == 2 && ERR_NOT_FOUND == 3 && ERR_CONFLICT == 4 && ERR_TRANSPORT == 5);
    // Every bound form in the signature text; a read procedure.
    let all = sh(vec![("i", int_b(-5, 5)), ("b", Bound::Bool), ("s", Bound::Str { max_bytes: 10 }),
        ("is", Bound::Ints { max_len: 3, min: 0, max: 9 }), ("ss", Bound::Strs { max_len: 2, max_bytes: 4 })]);
    let rd = ProcSig::new(n("look"), ProcKind::Read, all.clone(), Shape::empty());
    t.eq("sig_text of every bound, read, empty result", &sig_text(&rd),
        "proc 1 look r\na i int -5 5\na b bool\na s str 10\na is ints 3 0 9\na ss strs 2 4\n");
    t.check("hash is 16 lowercase hex", rd.hash().len() == 16 && rd.hash().iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c)));
    let rd2 = ProcSig::new(n("look"), ProcKind::Write, all.clone(), Shape::empty());
    t.check("kind changes the hash", rd.hash() != rd2.hash());

    // Shape::new refusals.
    let mut many = Vec::new();
    for k in 0..32 {
        many.push(fs(&format!("f{}", k), Bound::Bool));
    }
    t.check("32 fields accepted", Shape::new(many.clone()).is_some());
    many.push(fs("f32", Bound::Bool));
    t.check("33 fields refused", Shape::new(many).is_none());
    t.check("duplicate name refused", Shape::new(vec![fs("a", Bound::Bool), fs("a", int_b(0, 1))]).is_none());
    t.check("min > max refused", Shape::new(vec![fs("a", int_b(2, 1))]).is_none());
    t.check("max above MAX_INT refused", Shape::new(vec![fs("a", int_b(0, MAX_INT + 1))]).is_none());
    t.check("min below -MAX_INT refused", Shape::new(vec![fs("a", int_b(-MAX_INT - 1, 0))]).is_none());
    t.check("str cap above 65536 refused", Shape::new(vec![fs("a", Bound::Str { max_bytes: 65537 })]).is_none());
    t.check("str cap 65536 accepted", Shape::new(vec![fs("a", Bound::Str { max_bytes: 65536 })]).is_some());
    t.check("ints max_len above 1024 refused", Shape::new(vec![fs("a", Bound::Ints { max_len: 1025, min: 0, max: 1 })]).is_none());
    t.check("ints bad range refused", Shape::new(vec![fs("a", Bound::Ints { max_len: 1, min: 1, max: 0 })]).is_none());
    t.check("strs per-element cap refused", Shape::new(vec![fs("a", Bound::Strs { max_len: 1, max_bytes: 70000 })]).is_none());
    t.check("empty shape", Shape::empty().fields().is_empty());
    t.check("index_of / ty", all.index_of(b"s") == Some(2) && all.index_of(b"zz").is_none()
        && matches!(all.ty(3), Some(Ty::Ints)) && all.ty(5).is_none());
    t.check("shape_eq reflexive", shape_eq(&all, &all.clone()));
    t.check("shape_eq: a bound differs", !shape_eq(&sh(vec![("a", int_b(0, 1))]), &sh(vec![("a", int_b(0, 2))])));
    t.check("shape_eq: a name differs", !shape_eq(&sh(vec![("a", int_b(0, 1))]), &sh(vec![("b", int_b(0, 1))])));
    t.check("shape_eq: the order differs", !shape_eq(&sh(vec![("a", Bound::Bool), ("b", Bound::Bool)]), &sh(vec![("b", Bound::Bool), ("a", Bound::Bool)])));
    t.check("shape_eq: a type differs", !shape_eq(&sh(vec![("a", Bound::Bool)]), &sh(vec![("a", Bound::Str { max_bytes: 0 })])));

    // Record::new: every issue, in order.
    let good = vec![Value::Int(5), Value::Bool(true), Value::Str(b"abc".to_vec()), Value::Ints(vec![1, 2]), Value::Strs(vec![b"ab".to_vec()])];
    let r = Record::new(&all, good.clone());
    t.eq("record ok", issues_text(&r).as_bytes(), "ok");
    t.check("conforms agrees", conforms(&all, &good));
    t.eq("wrong count", issues_text(&Record::new(&all, vec![Value::Int(5)])).as_bytes(), ":required");
    t.eq("every issue at once", issues_text(&Record::new(&all, vec![Value::Int(6), Value::Int(0), Value::Str(b"01234567890".to_vec()),
        Value::Ints(vec![1, 2, 3, 4]), Value::Strs(vec![b"a".to_vec(), b"abcde".to_vec()])])).as_bytes(),
        "i:too_large,b:wrong_type,s:too_long,is:too_many,ss:too_long");
    t.eq("too small; element bounds", issues_text(&Record::new(&all, vec![Value::Int(-6), Value::Bool(false), Value::Str(vec![]),
        Value::Ints(vec![10]), Value::Strs(vec![vec![], vec![], vec![]])])).as_bytes(), "i:too_small,is:too_large,ss:too_many");
    t.eq("invalid UTF-8 is wrong_type", issues_text(&Record::new(&all, vec![Value::Int(0), Value::Bool(false), Value::Str(vec![0xC0, 0x80]),
        Value::Ints(vec![-1]), Value::Strs(vec![vec![0xED, 0xA0, 0x80]])])).as_bytes(), "s:wrong_type,is:too_small,ss:wrong_type");
    t.eq("str cap counts bytes: 10 x 'é' is 20 bytes", issues_text(&Record::new(&sh(vec![("s", Bound::Str { max_bytes: 19 })]),
        vec![Value::Str("éééééééééé".as_bytes().to_vec())])).as_bytes(), "s:too_long");
    t.eq("4-byte UTF-8 accepted", issues_text(&Record::new(&sh(vec![("s", Bound::Str { max_bytes: 4 })]),
        vec![Value::Str("😀".as_bytes().to_vec())])).as_bytes(), "ok");
    t.eq("empty shape, empty values", issues_text(&Record::new(&Shape::empty(), vec![])).as_bytes(), "ok");
    let names: Vec<&[u8]> = vec![WireCode::Missing, WireCode::Unknown, WireCode::WrongType, WireCode::TooSmall,
        WireCode::TooLarge, WireCode::TooLong, WireCode::TooMany].into_iter().map(wire_code_name).collect();
    t.check("wire_code_name spellings", names == vec![&b"required"[..], b"unknown_field", b"wrong_type", b"too_small", b"too_large", b"too_long", b"too_many"]);

    let r = Record::new(&all, good).ok().unwrap();
    t.check("record reads", r.int(0) == 5 && r.bool(1) && r.str(2) == b"abc" && r.ints(3) == [1, 2] && r.strs(4).len() == 1);
    t.check("record reads are total", r.int(1) == 0 && !r.bool(0) && r.str(0).is_empty() && r.ints(9).is_empty() && r.strs(0).is_empty() && r.int(99) == 0);
    let mut out = Vec::new();
    record_json(&all, &r, &mut out);
    t.eq("record_json", &out, r#"{"i":5,"b":true,"s":"abc","is":[1,2],"ss":["ab"]}"#);
    let tricky = sh(vec![("s", Bound::Str { max_bytes: 100 })]);
    let r = Record::new(&tricky, vec![Value::Str(b"a\"\\\n\r\x01</script>".to_vec())]).ok().unwrap();
    let mut out = Vec::new();
    record_json(&tricky, &r, &mut out);
    t.eq("record_json escapes", &out, r#"{"s":"a\"\\\n\r\u0001\u003C/script\u003E"}"#);
    t.check("record_json has no line break", !out.contains(&10) && !out.contains(&13));
    let mut out = Vec::new();
    record_json(&Shape::empty(), &Record::new(&Shape::empty(), vec![]).ok().unwrap(), &mut out);
    t.eq("record_json of the empty shape", &out, "{}");

    blob_checks(t);
}

fn blob_checks(t: &mut T) {
    let all = sh(vec![
        ("i", int_b(-5, 5)),
        ("b", Bound::Bool),
        ("s", Bound::Str { max_bytes: 10 }),
        ("is", Bound::Ints { max_len: 3, min: -10, max: 10 }),
        ("ss", Bound::Strs { max_len: 2, max_bytes: 4 }),
    ]);
    // Round-trip of all 5 types (including negative int, false/true, UTF-8, empty/non-empty lists).
    let r = Record::new(
        &all,
        vec![
            Value::Int(-5),
            Value::Bool(true),
            Value::Str("hé!".as_bytes().to_vec()),
            Value::Ints(vec![-10, 0, 10]),
            Value::Strs(vec![b"ab".to_vec(), vec![]]),
        ],
    )
    .ok()
    .unwrap();
    let blob = record_blob(&all, &r);
    // Exact byte layout check (§5.1 LE):
    // Int(-5): fb ff ff ff ff ff ff ff (8)
    // Bool(true): 01 (1)
    // Str("hé!"): 04 00 00 00 + c3 a9 21? Wait: "h" (68) + "é" (c3 a9) + "!" (21) = 4 bytes
    // Ints([-10, 0, 10]): 03 00 00 00 + f6.. + 00.. + 0a.. (4 + 24)
    // Strs(["ab", ""]): 02 00 00 00 + 02 00 00 00 61 62 + 00 00 00 00 (4 + 6 + 4)
    let mut want: Vec<u8> = Vec::new();
    want.extend_from_slice(&(-5i64).to_le_bytes());
    want.push(1);
    want.extend_from_slice(&(4u32).to_le_bytes());
    want.extend_from_slice("hé!".as_bytes());
    want.extend_from_slice(&(3u32).to_le_bytes());
    for x in [-10i64, 0, 10] {
        want.extend_from_slice(&x.to_le_bytes());
    }
    want.extend_from_slice(&(2u32).to_le_bytes());
    want.extend_from_slice(&(2u32).to_le_bytes());
    want.extend_from_slice(b"ab");
    want.extend_from_slice(&(0u32).to_le_bytes());
    t.check("record_blob exact LE bytes", blob == want);

    let dec = record_from_blob(&all, &blob);
    t.check("record_from_blob round-trip", match &dec {
        Ok(d) => {
            d.int(0) == -5
                && d.bool(1)
                && d.str(2) == "hé!".as_bytes()
                && d.ints(3) == [-10, 0, 10]
                && d.strs(4) == vec![b"ab".to_vec(), vec![]]
                && record_blob(&all, d) == blob
        }
        Err(_) => false,
    });

    // Empty shape round-trip and trailing byte refusal.
    let empty_r = Record::new(&Shape::empty(), vec![]).ok().unwrap();
    let empty_blob = record_blob(&Shape::empty(), &empty_r);
    t.check("empty shape blob is empty", empty_blob.is_empty());
    t.check("empty shape round-trip", matches!(record_from_blob(&Shape::empty(), &empty_blob), Ok(ref d) if d.values().is_empty()));
    t.check("empty shape with trailing byte is Malformed", matches!(record_from_blob(&Shape::empty(), &[0]), Err(BlobDecodeError::Malformed)));

    // push_hex_bytes check.
    let mut hex = Vec::new();
    push_hex_bytes(&mut hex, &[0x00, 0x09, 0x0a, 0x5f, 0xff]);
    t.eq("push_hex_bytes", &hex, "00090a5fff");

    // Malformed cases:
    // 1. Truncated at every prefix of a valid blob.
    let mut all_trunc_malformed = true;
    for cut in 0..blob.len() {
        if !matches!(record_from_blob(&all, &blob[..cut]), Err(BlobDecodeError::Malformed)) {
            all_trunc_malformed = false;
        }
    }
    t.check("all truncated prefixes are Malformed", all_trunc_malformed);
    // 2. Trailing byte.
    let mut with_tail = blob.clone();
    with_tail.push(0);
    t.check("trailing byte is Malformed", matches!(record_from_blob(&all, &with_tail), Err(BlobDecodeError::Malformed)));
    // 3. Bool byte > 1.
    let b_shape = sh(vec![("b", Bound::Bool)]);
    t.check("bool byte 0 ok", matches!(record_from_blob(&b_shape, &[0]), Ok(ref d) if !d.bool(0)));
    t.check("bool byte 1 ok", matches!(record_from_blob(&b_shape, &[1]), Ok(ref d) if d.bool(0)));
    t.check("bool byte 2 is Malformed", matches!(record_from_blob(&b_shape, &[2]), Err(BlobDecodeError::Malformed)));
    t.check("bool byte 255 is Malformed", matches!(record_from_blob(&b_shape, &[255]), Err(BlobDecodeError::Malformed)));
    // 4. Length overflow / huge lengths.
    let s_shape = sh(vec![("s", Bound::Str { max_bytes: 10 })]);
    t.check("str u32::MAX is Malformed", matches!(record_from_blob(&s_shape, &u32::MAX.to_le_bytes()), Err(BlobDecodeError::Malformed)));
    let is_shape = sh(vec![("is", Bound::Ints { max_len: 10, min: 0, max: 100 })]);
    t.check("ints overflow count is Malformed", matches!(record_from_blob(&is_shape, &0x2000_0001u32.to_le_bytes()), Err(BlobDecodeError::Malformed)));
    let ss_shape = sh(vec![("ss", Bound::Strs { max_len: 10, max_bytes: 10 })]);
    t.check("strs overflow count is Malformed", matches!(record_from_blob(&ss_shape, &0x4000_0001u32.to_le_bytes()), Err(BlobDecodeError::Malformed)));
    // 5. Cap exceeded (> MAX_STR_BYTES, > MAX_LIST) even when buffer is large enough.
    let mut big_str = Vec::new();
    big_str.extend_from_slice(&(MAX_STR_BYTES + 1).to_le_bytes());
    big_str.resize(4 + (MAX_STR_BYTES as usize) + 1, b'a');
    t.check("str > MAX_STR_BYTES is Malformed", matches!(record_from_blob(&s_shape, &big_str), Err(BlobDecodeError::Malformed)));
    let mut big_ints = Vec::new();
    big_ints.extend_from_slice(&(MAX_LIST + 1).to_le_bytes());
    big_ints.resize(4 + ((MAX_LIST as usize) + 1) * 8, 0);
    t.check("ints > MAX_LIST is Malformed", matches!(record_from_blob(&is_shape, &big_ints), Err(BlobDecodeError::Malformed)));
    let mut big_strs = Vec::new();
    big_strs.extend_from_slice(&(MAX_LIST + 1).to_le_bytes());
    big_strs.resize(4 + ((MAX_LIST as usize) + 1) * 4, 0);
    t.check("strs > MAX_LIST is Malformed", matches!(record_from_blob(&ss_shape, &big_strs), Err(BlobDecodeError::Malformed)));

    // Bound violations & invalid UTF-8 -> Invalid(Vec<WireIssue>) (not clamped, not Malformed).
    let mut bad_vals = Vec::new();
    bad_vals.extend_from_slice(&(i64::MAX).to_le_bytes()); // out of [-5, 5] and > MAX_INT (must NOT clamp)
    bad_vals.push(0);
    bad_vals.extend_from_slice(&(2u32).to_le_bytes());
    bad_vals.extend_from_slice(&[0xff, 0xfe]); // invalid UTF-8
    bad_vals.extend_from_slice(&(4u32).to_le_bytes()); // > max_len 3 (<= MAX_LIST)
    bad_vals.extend_from_slice(&[0u8; 32]);
    bad_vals.extend_from_slice(&(1u32).to_le_bytes());
    bad_vals.extend_from_slice(&(5u32).to_le_bytes()); // > max_bytes 4 (<= MAX_STR_BYTES)
    bad_vals.extend_from_slice(b"abcde");
    let inv = record_from_blob(&all, &bad_vals);
    t.check("bound violations give Invalid with exact issues", match &inv {
        Err(BlobDecodeError::Invalid(issues)) => {
            let text = issues.iter()
                .map(|i| format!("{}:{}", String::from_utf8_lossy(&i.field), String::from_utf8_lossy(wire_code_name(i.code))))
                .collect::<Vec<_>>().join(",");
            text == "i:too_large,s:wrong_type,is:too_many,ss:too_long"
        }
        _ => false,
    });
    // Int i64::MAX on a shape with max = MAX_INT must still fail TooLarge (no clamping).
    let max_shape = sh(vec![("i", int_b(0, MAX_INT))]);
    t.check("i64::MAX not clamped on MAX_INT bound", matches!(
        record_from_blob(&max_shape, &i64::MAX.to_le_bytes()),
        Err(BlobDecodeError::Invalid(ref issues)) if issues.len() == 1 && matches!(issues[0].code, WireCode::TooLarge)
    ));
}

fn rec(values: Vec<Value>) -> Arg {
    Arg::Rec(values)
}

fn err_arg(code: i64, issues: &[(&str, &str, &str)]) -> Arg {
    Arg::Err(ErrArg { code, issues: issues.iter().map(|(f, c, m)| IssueText {
        field: f.as_bytes().to_vec(), code: c.as_bytes().to_vec(), message: m.as_bytes().to_vec() }).collect() })
}

fn effects_text(c: &Checked, s: &Step) -> String {
    effects_json(c, s).iter().map(|e| String::from_utf8(e.clone()).unwrap()).collect::<Vec<_>>().join(" ")
}

fn laps_checks(t: &mut T) {
    let stop = Href::from_static(b"/timer/stop").unwrap();
    let laps = Href::from_static(b"/laps").unwrap();
    let c = examples::stopwatch_laps(&stop, &laps);
    let old = examples::stopwatch();
    t.check("old stopwatch: no procs, chans, calls, listens, shapes",
        old.procs().is_empty() && old.chans().is_empty() && old.calls().is_empty() && old.listens().is_empty() && old.shapes().is_empty() && old.call_args().is_empty());
    t.check("laps: one proc, one chan, one shared shape, one call, one listen",
        c.procs().len() == 1 && c.chans().len() == 1 && c.shapes().len() == 1 && c.calls().len() == 1 && c.listens().len() == 1 && c.call_args().len() == 1);
    t.check("laps: proc and chan hashes", c.procs()[0].hash() == b"7144cc62abb20877" && c.chans()[0].hash() == b"975604f5868c7ef3");
    let tags: Vec<&[u8]> = c.msgs().iter().map(|m| m.name.as_bytes()).collect();
    t.check("laps: message tags 5..9", tags[5..] == [&b"lap"[..], b"lap_saved", b"lap_failed", b"lap_event", b"lap_resync"]);
    t.check("laps: payloads", matches!(c.msgs()[6].payload, Payload::Rec(0)) && matches!(c.msgs()[7].payload, Payload::Err)
        && matches!(c.msgs()[8].payload, Payload::Rec(0)) && matches!(c.msgs()[9].payload, Payload::None));
    t.check("laps: listen spec", c.listens()[0].chan == 0 && c.listens()[0].msg == 8 && c.listens()[0].resync == 9);
    t.check("laps: the old island's nodes come first, unchanged",
        c.nodes().len() > old.nodes().len() && format!("{:?}", old.nodes().iter().map(|x| node(*x)).collect::<Vec<_>>())
            == format!("{:?}", c.nodes()[..old.nodes().len()].iter().map(|x| node(*x)).collect::<Vec<_>>()));
    let m0 = c.model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0)]).unwrap();
    t.eq("laps initial render", &render0(&c, &m0),
        r#"<div class="stopwatch"><span class="elapsed" role="timer">00:00:00</span><button>Start</button><button hidden>Stop</button><button>Reset</button><form id="save" method="post" action="/timer/stop"><input type="hidden" name="elapsed_ms" value="0"></form><ul id="entries" class="entries"></ul><button>Lap</button><span class="laps">0</span><ol id="lap_list"></ol></div>"#);
    t.check("laps: listen active", active_listens(&c, &m0) == vec![true]);
    t.check("old stopwatch: no listens", active_listens(&old, &old.model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0)]).unwrap()).is_empty());
    // The old trace, unchanged.
    let s = step(&c, &m0, &msg(2, 1000));
    let s = step(&c, &s.model, &msg(1, 3723500));
    t.eq("laps: tick", &model_json(&c, &s.model), r#"{"running":true,"started_at":1000,"banked":0,"now":3723500,"skew":0,"laps":0}"#);
    let lap = step(&c, &s.model, &msg(5, 3723600));
    t.eq("lap: a call with the elapsed time", effects_text(&c, &lap).as_bytes(), r#"["call",0,{"elapsed_ms":3722500},6,7]"#);
    t.check("lap: call_args", lap.call_args.len() == 1 && matches!(lap.call_args[0][..], [Value::Int(3722500)]));
    t.eq("lap: model unchanged", &model_json(&c, &lap.model), &String::from_utf8(model_json(&c, &s.model)).unwrap());
    let st = step(&c, &s.model, &msg(3, 3724000));
    t.eq("stop: the refresh effect, unchanged", effects_text(&c, &st).as_bytes(), r#"["refresh","save","entries",-1,-1]"#);
    t.check("stop: no call_args", st.call_args.is_empty());
    let saved = step(&c, &s.model, &Message { tag: 6, arg: rec(vec![Value::Int(3)]), now: 0 });
    t.eq("lap_saved sets laps", &model_json(&c, &saved.model), r#"{"running":true,"started_at":1000,"banked":0,"now":3723500,"skew":0,"laps":3}"#);
    t.check("lap_saved: no effects", saved.effects.is_empty());
    let w = step(&c, &saved.model, &Message { tag: 6, arg: rec(vec![Value::Str(b"3".to_vec())]), now: 0 });
    t.check("lap_saved, mistyped record: reads 0", w.model.values()[5].clone_int() == 0);
    let w = step(&c, &saved.model, &Message { tag: 6, arg: rec(vec![]), now: 0 });
    t.check("lap_saved, empty record: reads 0", w.model.values()[5].clone_int() == 0);
    let w = step(&c, &saved.model, &Message { tag: 6, arg: err_arg(1, &[]), now: 0 });
    t.check("lap_saved, error payload: reads 0", w.model.values()[5].clone_int() == 0);
    let w = step(&c, &saved.model, &Message { tag: 6, arg: rec(vec![Value::Int(i64::MAX)]), now: 0 });
    t.check("lap_saved, huge int: clamped", w.model.values()[5].clone_int() == MAX_INT);
    let ev = step(&c, &m0, &Message { tag: 8, arg: rec(vec![Value::Int(4)]), now: 0 });
    t.check("lap_event sets laps", ev.model.values()[5].clone_int() == 4);
    t.eq("lap_event reloads the list", effects_text(&c, &ev).as_bytes(), r#"["reload","lap_list","/laps",-1,-1]"#);
    t.eq("effect_json of a reload", &effect_json(&c, ev.effects[0]), r#"["reload","lap_list","/laps",-1,-1]"#);
    t.eq("effect_json of a call has no arguments", &effect_json(&c, lap.effects[0]), r#"["call",0,null,6,7]"#);
    let rs = step(&c, &ev.model, &msg(9, 0));
    t.eq("lap_resync reloads the list", effects_text(&c, &rs).as_bytes(), r#"["reload","lap_list","/laps",-1,-1]"#);
    t.check("lap_resync keeps laps", rs.model.values()[5].clone_int() == 4);
    let slots = vec![Html::empty(), Html::element(Tag::Li, cascabel_core::Attrs::new(), Html::text(b"1"))];
    let html = render(&c, &ev.model, slots).into_bytes();
    t.check("laps: second slot gets the list", std::str::from_utf8(&html).unwrap().ends_with(r#"<span class="laps">4</span><ol id="lap_list"><li>1</li></ol></div>"#));
}

trait IntOf {
    fn clone_int(&self) -> i64;
}
impl IntOf for Value {
    fn clone_int(&self) -> i64 {
        match self {
            Value::Int(n) => *n,
            _ => -12345,
        }
    }
}

fn echo_model(c: &Checked) -> Model {
    c.model(vec![Value::Str(vec![]), Value::Str(vec![]), Value::Bool(false), Value::Bool(false), Value::Int(0),
        Value::Str(vec![]), Value::Str(vec![]), Value::Str(vec![]), Value::Int(0)]).unwrap()
}

fn smsg(tag: u32, text: &str) -> Message {
    Message { tag, arg: Arg::Str(text.as_bytes().to_vec()), now: 0 }
}

fn echo_checks(t: &mut T) {
    let c = examples::echo_form();
    t.check("echo: procs, shapes", c.procs().len() == 1 && c.procs()[0].name().as_bytes() == b"echo" && c.shapes().len() == 1);
    let m = echo_model(&c);
    let s = step(&c, &m, &smsg(0, "Ann"));
    let s = step(&c, &s.model, &smsg(1, "042"));
    let go = step(&c, &s.model, &msg(2, 0));
    t.eq("echo: valid submit calls, arguments in shape order", effects_text(&c, &go).as_bytes(), r#"["call",0,{"name":"Ann","age":42},3,4]"#);
    t.eq("echo: busy after submit", &model_json(&c, &go.model),
        r#"{"name":"Ann","age":"042","tried":true,"busy":true,"saved":0,"e_name":"","e_age":"","base":"","code":0}"#);
    let again = step(&c, &go.model, &msg(2, 0));
    t.check("echo: a busy submit is omitted", again.effects.is_empty() && again.call_args.is_empty());
    let failed = step(&c, &go.model, &Message { tag: 4, arg: err_arg(1, &[("name", "not_unique", "Taken."), ("", "check_failed", "Base."), ("name", "x", "Second.")]), now: 0 });
    t.eq("echo: failed puts the server's messages", &model_json(&c, &failed.model),
        r#"{"name":"Ann","age":"042","tried":true,"busy":false,"saved":0,"e_name":"Taken.","e_age":"","base":"Base.","code":1}"#);
    t.check("echo: the server message wins in the view", std::str::from_utf8(&render0(&c, &failed.model)).unwrap().contains(r#"<span class="error">Taken.</span>"#));
    let huge = step(&c, &go.model, &Message { tag: 4, arg: err_arg(i64::MAX, &[]), now: 0 });
    t.check("echo: err_code clamps", huge.model.values()[8].clone_int() == MAX_INT);
    let wrong = step(&c, &go.model, &Message { tag: 4, arg: rec(vec![Value::Int(1)]), now: 0 });
    t.eq("echo: failed with a record payload reads 0 and empty", &model_json(&c, &wrong.model),
        r#"{"name":"Ann","age":"042","tried":true,"busy":false,"saved":0,"e_name":"","e_age":"","base":"","code":0}"#);
    let ok = step(&c, &go.model, &Message { tag: 3, arg: rec(vec![Value::Int(7)]), now: 0 });
    t.eq("echo: ok", &model_json(&c, &ok.model),
        r#"{"name":"Ann","age":"042","tried":false,"busy":false,"saved":7,"e_name":"","e_age":"","base":"","code":0}"#);
    t.check("echo: saved is shown", std::str::from_utf8(&render0(&c, &ok.model)).unwrap().contains(r#"<span class="saved">7</span>"#));
    let ok_err = step(&c, &go.model, &Message { tag: 3, arg: err_arg(4, &[]), now: 0 });
    t.check("echo: ok with an error payload reads 0", ok_err.model.values()[4].clone_int() == 0);
    // Invalid submits: no call.
    for (age, what) in [("x", "letters"), ("151", "above"), ("-1", "below"), ("", "empty"), ("1234567890123456", "16 digits"), (" 1", "space")] {
        let s = step(&c, &ok.model, &smsg(1, age));
        let st = step(&c, &s.model, &msg(2, 0));
        t.check(&format!("echo: invalid age ({}) does not call", what), st.effects.is_empty() && !matches!(st.model.values()[3], Value::Bool(true)));
    }
    let s = step(&c, &ok.model, &smsg(1, "-0"));
    let st = step(&c, &s.model, &msg(2, 0));
    t.eq("echo: -0 is 0", effects_text(&c, &st).as_bytes(), r#"["call",0,{"name":"Ann","age":0},3,4]"#);
    let s = step(&c, &ok.model, &smsg(0, "ééééééééééé"));
    let st = step(&c, &s.model, &msg(2, 0));
    t.check("echo: 11 x 'é' is 22 bytes: no call", st.effects.is_empty());
    t.check("echo: the client message shows once tried", std::str::from_utf8(&render0(&c, &st.model)).unwrap().contains(r#"<span class="error">1 to 20 bytes</span>"#));
    let s = step(&c, &ok.model, &smsg(0, "éééééééééé"));
    let st = step(&c, &s.model, &msg(2, 0));
    t.eq("echo: 10 x 'é' is 20 bytes: calls", effects_text(&c, &st).as_bytes(), r#"["call",0,{"name":"éééééééééé","age":42},3,4]"#);
    t.check("echo: no listens", active_listens(&c, &m).is_empty());
}

fn count_shape() -> Shape {
    sh(vec![("count", int_b(0, MAX_INT))])
}

/// A builder with a record message `r` of `count_shape()`, an error message `e` and a plain `m`.
fn call_builder() -> (Builder, MsgRec, MsgErr, Msg) {
    let mut b = Builder::new(n("x"));
    let r = b.msg_rec(n("r"), &count_shape());
    let e = b.msg_err(n("e"));
    let m = b.msg(n("m"));
    (b, r, e, m)
}

fn call_checker_checks(t: &mut T) {
    let save_lap = examples::save_lap_sig();
    let laps = examples::laps_sig();
    // Ok baseline, and dedup of one signature used twice.
    let (mut b, r, e, m) = call_builder();
    let yes = b.bool(true);
    let v = b.int(1);
    let a = b.with_int(b"elapsed_ms", v);
    let fx1 = b.call(&save_lap, yes, vec![a], r, e);
    let a = b.with_int(b"elapsed_ms", v);
    let fx2 = b.call(&save_lap, yes, vec![a], r, e);
    b.on(m.tag(), vec![], vec![fx1, fx2]);
    let root = div0(&mut b);
    let c = ok_or_die(b.finish(root));
    t.check("one signature called twice: procs() once, calls() twice", c.procs().len() == 1 && c.calls().len() == 2);
    let s = step(&c, &c.model(vec![]).unwrap(), &msg(2, 0));
    t.eq("two calls fire in order", effects_text(&c, &s).as_bytes(), r#"["call",0,{"elapsed_ms":1},0,1] ["call",0,{"elapsed_ms":1},0,1]"#);

    // procs() in first-use order.
    let other = ProcSig::new(n("other"), ProcKind::Read, Shape::empty(), count_shape());
    let (mut b, r, e, m) = call_builder();
    let yes = b.bool(true);
    let v = b.int(1);
    let a = b.with_int(b"elapsed_ms", v);
    let f1 = b.call(&other, yes, vec![], r, e);
    let f2 = b.call(&save_lap, yes, vec![a], r, e);
    let f3 = b.call(&other, yes, vec![], r, e);
    b.on(m.tag(), vec![], vec![f1, f2, f3]);
    let root = div0(&mut b);
    let c = ok_or_die(b.finish(root));
    t.check("procs() in first-use order", c.procs().len() == 2 && c.procs()[0].name().as_bytes() == b"other" && c.procs()[1].name().as_bytes() == b"save_lap");
    let s = step(&c, &c.model(vec![]).unwrap(), &msg(2, 0));
    t.eq("K is the procs() index; an empty argument object", effects_text(&c, &s).as_bytes(),
        r#"["call",0,{},0,1] ["call",1,{"elapsed_ms":1},0,1] ["call",0,{},0,1]"#);

    // BadCall cases. `mk` builds one call with the given args and handles.
    fn one_call(args: &dyn Fn(&mut Builder) -> Vec<CallArg>, proc: &ProcSig) -> Result<Checked, CheckError> {
        let (mut b, r, e, m) = call_builder();
        let yes = b.bool(true);
        let a = args(&mut b);
        let fx = b.call(proc, yes, a, r, e);
        b.on(m.tag(), vec![], vec![fx]);
        let root = div0(&mut b);
        b.finish(root)
    }
    expect(t, "call: missing argument", one_call(&|_b| vec![], &save_lap), "BadCall");
    expect(t, "call: unknown argument", one_call(&|b| { let v = b.int(1); vec![b.with_int(b"elapsed_ms", v), b.with_int(b"extra", v)] }, &save_lap), "BadCall");
    expect(t, "call: argument named twice", one_call(&|b| { let v = b.int(1); vec![b.with_int(b"elapsed_ms", v), b.with_int(b"elapsed_ms", v)] }, &save_lap), "BadCall");
    expect(t, "call: argument of another type", one_call(&|b| { let v = b.str(b"1"); vec![b.with_str(b"elapsed_ms", v)] }, &save_lap), "BadCall");
    expect(t, "call: argument needing an item", one_call(&|b| { let v = b.item_int(); vec![b.with_int(b"elapsed_ms", v)] }, &save_lap), "BadCall");
    expect(t, "call: argument reading the message is fine", one_call(&|b| { let v = b.now(); vec![b.with_int(b"elapsed_ms", v)] }, &save_lap), "Ok");
    // ok of another shape.
    let (mut b, _r, e, m) = call_builder();
    let r2 = b.msg_rec(n("r2"), &sh(vec![("count", int_b(0, 10))]));
    let yes = b.bool(true);
    let v = b.int(1);
    let a = b.with_int(b"elapsed_ms", v);
    let fx = b.call(&save_lap, yes, vec![a], r2, e);
    b.on(m.tag(), vec![], vec![fx]);
    let root = div0(&mut b);
    expect(t, "call: ok of another shape", b.finish(root), "BadCall");
    // fail that is not an error message (a foreign MsgErr handle).
    let mut other_b = Builder::new(n("o"));
    let foreign_err = other_b.msg_err(n("e"));
    let mut b = Builder::new(n("x"));
    let _s = b.msg_str(n("s"));
    let r = b.msg_rec(n("r"), &count_shape());
    let m = b.msg(n("m"));
    let yes = b.bool(true);
    let v = b.int(1);
    let a = b.with_int(b"elapsed_ms", v);
    let fx = b.call(&save_lap, yes, vec![a], r, foreign_err);
    b.on(m.tag(), vec![], vec![fx]);
    let root = div0(&mut b);
    expect(t, "call: fail is not an error message", b.finish(root), "BadCall");
    // One name, two hashes.
    let changed = ProcSig::new(n("save_lap"), ProcKind::Read, save_lap.args().clone(), save_lap.result().clone());
    let (mut b, r, e, m) = call_builder();
    let yes = b.bool(true);
    let v = b.int(1);
    let a = b.with_int(b"elapsed_ms", v);
    let f1 = b.call(&save_lap, yes, vec![a], r, e);
    let a = b.with_int(b"elapsed_ms", v);
    let f2 = b.call(&changed, yes, vec![a], r, e);
    b.on(m.tag(), vec![], vec![f1, f2]);
    let root = div0(&mut b);
    expect(t, "call: one name, two hashes", b.finish(root), "BadCall");
    // when needing an item.
    let (mut b, r, e, m) = call_builder();
    let it = b.item_int();
    let z = b.int(0);
    let when = b.eq_int(it, z);
    let v = b.int(1);
    let a = b.with_int(b"elapsed_ms", v);
    let fx = b.call(&save_lap, when, vec![a], r, e);
    b.on(m.tag(), vec![], vec![fx]);
    let root = div0(&mut b);
    expect(t, "call: when needing an item", b.finish(root), "BadCall");
    // More than MAX_CALLS.
    let (mut b, r, e, m) = call_builder();
    let yes = b.bool(true);
    let v = b.int(1);
    let mut fx = Vec::new();
    for _ in 0..(MAX_CALLS + 1) {
        let a = b.with_int(b"elapsed_ms", v);
        fx.push(b.call(&save_lap, yes, vec![a], r, e));
    }
    b.on(m.tag(), vec![], fx);
    let root = div0(&mut b);
    expect(t, "call: MAX_CALLS + 1", b.finish(root), "BadCall");

    // Guarded call: false when omits the effect; a following effect keeps its place.
    let (mut b, r, e, m) = call_builder();
    let no = b.bool(false);
    let yes = b.bool(true);
    let v = b.int(9);
    let a = b.with_int(b"elapsed_ms", v);
    let f1 = b.call(&save_lap, no, vec![a], r, e);
    let w = b.int(8);
    let a = b.with_int(b"elapsed_ms", w);
    let f2 = b.call(&save_lap, yes, vec![a], r, e);
    b.on(m.tag(), vec![], vec![f1, f2]);
    let root = div0(&mut b);
    let c = ok_or_die(b.finish(root));
    let s = step(&c, &c.model(vec![]).unwrap(), &msg(2, 0));
    t.check("guarded call: false omitted, call_args follows the present calls",
        s.effects.len() == 1 && s.call_args.len() == 1 && matches!(s.call_args[0][..], [Value::Int(8)]));

    // Rec / Err reads: BadHandle for a field the shape lacks or has at another type.
    let (mut b, r, _e, _m) = call_builder();
    b.rec_int(r, b"nope");
    let root = div0(&mut b);
    expect(t, "rec_int: a field the shape lacks", b.finish(root), "BadHandle");
    let (mut b, r, _e, _m) = call_builder();
    b.rec_str(r, b"count");
    let root = div0(&mut b);
    expect(t, "rec_str: an Int field", b.finish(root), "BadHandle");
    let (mut b, r, _e, _m) = call_builder();
    b.rec_int(r, b"count");
    let root = div0(&mut b);
    expect(t, "rec_int: the right field", b.finish(root), "Ok");
    let mut other_b = Builder::new(n("o"));
    let foreign = other_b.msg_err(n("e"));
    let (mut b, _r, _e, _m) = call_builder();
    b.err_code(foreign);
    let root = div0(&mut b);
    expect(t, "err_code with a foreign handle (a record message)", b.finish(root), "BadHandle");
    // A rec read used in a view needs the message.
    let (mut b, r, _e, _m) = call_builder();
    let x = b.rec_int(r, b"count");
    let x = b.show(x);
    let tx = b.text(x);
    let root = b.el(Tag::Div, vec![], vec![tx]);
    expect(t, "rec read in the view", b.finish(root), "NeedNotMet");

    // BadEvent: a record message as a DOM event, a tick or the mount message.
    let mut other_b = Builder::new(n("o"));
    let plain = other_b.msg(n("p"));
    let (mut b, _r, _e, _m) = call_builder();
    let a = b.on_click(plain);
    let root = b.el(Tag::Button, vec![a], vec![]);
    expect(t, "on_click with a record message", b.finish(root), "BadEvent");
    let (mut b, _r, _e, _m) = call_builder();
    let yes = b.bool(true);
    b.every(100, yes, plain);
    let root = div0(&mut b);
    expect(t, "every with a record message", b.finish(root), "BadEvent");
    let (mut b, _r, _e, _m) = call_builder();
    b.on_mount(plain);
    let root = div0(&mut b);
    expect(t, "mount with a record message", b.finish(root), "BadEvent");

    // BadListen.
    let (mut b, r, _e, m) = call_builder();
    let yes = b.bool(true);
    b.listen(&laps, yes, r, Some(m));
    let root = div0(&mut b);
    let c = ok_or_die(b.finish(root));
    t.check("listen ok", c.listens().len() == 1 && c.listens()[0].resync == 2);
    let (mut b, _r, _e, _m) = call_builder();
    let r2 = b.msg_rec(n("r2"), &sh(vec![("count", int_b(0, 10))]));
    let yes = b.bool(true);
    b.listen(&laps, yes, r2, None);
    let root = div0(&mut b);
    expect(t, "listen: message of another shape", b.finish(root), "BadListen");
    let (mut b, r, _e, _m) = call_builder();
    let now = b.now();
    let z = b.int(0);
    let act = b.gt(now, z);
    b.listen(&laps, act, r, None);
    let root = div0(&mut b);
    expect(t, "listen: active reads the message", b.finish(root), "BadListen");
    let (mut b, r, _e, _m) = call_builder();
    let yes = b.bool(true);
    b.listen(&laps, yes, r, None);
    b.listen(&laps, yes, r, None);
    let root = div0(&mut b);
    expect(t, "listen: the same channel twice", b.finish(root), "BadListen");
    let laps2 = ChanSig::new(n("laps"), sh(vec![("count", int_b(0, 5))]));
    let (mut b, r, _e, _m) = call_builder();
    let r2 = b.msg_rec(n("r2"), laps2.event());
    let yes = b.bool(true);
    b.listen(&laps, yes, r, None);
    b.listen(&laps2, yes, r2, None);
    let root = div0(&mut b);
    expect(t, "listen: one name, two hashes", b.finish(root), "BadListen");
    let (mut b, r, _e, _m) = call_builder();
    let yes = b.bool(true);
    for k in 0..(MAX_LISTENS + 1) {
        b.listen(&ChanSig::new(n(&format!("c{}", k)), count_shape()), yes, r, None);
    }
    let root = div0(&mut b);
    expect(t, "listen: MAX_LISTENS + 1", b.finish(root), "BadListen");
    let mut other_b = Builder::new(n("o"));
    let _p0 = other_b.msg(n("p0"));
    let _p1 = other_b.msg(n("p1"));
    let _p2 = other_b.msg(n("p2"));
    let _p3 = other_b.msg(n("p3"));
    let foreign3 = other_b.msg(n("p4"));
    let (mut b, r, _e, _m) = call_builder();
    let s = b.msg_str(n("s"));
    let _ = s;
    let yes = b.bool(true);
    let _ = foreign3;
    let mut other_c = Builder::new(n("o"));
    let _q0 = other_c.msg(n("q0"));
    let _q1 = other_c.msg(n("q1"));
    let _q2 = other_c.msg(n("q2"));
    let q3 = other_c.msg(n("q3"));
    b.listen(&laps, yes, r, Some(q3));
    let root = div0(&mut b);
    expect(t, "listen: resync message with a payload", b.finish(root), "BadEvent");

    // Reload: the target must be a slot of this view.
    let reload_island = |slot: bool| {
        let (mut b, _r, _e, m) = call_builder();
        let href = Href::from_static(b"/frag").unwrap();
        let fx = b.reload(&n("tgt"), &href, None, Some(m.tag()));
        b.on(m.tag(), vec![], vec![fx]);
        let id = b.id(&n("tgt"));
        let inner = if slot { b.slot(Tag::Ul, vec![id]) } else { b.el(Tag::Ul, vec![id], vec![]) };
        let root = b.el(Tag::Div, vec![], vec![inner]);
        b.finish(root)
    };
    expect(t, "reload into a slot", reload_island(true), "Ok");
    expect(t, "reload into a non-slot", reload_island(false), "BadEffect");
    let (mut b, _r, _e, m) = call_builder();
    let href = Href::from_static(b"/frag").unwrap();
    let fx = b.reload(&n("nowhere"), &href, None, None);
    b.on(m.tag(), vec![], vec![fx]);
    let root = div0(&mut b);
    expect(t, "reload into an id not in the view", b.finish(root), "BadEffect");
    let c = reload_island(true).ok().unwrap();
    let s = step(&c, &c.model(vec![]).unwrap(), &msg(2, 0));
    t.eq("reload effects_json", effects_text(&c, &s).as_bytes(), r#"["reload","tgt","/frag",-1,2]"#);
}

// --- the three string operators -------------------------------------------

fn str_ops_island() -> Checked {
    let mut b = Builder::new(n("str_ops"));
    let fs_ = b.field_str(n("s"));
    let r_len = b.field_int(n("r_len"));
    let r_is = b.field_bool(n("r_is"));
    let r_to = b.field_int(n("r_to"));
    let go = b.msg(n("go"));
    let g = b.get_str(fs_);
    let l = b.utf8_len(g);
    let i = b.is_int(g);
    let v = b.to_int(g);
    let s1 = b.set_int(r_len, l);
    let s2 = b.set_bool(r_is, i);
    let s3 = b.set_int(r_to, v);
    b.on(go.tag(), vec![s1, s2, s3], vec![]);
    let root = b.el(Tag::Div, vec![], vec![]);
    ok_or_die(b.finish(root))
}

fn str_ops(c: &Checked, text: &[u8]) -> (i64, bool, i64) {
    let m = c.model(vec![Value::Str(text.to_vec()), Value::Int(0), Value::Bool(false), Value::Int(0)]).unwrap();
    let s = step(c, &m, &msg(0, 0));
    let v = s.model.values();
    (v[1].clone_int(), matches!(v[2], Value::Bool(true)), v[3].clone_int())
}

fn str_ops_checks(t: &mut T) {
    let c = str_ops_island();
    let cases: Vec<(&str, i64, bool, i64)> = vec![
        ("", 0, false, 0), ("-", 1, false, 0), ("0", 1, true, 0), ("-0", 2, true, 0), ("007", 3, true, 7),
        ("-007", 4, true, -7), ("999999999999999", 15, true, 999999999999999), ("-999999999999999", 16, true, -999999999999999),
        ("1000000000000000", 16, false, 0), ("+1", 2, false, 0), (" 1", 2, false, 0), ("1 ", 2, false, 0), ("1e3", 3, false, 0),
        ("--1", 3, false, 0), ("1-", 2, false, 0), ("é", 2, false, 0), ("€", 3, false, 0), ("😀", 4, false, 0), ("\u{FFFD}", 3, false, 0),
        ("١", 2, false, 0),
    ];
    for (s, len, is, to) in cases {
        let got = str_ops(&c, s.as_bytes());
        t.check(&format!("str ops {:?}: got {:?}", s, got), got == (len, is, to));
    }
}

fn json_str(b: &[u8]) -> String {
    let s = std::str::from_utf8(b).unwrap();
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `#str` then, per line, `JSON-string TAB utf8len TAB isint TAB toint`.
fn prim_str_cases(count: u64) {
    let c = str_ops_island();
    println!("#str utf8len isint toint");
    let edges: Vec<&str> = vec!["", "-", "-0", "0", "00", "007", "-007", "123456789012345", "1234567890123456",
        "-123456789012345", "-1234567890123456", "999999999999999", "-999999999999999", " 1", "1 ", "+1", "1e3", "0x10",
        "1.0", "--1", "١٢", "１", "a", "é", "€", "😀", "\u{FFFD}", "a😀b€é", "\u{7f}", "\u{0}", "\t", "\"\\", "\u{10FFFF}", "\u{800}", "\u{7FF}"];
    let line = |s: &[u8]| {
        let (l, i, v) = str_ops(&c, s);
        println!("{}\t{}\t{}\t{}", json_str(s), l, i, v);
    };
    for e in edges.iter() {
        line(e.as_bytes());
    }
    let pieces: [&str; 22] = ["0", "1", "2", "5", "9", "0", "7", "-", "-", "+", " ", "a", "é", "€", "😀", "\u{FFFD}", ".", "e", "١", "\u{7f}", "\u{80}", "\u{10000}"];
    let mut rng = Rng(0x2545F4914F6CDD1D);
    for _ in 0..count {
        let len = (rng.next() % 19) as usize;
        let digits_only = rng.next() % 3 == 0;
        let mut s = String::new();
        if digits_only && rng.next() % 2 == 0 {
            s.push('-');
        }
        for _ in 0..len {
            let k = if digits_only { (rng.next() % 7) as usize } else { (rng.next() % pieces.len() as u64) as usize };
            s.push_str(pieces[k]);
        }
        line(s.as_bytes());
    }
}

// --walk N: a deterministic random walk over the two new example islands with
// hostile payloads (wrong tags, mistyped and short records, error payloads with
// many issues, huge ints, odd strings). Prints every model, effect list, listen
// column and render, so a Rattle build can be compared byte for byte with the
// bounds-checked rustc proxy build of the same source.
fn random_value(rng: &mut Rng) -> Value {
    match rng.next() % 6 {
        0 => Value::Int(rng.pick()),
        1 => Value::Int(if rng.next() % 2 == 0 { i64::MAX } else { i64::MIN }),
        2 => Value::Bool(rng.next() % 2 == 0),
        3 => Value::Str(random_text(rng).into_bytes()),
        4 => Value::Ints(vec![rng.pick(), i64::MIN]),
        _ => Value::Strs(vec![random_text(rng).into_bytes()]),
    }
}

fn random_text(rng: &mut Rng) -> String {
    let pieces = ["0", "4", "2", "-", "a", "é", "😀", "<", "\"", " ", "\n", "9", "1"];
    let len = (rng.next() % 24) as usize;
    let mut s = String::new();
    for _ in 0..len {
        s.push_str(pieces[(rng.next() % pieces.len() as u64) as usize]);
    }
    s
}

fn random_arg(rng: &mut Rng) -> Arg {
    match rng.next() % 6 {
        0 => Arg::None,
        1 => Arg::Int(rng.pick()),
        2 => Arg::Str(random_text(rng).into_bytes()),
        3 => {
            let n = (rng.next() % 4) as usize;
            Arg::Rec((0..n).map(|_| random_value(rng)).collect())
        }
        4 => Arg::Rec(vec![Value::Int(rng.pick())]),
        _ => {
            let n = (rng.next() % 5) as usize;
            let fields = ["name", "age", "", "count", "x"];
            Arg::Err(ErrArg { code: rng.pick(), issues: (0..n).map(|_| IssueText {
                field: fields[(rng.next() % 5) as usize].as_bytes().to_vec(),
                code: b"c".to_vec(), message: random_text(rng).into_bytes() }).collect() })
        }
    }
}

fn walk(steps: u64) {
    let stop = Href::from_static(b"/timer/stop").unwrap();
    let laps = Href::from_static(b"/laps").unwrap();
    let islands = [examples::stopwatch_laps(&stop, &laps), examples::echo_form()];
    let mut rng = Rng(0xD1B54A32D192ED03);
    for (k, c) in islands.iter().enumerate() {
        let mut m = if k == 0 {
            c.model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0)]).unwrap()
        } else {
            echo_model(c)
        };
        for i in 0..steps {
            let tag = (rng.next() % (c.msgs().len() as u64 + 2)) as u32;
            // Mostly the payload the message expects, sometimes anything.
            let arg = if rng.next() % 3 == 0 {
                random_arg(&mut rng)
            } else {
                match c.msgs().get(tag as usize).map(|d| d.payload) {
                    Some(Payload::Str) => Arg::Str(random_text(&mut rng).into_bytes()),
                    Some(Payload::Rec(_)) => Arg::Rec(vec![Value::Int(rng.pick())]),
                    Some(Payload::Err) => random_arg(&mut rng),
                    _ => Arg::None,
                }
            };
            let s = step(c, &m, &Message { tag, arg, now: rng.pick() });
            println!("{} {} {} {} {:?}", k, i, String::from_utf8(model_json(c, &s.model)).unwrap(), effects_text(c, &s), active_listens(c, &s.model));
            if i % 16 == 0 {
                println!("{}", String::from_utf8(render(c, &s.model, vec![]).into_bytes()).unwrap());
            }
            m = s.model;
        }
    }
}

// ---------------------------------------------------------------------------
// Form controls and typed path holes (client/DESIGN.md §12)
// ---------------------------------------------------------------------------

fn strs(xs: &[&str]) -> Value {
    Value::Strs(xs.iter().map(|x| x.as_bytes().to_vec()).collect())
}

fn notes_model(c: &Checked, topic: &str, note: &str) -> Model {
    c.model(vec![
        Value::Str(topic.as_bytes().to_vec()),
        strs(&["a", "b", "x y"]),
        strs(&["Alpha", "B<&>"]),
        Value::Str(note.as_bytes().to_vec()),
        Value::Bool(false),
        Value::Str(vec![]),
    ]).unwrap()
}

fn str_msg(tag: u32, text: &str) -> Message {
    Message { tag, arg: Arg::Str(text.as_bytes().to_vec()), now: 0 }
}

fn controls_checks(t: &mut T) {
    let c = examples::topic_notes();
    let m = notes_model(&c, "b", "x<y&\"z");
    t.eq("notes render: label, select, textarea", &render0(&c, &m),
        concat!(r#"<div class="notes"><label for="topic">Topic</label><select id="topic" name="topic">"#,
            r#"<option value="a">Alpha</option><option value="b" selected>B&lt;&amp;&gt;</option>"#,
            r#"<option value="x y"></option></select><label for="note">Note</label>"#,
            r#"<textarea id="note" name="note" rows="3" required>x&lt;y&amp;"z</textarea><button type="button">Clear</button>"#,
            r#"<button type="button">Show</button><span class="status"></span><div id="live" class="live"></div></div>"#));
    let none = notes_model(&c, "zzz", "");
    let html = String::from_utf8(render0(&c, &none)).unwrap();
    t.check("no option selected when the topic matches none", !html.contains(" selected"));
    // One token per control in the view; the backends' expansion (client/DESIGN.md §12.1).
    let toks = c.tokens();
    let n_ta = toks.iter().filter(|t| matches!(t, Token::Textarea(_, _, _))).count();
    let n_sel = toks.iter().filter(|t| matches!(t, Token::Select(_, _, _, _, _, _, _))).count();
    t.check("one Textarea and one Select token, no Control in the view", n_ta == 1 && n_sel == 1
        && !toks.iter().any(|t| matches!(t, Token::Control(_, _, _))));
    let ex = c.element_tokens();
    t.check("element_tokens: 2 + 6 more tokens, no Textarea/Select left", ex.len() == toks.len() + 2 + 6
        && !ex.iter().any(|t| matches!(t, Token::Textarea(_, _, _) | Token::Select(_, _, _, _, _, _, _))));
    let mut shape_ok = false;
    for (i, t) in toks.iter().enumerate() {
        if let Token::Select(s0, n0, vs, _, _, os, label) = *t {
            let before = toks[..i].iter().filter(|t| matches!(t, Token::Textarea(_, _, _))).count() * 2;
            let j = i + before;
            shape_ok = matches!(ex[j], Token::Control(ControlTag::Select, a, b) if a == s0 && b == n0)
                && matches!(ex[j + 1], Token::Each(l, Key::Index) if l == vs)
                && matches!(ex[j + 2], Token::Control(ControlTag::Option, a, 2) if a == os)
                && matches!(ex[j + 3], Token::Text(x) if x == label)
                && matches!(ex[j + 4], Token::Close) && matches!(ex[j + 5], Token::EndEach) && matches!(ex[j + 6], Token::Close);
        }
    }
    t.check("element_tokens: a Select expands to its option run", shape_ok);
    // typed: the note and the error.
    let s = step(&c, &none, &str_msg(1, ""));
    let html = String::from_utf8(render0(&c, &s.model)).unwrap();
    t.check("empty note after typing shows the error", html.contains(r#"<span class="error" role="alert">Write a note</span>"#));
    let s = step(&c, &none, &str_msg(1, "hi"));
    t.check("note after typing", matches!(&s.model.values()[3], Value::Str(v) if v.as_slice() == b"hi"));
    let s = step(&c, &s.model, &Message { tag: 5, arg: Arg::None, now: 0 });
    t.check("clear empties the note and tried", matches!(&s.model.values()[3], Value::Str(v) if v.is_empty()) && matches!(&s.model.values()[4], Value::Bool(false)));
    // pick: the topic, and a reload of its own live path.
    let s = step(&c, &m, &str_msg(0, "x y"));
    let ej = effects_json_at(&c, &m, &str_msg(0, "x y"), &s);
    t.check("pick: one effect", ej.len() == 1);
    t.eq("pick: reload of the picked topic, encoded", &ej[0], r#"["reload","live","/topics/x%20y/live",3,4]"#);
    let bad = ["", ".", "..", "a/b", "a\\b"];
    for b in bad.iter() {
        let msg = str_msg(0, b);
        let s = step(&c, &m, &msg);
        let ej = effects_json_at(&c, &m, &msg, &s);
        t.eq(&format!("pick {:?}: no path", b), &ej[0], r#"["reload","live",null,3,4]"#);
    }
    let msg = str_msg(0, "é?#%&");
    let s = step(&c, &m, &msg);
    let ej = effects_json_at(&c, &m, &msg, &s);
    t.eq("pick: every reserved byte encoded", &ej[0], r#"["reload","live","/topics/%C3%A9%3F%23%25%26/live",3,4]"#);
    // show: the model's topic.
    let msg = Message { tag: 2, arg: Arg::None, now: 0 };
    let s = step(&c, &m, &msg);
    let ej = effects_json_at(&c, &m, &msg, &s);
    t.eq("show: reload of the model's topic", &ej[0], r#"["reload","live","/topics/b/live",3,4]"#);
    t.eq("effect_json of ReloadAt has no path", &effects_json(&c, &s)[0], r#"["reload","live",null,3,4]"#);
    t.check("holes: one per reload, text", c.holes().len() == 2 && c.holes().iter().all(|h| h.is_text()));

    // Refusals (BadView unless said).
    let live = TextPath::from_pattern(b"/t/{x}").unwrap();
    // attr(For) and attr_dyn(For) are refused.
    let mut b = Builder::new(n("x"));
    let a = b.attr(AttrName::For, b"q");
    let v = b.el(Tag::Label, vec![a], vec![]);
    let r = b.finish(b_div(&mut Builder::new(n("y")), v));
    expect(t, "attr(For) refused", r, "BadView");
    let mut b = Builder::new(n("x"));
    let e = b.str(b"q");
    let a = b.attr_dyn(AttrName::For, e);
    let v = b.el(Tag::Label, vec![a], vec![]);
    expect(t, "attr_dyn(For) refused", b.finish(v), "BadView");
    // label_for on a div.
    let mut b = Builder::new(n("x"));
    let a = b.label_for(&n("q"));
    let i = b.id(&n("q"));
    let inp = b.void(VoidTag::Input, vec![i]);
    let l = b.el(Tag::Div, vec![a], vec![]);
    let v = b.el(Tag::Div, vec![], vec![l, inp]);
    expect(t, "label_for on a div", b.finish(v), "BadView");
    // label_for naming an id that is not in the view.
    let mut b = Builder::new(n("x"));
    let a = b.label_for(&n("q"));
    let l = b.el(Tag::Label, vec![a], vec![]);
    let v = b.el(Tag::Div, vec![], vec![l]);
    expect(t, "label_for of a missing id", b.finish(v), "BadView");
    // label_for naming an id on a non-control.
    let mut b = Builder::new(n("x"));
    let a = b.label_for(&n("q"));
    let l = b.el(Tag::Label, vec![a], vec![]);
    let i = b.id(&n("q"));
    let d = b.el(Tag::Div, vec![i], vec![]);
    let v = b.el(Tag::Div, vec![], vec![l, d]);
    expect(t, "label_for of a div's id", b.finish(v), "BadView");
    // label_for naming an input: fine.
    let mut b = Builder::new(n("x"));
    let a = b.label_for(&n("q"));
    let l = b.el(Tag::Label, vec![a], vec![]);
    let i = b.id(&n("q"));
    let inp = b.void(VoidTag::Input, vec![i]);
    let v = b.el(Tag::Div, vec![], vec![l, inp]);
    expect(t, "label_for of an input", b.finish(v), "Ok");
    // a Value attribute on a textarea or a select.
    let mut b = Builder::new(n("x"));
    let e = b.str(b"v");
    let a = b.attr_dyn(AttrName::Value, e);
    let ta = b.textarea(vec![a], e);
    let v = b.el(Tag::Div, vec![], vec![ta]);
    expect(t, "Value attribute on a textarea", b.finish(v), "BadView");
    let mut b = Builder::new(n("x"));
    let e = b.str(b"v");
    let l = b.empty_strs();
    let a = b.attr(AttrName::Value, b"v");
    let sel = b.select(vec![a], l, l, e);
    let v = b.el(Tag::Div, vec![], vec![sel]);
    expect(t, "Value attribute on a select", b.finish(v), "BadView");
    // a select inside an each (a nested Each).
    let mut b = Builder::new(n("x"));
    let l = b.empty_strs();
    let e = b.str(b"");
    let sel = b.select(vec![], l, l, e);
    let li = b.el(Tag::Li, vec![], vec![sel]);
    let each = b.each_str(l, Key::Index, li);
    let v = b.el(Tag::Ul, vec![], vec![each]);
    expect(t, "select inside an each", b.finish(v), "BadView");
    // a textarea whose value is not a string.
    let mut b = Builder::new(n("x"));
    let l = b.empty_strs();
    let e = b.str(b"");
    let sel = b.select(vec![], l, l, e);
    let ok = b.el(Tag::Div, vec![], vec![sel]);
    expect(t, "empty select checks", b.finish(ok), "Ok");
    // the textarea in an each body, reading the item: fine.
    let mut b = Builder::new(n("x"));
    let l = b.empty_strs();
    let it = b.item_str();
    let ta = b.textarea(vec![], it);
    let each = b.each_str(l, Key::Index, ta);
    let v = b.el(Tag::Div, vec![], vec![each]);
    expect(t, "textarea as an each body", b.finish(v), "Ok");
    // reload_text: a target that is not a slot.
    let mut b = Builder::new(n("x"));
    let m0 = b.msg(n("go"));
    let e = b.str(b"a");
    let eff = b.reload_text(&n("q"), &live, e, None, None);
    b.on(m0.tag(), vec![], vec![eff]);
    let i = b.id(&n("q"));
    let v = b.el(Tag::Div, vec![i], vec![]);
    expect(t, "reload_text into a non-slot", b.finish(v), "BadEffect");
    // reload_text: a value read from an Each item (needs more than the message).
    let mut b = Builder::new(n("x"));
    let m0 = b.msg(n("go"));
    let it = b.item_str();
    let eff = b.reload_text(&n("q"), &live, it, None, None);
    b.on(m0.tag(), vec![], vec![eff]);
    let i = b.id(&n("q"));
    let sl = b.slot(Tag::Div, vec![i]);
    let v = b.el(Tag::Div, vec![], vec![sl]);
    expect(t, "reload_text of an item", b.finish(v), "BadEffect");
    // reload_text: the message argument is fine.
    let mut b = Builder::new(n("x"));
    let m0 = b.msg_str(n("go"));
    let a = b.arg_str(m0);
    let eff = b.reload_text(&n("q"), &live, a, None, None);
    b.on(m0.tag(), vec![], vec![eff]);
    let i = b.id(&n("q"));
    let sl = b.slot(Tag::Div, vec![i]);
    let v = b.el(Tag::Div, vec![], vec![sl]);
    expect(t, "reload_text of the argument", b.finish(v), "Ok");
}

fn b_div(_b: &mut Builder, v: View) -> View {
    v
}

fn href_text(h: Option<Href>) -> String {
    match h {
        Some(h) => String::from_utf8_lossy(h.as_bytes()).to_string(),
        None => "none".to_string(),
    }
}

fn hole_checks(t: &mut T) {
    let day = IntPath::from_pattern(b"/day/{d}/live").unwrap();
    let h = day.hole();
    t.check("int hole 42", href_text(fill(h, &Value::Int(42))) == "/day/42/live");
    t.check("int hole 0", href_text(fill(h, &Value::Int(0))) == "/day/0/live");
    t.check("int hole -1: none", href_text(fill(h, &Value::Int(-1))) == "none");
    t.check("int hole MAX_INT", href_text(fill(h, &Value::Int(MAX_INT))) == "/day/9007199254740991/live");
    t.check("int hole refuses a Str", href_text(fill(h, &Value::Str(b"4".to_vec()))) == "none");
    let root = TextPath::from_pattern(b"/{x}").unwrap();
    t.check("root text hole", href_text(fill(root.hole(), &Value::Str(b"v".to_vec()))) == "/v");
    t.check("text hole refuses an Int", href_text(fill(root.hole(), &Value::Int(1))) == "none");
    let deep = TextPath::from_pattern(b"/a/b/{x}/c/d").unwrap();
    t.check("literals around the hole", href_text(fill(deep.hole(), &Value::Str(b"~-._".to_vec()))) == "/a/b/~-._/c/d");
    t.check("before/after kept", deep.hole().before().len() == 2 && deep.hole().after().len() == 2);
    for bad in [&b""[..], b"/", b"a", b"/a", b"a/{x}", b"/a/{x}/{y}", b"/a b/{x}", b"/{}", b"/{x", b"/{x}/", b"//{x}", b"/../{x}", b"/{x}/.", b"/{a{b}"].iter() {
        t.check(&format!("pattern {:?} refused", String::from_utf8_lossy(bad)), IntPath::from_pattern(bad).is_none() && TextPath::from_pattern(bad).is_none());
    }
}
