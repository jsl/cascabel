#!/usr/bin/env python3
"""Writes the independent reference that civil_check compares against: Python's datetime,
calendar and zoneinfo (CPython's own code, and the host's compiled tzdata), never civil's.

    python3 -I civil/tests/reference.py OUT_FILE [SEED]

Line kinds (space separated):
  D day year month day weekday(Mon=0) iso_year iso_week iso_weekday
  M day n year month day        add_months; 'none' fields when out of range
  S day n year month day        sub_months
  Z zone unix offset_east dst abbr
  L zone Y M D h m s kind unix_a unix_b      kind: single (a=b) | ambiguous | skipped
  R text unix nanos              RFC 3339 text and the instant it names
  F unix nanos text              the canonical RFC 3339 UTC text of an instant
"""
import calendar, datetime as dt, random, sys
from zoneinfo import ZoneInfo

ZONES = ["UTC", "America/New_York", "America/Chicago", "America/Denver", "America/Phoenix",
         "America/Los_Angeles", "America/Guayaquil", "America/Sao_Paulo", "Europe/London",
         "Europe/Paris", "Europe/Madrid", "Europe/Berlin", "Asia/Kolkata", "Australia/Sydney"]
UTC = dt.timezone.utc
out = open(sys.argv[1], "w")
rnd = random.Random(int(sys.argv[2]) if len(sys.argv) > 2 else 20261218)
MAXDAY = 3652058


def day_line(n):
    d = dt.date.fromordinal(n + 1)
    iy, iw, idw = d.isocalendar()
    out.write(f"D {n} {d.year} {d.month} {d.day} {d.weekday()} {iy} {iw} {idw}\n")


days = list(range(0, 800)) + list(range(MAXDAY - 800, MAXDAY + 1)) + [rnd.randrange(MAXDAY + 1) for _ in range(60000)]
for y in list(range(1, 60)) + list(range(1580, 1620)) + list(range(1890, 2110)) + list(range(9940, 10000)):
    for m, dd in ((1, 1), (1, 4), (2, 28), (2, 29), (3, 1), (12, 28), (12, 29), (12, 31)):
        try:
            days.append(dt.date(y, m, dd).toordinal() - 1)
        except ValueError:
            pass
for n in days:
    day_line(n)


def months(n, k, sign):
    d = dt.date.fromordinal(n + 1)
    idx = d.year * 12 + d.month - 1 + sign * k
    y, m = divmod(idx, 12)
    m += 1
    if y < 1 or y > 9999:
        return "none none none"
    return f"{y} {m} {min(d.day, calendar.monthrange(y, m)[1])}"


for _ in range(40000):
    n = rnd.randrange(MAXDAY + 1)
    k = rnd.choice([0, 1, 2, 11, 12, 13, 24, 59, 120, 1200, rnd.randrange(130000)])
    out.write(f"M {n} {k} {months(n, k, 1)}\n")
    out.write(f"S {n} {k} {months(n, k, -1)}\n")
for n in [dt.date(2024, 1, 31).toordinal() - 1, dt.date(2023, 1, 31).toordinal() - 1, dt.date(9999, 12, 31).toordinal() - 1, 0]:
    for k in (1, 13, 1, 119999, 120000):
        out.write(f"M {n} {k} {months(n, k, 1)}\n")
        out.write(f"S {n} {k} {months(n, k, -1)}\n")


def unix(d):  # aware datetime -> unix seconds
    return calendar.timegm(d.astimezone(UTC).timetuple())


def transitions(z):
    """Python's own transitions of z in 1850..2150, found by scanning and bisecting."""
    found = []
    t = unix(dt.datetime(1850, 1, 1, tzinfo=UTC))
    end = unix(dt.datetime(2150, 1, 1, tzinfo=UTC))
    def key(s):
        x = dt.datetime.fromtimestamp(s, z)
        return (x.utcoffset(), x.dst(), x.tzname())
    prev = key(t)
    step = 86400 * 3
    while t < end:
        k = key(t + step)
        if k != prev:
            lo, hi = t, t + step
            while hi - lo > 1:
                mid = (lo + hi) // 2
                if key(mid) == prev:
                    lo = mid
                else:
                    hi = mid
            found.append(hi)
            prev = key(hi)
            t = hi
        else:
            t += step
    return found


for name in ZONES:
    z = ZoneInfo(name)
    ts = transitions(z)
    probes = set()
    for t in ts:
        probes.update((t - 1, t, t + 1))
    lo = unix(dt.datetime(1, 1, 2, tzinfo=UTC))
    hi = unix(dt.datetime(9999, 12, 30, tzinfo=UTC))
    for _ in range(4000):
        probes.add(rnd.randrange(lo, hi))
    for _ in range(6000):
        probes.add(rnd.randrange(unix(dt.datetime(1850, 1, 1, tzinfo=UTC)), unix(dt.datetime(2200, 1, 1, tzinfo=UTC))))
    for s in sorted(probes):
        x = dt.datetime.fromtimestamp(s, z)
        dst = x.dst()
        out.write(f"Z {name} {s} {int(x.utcoffset().total_seconds())} {1 if dst and dst.total_seconds() != 0 else 0} {x.tzname()}\n")
    # Local readings around each transition and at random.
    locals_ = set()
    for t in ts:
        before = dt.datetime.fromtimestamp(t - 1, z).replace(tzinfo=None)
        for minutes in range(-90, 91, 15):
            locals_.add(before + dt.timedelta(minutes=minutes))
        locals_.add(before + dt.timedelta(seconds=1))
    for _ in range(3000):
        locals_.add(dt.datetime(rnd.randrange(1850, 2200), rnd.randrange(1, 13), rnd.randrange(1, 29),
                                rnd.randrange(24), rnd.randrange(60), rnd.randrange(60)))
    for L in sorted(locals_):
        if L.year < 2 or L.year > 9998:
            continue
        cands = []
        for fold in (0, 1):
            s = unix(L.replace(tzinfo=z, fold=fold))
            cands.append(s)
        ok = [s for s in cands if dt.datetime.fromtimestamp(s, z).replace(tzinfo=None) == L]
        if len(set(ok)) == 2:
            kind, a, b = "ambiguous", min(ok), max(ok)
        elif len(ok) >= 1:
            kind, a, b = "single", ok[0], ok[0]
        else:
            kind, a, b = "skipped", min(cands), max(cands)
        out.write(f"L {name} {L.year} {L.month} {L.day} {L.hour} {L.minute} {L.second} {kind} {a} {b}\n")

# RFC 3339 texts with random offsets and fractions, and canonical UTC texts.
for _ in range(30000):
    y = rnd.choice([rnd.randrange(1, 10000), rnd.randrange(1900, 2100)])
    m = rnd.randrange(1, 13)
    d = rnd.randrange(1, calendar.monthrange(y, m)[1] + 1)
    hh, mm, ss = rnd.randrange(24), rnd.randrange(60), rnd.randrange(60)
    digits = rnd.choice([0, 0, 1, 3, 6, 9, rnd.randrange(1, 10)])
    frac = "".join(str(rnd.randrange(10)) for _ in range(digits))
    nanos = int((frac + "000000000")[:9]) if digits else 0
    if rnd.random() < 0.3:
        zone, off = rnd.choice(["Z", "z"]), 0
    else:
        oh, om = rnd.randrange(24), rnd.choice([0, 15, 30, 45, rnd.randrange(60)])
        sign = rnd.choice("+-")
        zone = f"{sign}{oh:02}:{om:02}"
        off = (oh * 3600 + om * 60) * (1 if sign == "+" else -1)
    sep = rnd.choice("TTTt")
    text = f"{y:04}-{m:02}-{d:02}{sep}{hh:02}:{mm:02}:{ss:02}" + (("." + frac) if digits else "") + zone
    local = calendar.timegm((y, m, d, hh, mm, ss, 0, 0, 0))
    s = local - off
    lo = calendar.timegm((1, 1, 1, 0, 0, 0, 0, 0, 0))
    hi = calendar.timegm((9999, 12, 31, 23, 59, 59, 0, 0, 0))
    if lo <= s <= hi:
        out.write(f"R {text} {s} {nanos}\n")
    s = rnd.randrange(lo, hi + 1)
    nanos = rnd.choice([0, 0, rnd.randrange(10 ** 9), 1, 999999999, 500000000])
    x = dt.datetime(1, 1, 1, tzinfo=UTC) + dt.timedelta(seconds=s - lo)
    text = x.strftime("%Y-%m-%dT%H:%M:%S").rjust(19, "0")
    text = f"{x.year:04}" + text[-15:] + (f".{nanos:09}" if nanos else "") + "Z"
    out.write(f"F {s} {nanos} {text}\n")
out.close()
