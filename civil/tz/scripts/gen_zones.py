#!/usr/bin/env python3
"""Generates civil/tz/src/data.rt: a compact table of zone rules, from compiled IANA tzdata.

Source: the TZif files that `zic` builds from the IANA tz database (https://www.iana.org/time-zones).
By default this reads the host's /usr/share/zoneinfo (Ubuntu's tzdata package, which is zic's
output for the IANA release named in its tzdata.zi). To regenerate from an IANA release directly:

    curl -LO https://data.iana.org/time-zones/releases/tzdata2026f.tar.gz   # check its .asc signature
    mkdir tzdata && tar -xzf tzdata2026f.tar.gz -C tzdata
    zic -b fat -d zoneinfo tzdata/africa tzdata/antarctica tzdata/asia tzdata/australasia \
        tzdata/europe tzdata/northamerica tzdata/southamerica tzdata/etcetera tzdata/backward
    cp tzdata/version zoneinfo/ 2>/dev/null; python3 civil/tz/scripts/gen_zones.py --zoneinfo zoneinfo --version 2026f

For each zone it keeps the transitions that the zone's final POSIX rule (the TZif footer) does not
reproduce, plus that rule, and checks the result: every dropped transition must be what the rule
gives, and the rule must agree with the last kept period between that transition and the next.
The SHA-256 of every TZif file read is written into data.rt, so a review sees exactly what went in.
"""
import argparse, hashlib, os, re, struct, sys

ZONES = [
    "UTC",
    "America/New_York", "America/Chicago", "America/Denver", "America/Phoenix", "America/Los_Angeles",
    "America/Guayaquil", "America/Sao_Paulo",
    "Europe/London", "Europe/Paris", "Europe/Madrid", "Europe/Berlin",
    "Asia/Kolkata", "Australia/Sydney",
]
EPOCH = 62135596800  # seconds from 0001-01-01T00:00:00Z to 1970-01-01T00:00:00Z
MAX_SECOND = 315537897599
BIAS = 86400


def read_tzif(path):
    data = open(path, "rb").read()
    if data[:4] != b"TZif" or data[4] < ord("2"):
        sys.exit(f"{path}: not TZif version 2 or later")

    def header(off):
        cnt = struct.unpack(">6l", data[off + 20: off + 44])
        return cnt  # isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt

    isut, isstd, leap, timecnt, typecnt, charcnt = header(0)
    v1 = 44 + timecnt * 5 + typecnt * 6 + charcnt + leap * 8 + isstd + isut
    isut, isstd, leap, timecnt, typecnt, charcnt = header(v1)
    if leap:
        sys.exit(f"{path}: has leap seconds ('right/' zones are not supported)")
    p = v1 + 44
    times = list(struct.unpack(f">{timecnt}q", data[p: p + 8 * timecnt])); p += 8 * timecnt
    idx = list(data[p: p + timecnt]); p += timecnt
    types = []
    for i in range(typecnt):
        off, dst, ai = struct.unpack(">lBB", data[p: p + 6]); p += 6
        types.append((off, dst, ai))
    chars = data[p: p + charcnt]; p += charcnt
    p += isstd + isut
    footer = data[p:].split(b"\n")[1].decode()

    def abbr(ai):
        return chars[ai: chars.index(b"\0", ai)].decode()

    periods = [(off, bool(dst), abbr(ai)) for off, dst, ai in types]
    trans = [(t, periods[i]) for t, i in zip(times, idx)]
    # The period before the first transition: the first non-DST type (RFC 8536 3.2), or type 0.
    initial = periods[0]
    return trans, initial, footer, hashlib.sha256(data).hexdigest()


def parse_posix(tz):
    """A POSIX TZ string as (std, dst_or_None, start, end); offsets east of UTC in seconds."""
    m = re.fullmatch(r"(<[^>]+>|[A-Za-z]+)([+-]?[\d:]+)(?:(<[^>]+>|[A-Za-z]+)([+-]?[\d:]+)?(?:,(.*),(.*))?)?", tz)
    if not m:
        sys.exit(f"cannot parse TZ string {tz!r}")

    def name(s):
        return s.strip("<>")

    def secs(s):
        sign = -1 if s.startswith("-") else 1
        parts = [int(x) for x in s.lstrip("+-").split(":")]
        while len(parts) < 3:
            parts.append(0)
        return sign * (parts[0] * 3600 + parts[1] * 60 + parts[2])

    std = (-secs(m.group(2)), False, name(m.group(1)))
    if not m.group(3):
        return std, None, None, None
    dst_off = -secs(m.group(4)) if m.group(4) else std[0] + 3600
    dst = (dst_off, True, name(m.group(3)))

    def rule(s):
        mm = re.fullmatch(r"M(\d+)\.(\d)\.(\d)(?:/([+-]?[\d:]+))?", s)
        if not mm:
            sys.exit(f"only Mm.w.d rules are supported, not {s!r}")
        t = secs(mm.group(4)) if mm.group(4) else 7200
        if t < 0 or t >= 7 * 86400:
            sys.exit(f"rule time out of range in {s!r}")
        return (int(mm.group(1)), int(mm.group(2)), int(mm.group(3)), t)

    return std, dst, rule(m.group(5)), rule(m.group(6))


def days_from_civil(y, m, d):  # day 0 = 0001-01-01, as in cascabel_civil
    import datetime
    return datetime.date(y, m, d).toordinal() - 1


def rule_day(year, rule):
    import calendar
    month, week, wd, _ = rule
    first = days_from_civil(year, month, 1)
    first_wd = (first + 1) % 7          # 0 = Sunday (day 0 was a Monday)
    day = first + (wd - first_wd) % 7 + 7 * (week - 1)
    last = first + calendar.monthrange(year, month)[1] - 1
    while day > last:
        day -= 7
    return day


def rule_period(std, dst, start, end, t):
    """The period at t (seconds since 0001-01-01Z) under the rule, as the Rattle code computes it."""
    if dst is None:
        return std
    local_day = (t + std[0]) // 86400
    import datetime
    year = datetime.date.fromordinal(min(local_day, 3652058) + 1).year
    s = rule_day(year, start) * 86400 + start[3] - std[0]
    e = rule_day(year, end) * 86400 + end[3] - dst[0]
    if s < e:
        return dst if s <= t < e else std
    return std if e <= t < s else dst


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--zoneinfo", default="/usr/share/zoneinfo")
    ap.add_argument("--version", default=None)
    ap.add_argument("--out", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src", "data.rt"))
    a = ap.parse_args()
    version = a.version
    if version is None:
        with open(os.path.join(a.zoneinfo, "tzdata.zi")) as f:
            version = f.readline().split()[-1]
    out = []
    out.append("// GENERATED by civil/tz/scripts/gen_zones.py from IANA tzdata %s (TZif files in %s)." % (version, a.zoneinfo))
    out.append("// Do not edit: regenerate (see the script's header). Offsets are seconds east of UTC plus 86400;")
    out.append("// instants are seconds since 0001-01-01T00:00:00Z.")
    out.append("")
    out.append("use crate::zone::{Period, Rule, RuleDay, Transition, Zone};")
    out.append("")
    out.append('/// The IANA tz database release these tables come from.')
    out.append('pub const TZDATA_VERSION: &str = "%s";' % version)
    out.append("")
    names = []
    total = 0
    for zname in ZONES:
        trans, initial, footer, digest = read_tzif(os.path.join(a.zoneinfo, zname))
        std, dst, start, end = parse_posix(footer)
        # Keep the transitions up to the last one the rule does not reproduce; from the last kept
        # transition on, the rule alone decides.
        trans = [(t + EPOCH, p) for t, p in trans if t + EPOCH >= 0 and t + EPOCH <= MAX_SECOND]

        def rule_agrees_from(k):
            # The rule gives transition k-1's period on [t_{k-1}, t_k) and reproduces every later one.
            if k == 0:
                return False
            lo = trans[k - 1][0]
            if rule_period(std, dst, start, end, lo) != trans[k - 1][1]:
                return False
            hi = trans[k][0] if k < len(trans) else lo + 1
            for probe in list(range(lo, hi, 3600)) + [hi - 1]:
                if rule_period(std, dst, start, end, probe) != trans[k - 1][1]:
                    return False
            for i in range(k, len(trans)):
                if rule_period(std, dst, start, end, trans[i][0]) != trans[i][1]:
                    return False
                if rule_period(std, dst, start, end, trans[i][0] - 1) != trans[i - 1][1]:
                    return False
            return True

        k = len(trans)
        if trans and rule_agrees_from(k):
            while k > 1 and rule_agrees_from(k - 1):
                k -= 1
        kept = trans[:k]
        if not trans:
            assert rule_period(std, dst, start, end, 0) == initial, zname
        for (t1, _), (t2, _) in zip(kept, kept[1:]):
            assert t1 < t2, zname
        for off, _, _ in [initial] + [p for _, p in kept] + [std] + ([dst] if dst else []):
            assert -86400 < off < 86400, zname
        ident = re.sub(r"[^A-Z0-9]", "_", zname.upper())
        total += len(kept)

        def period(p):
            return 'Period { biased: %d, dst: %s, abbr: "%s" }' % (p[0] + BIAS, "true" if p[1] else "false", p[2])

        out.append("// %s: TZif SHA-256 %s; footer \"%s\"; %d of %d transitions kept." % (zname, digest, footer, len(kept), len(trans)))
        out.append("static %s_T: [Transition; %d] = [" % (ident, len(kept)))
        for t, p in kept:
            out.append("    Transition { at: %d, period: %s }," % (t, period(p)))
        out.append("];")
        if dst is None:
            rule = "None"
        else:
            def rd(r):
                return "RuleDay { month: %d, week: %d, weekday: %d, time: %d }" % r
            rule = "Some(Rule { std: %s, dst: %s, start: %s, end: %s })" % (period(std), period(dst), rd(start), rd(end))
        last = kept[-1][1] if kept else initial
        if dst is None:
            assert last == std, (zname, last, std)
        out.append("pub static %s: Zone = Zone {" % ident)
        out.append('    name: "%s",' % zname)
        out.append("    initial: %s," % period(initial))
        out.append("    transitions: &%s_T," % ident)
        out.append('    rule: %s,' % rule)
        out.append('    rule_text: "%s",' % footer)
        out.append("};")
        out.append("")
        names.append((zname, ident))
    out.append("/// The names of every vendored zone, in the order above.")
    out.append("pub const ZONE_NAMES: [&str; %d] = [%s];" % (len(names), ", ".join('"%s"' % n for n, _ in names)))
    out.append("")
    out.append("/// The vendored zone with this IANA name.")
    out.append("#[total]")
    out.append("pub fn zone_named(name: &str) -> Option<&'static Zone> {")
    out.append("    match name {")
    for n, i in names:
        out.append('        "%s" => Some(&%s),' % (n, i))
    out.append("        _ => None,")
    out.append("    }")
    out.append("}")
    open(a.out, "w").write("\n".join(out) + "\n")
    print(f"wrote {a.out}: {len(names)} zones, {total} transitions, tzdata {version}")


if __name__ == "__main__":
    main()
