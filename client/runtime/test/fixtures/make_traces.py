# python3 test/fixtures/make_traces.py test/fixtures
# Writes the hand-computed traces for test/fixtures/ask.js and stopwatch_laps.js.
# Expected values are computed here in Python, independently of runtime.js.
import json, sys
out = sys.argv[1]
def esc_t(s): return s.replace("&","&amp;").replace("<","&lt;").replace(">","&gt;")
def esc_a(s): return esc_t(s).replace('"',"&quot;").replace("'","&#39;")
def u8(s): return len(s.encode("utf-8"))
def ask_html(m):
    err = '<span class="err">%s</span>' % esc_t(m["err"])
    return ('<div class="ask"><input type="text" value="%s"><span class="bytes">%d</span><button>Send</button>'
            '<span class="n">%d</span>%s<div id="out"></div></div>') % (esc_a(m["text"]), u8(m["text"]), m["n"], err)
def st(msg, m, eff, listens): return {"msg": msg, "model": dict(m), "effects": eff, "listens": listens}
steps = []
m = {"text": "", "n": 0, "err": "", "live": False}
steps.append(st(None, m, [], [False]))
def go(tag, arg, eff=[], **upd):
    m.update(upd); steps.append(st({"tag": tag, "arg": arg, "now": 0}, m, eff, [m["live"]]))
go(0, "12", text="12")
go(1, None, [["call", 0, {"n": 12, "s": "12"}, 2, 3]])
go(0, "-000000000000042", text="-000000000000042")            # 15 digits: IsInt, ToInt = -42
go(1, None, [["call", 0, {"n": -42, "s": "-000000000000042"}, 2, 3]])
go(0, "1234567890123456", text="1234567890123456")              # 16 digits: not IsInt
go(1, None, [])                                                  # guard false: the null is dropped
go(0, "x\ud800\u00e9\U0001F600", text="x\ufffd\u00e9\U0001F600")  # lone surrogate replaced at entry
go(1, None, [])
go(2, {"count": 7}, n=7)
go(3, {"e": 1, "i": [["n", "too_large", "Too large."], ["", "x", "base"]]}, err="1:Too large.")
go(3, {"e": 5, "i": []}, err="5:")
go(2, {"count": 1.5}, n=0)                                       # total read: not a safe integer -> 0
go(2, {"constructor": 9}, n=0)                                   # missing field -> 0
go(4, None, live=True)
go(5, {"count": 3}, [["reload", "out", "/out", -1, 3]], n=3)
go(4, None, live=False)
for s in steps:
    s["html"] = ask_html(s["model"]); s["subs"] = []
json.dump({"island": "ask", "steps": steps}, open(out + "/ask.trace.json", "w"), ensure_ascii=True, indent=0)

def pad2(a): return ("-" + pad2(-a)) if a < 0 else ("0%d" % a if a < 10 else str(a))
def sw_html(m):
    run = max(0, m["now"] - m["started_at"]) if m["running"] else 0
    el = m["banked"] + run; secs = el // 1000
    clock = "%s:%s:%s" % (pad2(secs // 3600), pad2((secs // 60) % 60), pad2(secs % 60))
    r = m["running"]
    return ('<div class="stopwatch"><span class="elapsed" role="timer">%s</span><button%s>Start</button><button%s>Stop</button>'
            '<button%s>Reset</button><form id="save" method="post" action="/timer/stop"><input type="hidden" name="elapsed_ms" value="%d"></form>'
            '<ul id="entries" class="entries"></ul><button>Lap</button><span class="laps">%d</span><ol id="lap_list"></ol></div>') % (
        clock, " hidden" if r else "", "" if r else " hidden", " disabled" if r else "", el, m["laps"])
steps = []
m = {"running": False, "started_at": 0, "banked": 0, "now": 0, "skew": 0, "laps": 0}
def sw(tag, arg, at, eff=[], **upd):
    m.update(upd); steps.append({"msg": None if tag is None else {"tag": tag, "arg": arg, "now": at}, "model": dict(m), "effects": eff})
sw(None, None, 0)
sw(0, None, 5000, skew=5000)
sw(2, None, 6000, running=True, started_at=1000, now=1000)
sw(1, None, 7500, now=2500)
sw(5, None, 9000, [["call", 0, {"elapsed_ms": 1500}, 6, 7]])     # lap: elapsed from the model (now - started_at)
sw(6, {"count": 1}, 9100, laps=1)
sw(7, {"e": 5, "i": []}, 9200)                                    # lap_failed: no change
sw(8, {"count": 3}, 9300, [["reload", "lap_list", "/laps", -1, -1]], laps=3)
sw(9, None, 9400, [["reload", "lap_list", "/laps", -1, -1]])
sw(6, {"count": -1}, 9500, laps=-1)                               # fint does not bound (dec does): -1 is read as -1
sw(3, None, 10000, [["refresh", "save", "entries", -1, -1]], running=False, banked=4000, now=5000)
for s in steps:
    s["html"] = sw_html(s["model"]); s["subs"] = [s["model"]["running"]]; s["listens"] = [True]
json.dump({"island": "stopwatch", "steps": steps}, open(out + "/stopwatch_laps.trace.json", "w"), ensure_ascii=True, indent=0)
