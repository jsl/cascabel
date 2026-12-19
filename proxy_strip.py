# Turns a plain-Rattle file into Rust for a rustc proxy check (check-with-rustc.sh):
# ghost fields and Rattle-only attributes. Not part of the deliverable build.
import re, sys
out = []
for line in open(sys.argv[1]):
    s = line.strip()
    if s.startswith(("ensures", "requires")) or s.startswith("#[total]") or s.startswith("#![targets") or s.startswith("ghost "):
        continue
    line = line.replace("#[derive(Drop, Clone)]", "#[derive(Clone)]").replace("#[derive(Drop)]", "")
    out.append(line)
open(sys.argv[2], "w").write("".join(out))
