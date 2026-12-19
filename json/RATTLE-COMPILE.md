# cascabel_json under the real Rattle compiler

Date: 2026-12-18. Compiler: `$RATTLE_CHECKOUT/build/stage2/rattle` (the bootstrap's
stage 2; `build/rattle` did not exist yet). Mode: `rattle build --unproved` only. No proof, no
`contracts`/`theorem`/`verdict` step and no Bazel was run. All output went to
`$CASCABEL_SCRATCH/compile/json/`. Nothing was committed.

## Summary

| What | Result |
|---|---|
| `src/lib.rt` (plain Rattle, `#[total]`, contracts, ghost fields, `impl Model`) | **Compiles unproved with no change at all.** |
| `tests/selfcheck.rs` built by Rattle (Rust dialect, threads, `Instant`, closures, `format!`) | **Compiles unchanged; all 281 036 checks pass.** |
| `demo/main.rs` built by Rattle | Compiles unchanged; output identical to the rustc proxy's. |
| `broken/early_return.rt` | **Refused: 3 linearity errors, one per broken function.** First needed `Stack` made `pub` (a visibility error hid them). The fixed form compiles. |
| Linearity mutants of the real `src/lib.rt` | 6 of 9 refused (all early-return/forgotten-frame shapes, incl. `?`). Accepted: `finish` on a non-empty stack, `panic!` with a live stack, and `derive(Drop)` on both types. |
| Contract text in unproved mode | Only its *layout* is checked; unknown names and garbage inside `ensures { }` are accepted. |
| Run-time checks in plain-Rattle code, unproved | **None**: out-of-bounds slice/Vec reads return garbage and arithmetic wraps. `.rs` files do panic. |

## 1. Building the crate

```sh
OUT=$CASCABEL_SCRATCH/compile/json/check ./check-with-rattle.sh
# or, the demo only:
RATTLE=$RATTLE_CHECKOUT/build/stage2/rattle RATTLE_LIBRARY=$RATTLE_CHECKOUT/library \
  OUT=$CASCABEL_SCRATCH/compile/json/demo RATTLE_FLAGS="--threads 8" ./build.sh
```

Every build prints exactly one line on success:

```
note: this build checks no proof, so no theorem covers it
```

Self-check, Rattle-built (dev build), real output:

```
valid corpus: 68 checks, 0 failed
invalid corpus: 164 checks, 0 failed
  two 65536-member objects (~704 KiB each): 23.258736ms
limits: 46 checks, 0 failed
number conversions: 48 checks, 0 failed
every prefix: 706 checks, 0 failed
round trips: 80002 checks, 0 failed
  fuzz: 200000 inputs, 3095 accepted, all compared with the reference
fuzz vs reference: 200001 checks, 0 failed
constant stack: 1 checks, 0 failed
cascabel_json self-check: all 281036 checks passed
```

(0.21 s wall for the whole self-check. The "constant stack" check decodes, encodes and disposes a
200 000-deep document on a thread with a 256 KiB stack, so `std::thread::Builder::stack_size`
works in Rattle's std.)

Demo, Rattle-built, byte-identical to the proxy's:

```
ok     {"name": "caf\u00e9 <b>", "tags": [1, 2.50, -0, 1e400], "ok": true}   =>  {"name":"café \u003Cb\u003E","tags":[1,2.50,-0,1e400],"ok":true}
ok    "\uD83D\uDE00"  =>  "😀"
error [1, 2,]  =>  unexpected byte at byte 6
error {"a": 1, "a": 2}  =>  duplicate key at byte 9
error "\uD800"  =>  lone surrogate at byte 1
error [[[[[[...  =>  too deep at byte 64
error 123 456  =>  trailing data at byte 4
```

## 2. The key experiment: `broken/early_return.rt`

Built as its own crate (a copy with `fn main() {}` appended, since `build` needs a `main`).

**First attempt**: refused, but not for linearity:

```
error: `Stack` is less visible than the item that shows it
  --> broken.rt:84:32
   |
84 | pub fn close_array(stack: &mut Stack, pos: usize) -> Result<Json, Error> {
   |                                ^^^^^
error: `Stack` is less visible than the item that shows it
  --> broken.rt:98:29
found 2 errors
```

Rattle makes private-in-public a hard error (rustc only lints it). This error stops the build
before the linearity check runs, so it would have *masked* the experiment. Fix (kept in the file):
`pub struct Stack` (fields stay private).

**Second attempt** (verbatim, paths shortened):

```
error: a value that can't be dropped is lost here; pass it on, or give its type `Drop` by a derive or a bound
  --> broken.rt:74:9
   |
74 |         return Err(Error { offset: depth });
   |         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
note: the value is at broken.rt:72:9
   |
72 |     let stack = Stack { frames: Vec::new() };
   |         ^^^^^

error: a value that can't be dropped is lost here; pass it on, or give its type `Drop` by a derive or a bound
  --> broken.rt:92:5
   |
92 |     }
   |     ^
note: the value is at broken.rt:85:11
   |
85 |     match stack.pop() {
   |           ^^^^^^^^^^^

error: a value that can't be dropped is lost here; pass it on, or give its type `Drop` by a derive or a bound
   --> broken.rt:105:9
    |
105 |         return Err(Error { offset: pos });
    |         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
note: the value is at broken.rt:99:9
   |
99 |     let top = match stack.pop() {
   |         ^^^

found 3 errors
```

So: **yes, linearity rejects the V8 `JSON.parse` bug class, in an unproved build, at type
checking**, all three shapes (BROKEN 1 forgotten stack, BROKEN 2 `Some(_)` drops a popped frame,
BROKEN 3 return before pushing back). Note BROKEN 2's error points at the end of the `match`
and names the scrutinee `stack.pop()`, not the `_` pattern.

**Control**: the same file with the three documented fixes (`stack.unwind()` before the return;
`Some(other) => { discard(other); .. }`; `stack.frames.push(top)` before the return) compiles.
So the errors are due to linearity, not something else.

`check-with-rattle.sh` now asserts that the file is refused with exactly these 3 errors.

### Mutants of the real `src/lib.rt` (scratch copies, demo as `main`)

| Mutant | Rattle |
|---|---|
| m1 `decode_with`: `Step::Fail(o,k) => return Err(Error{..})` instead of `fail(stack, ..)` (the V8 shape) | **refused**: value `stack` lost at the `return` |
| m11 `decode_with`: `let _ = literal(input, pos, b"")?;` with the stack live | **refused**: value `stack` lost at the `?` |
| m2 `close_array`: `Some(_) => Step::Fail(..)` | **refused**: `stack.pop()` lost at the match's end |
| m3 `open`: `Err(_back) => Step::Fail(..)` without `discard` | **refused**: `_back` lost (a `_name` binding is no escape) |
| m4 `unwind`: `while let Some(_frame) = stack.pop() {}` | **refused**: `_frame` lost |
| m8 `#[derive(Drop)]` on `Frame` only, plus m1 | **refused**: `Stack` is still linear |
| m9 `#[derive(Drop)]` on `Stack` only | **refused**: "the field `frames` of `Stack` doesn't implement `Drop`" |
| m10 `#[derive(Drop)]` on both, plus m1 | accepted (expected: the type is no longer linear; it is then ordinary safe Rust drop) |
| m5 `unwind` = `self.finish()` (no popping) | **accepted**: linearity is satisfied; only `finish`'s `requires { self.frames ≡ [] }` forbids it, and unproved builds don't check `requires`. `Vec::destroy_empty` then `forget`s the frames. |
| m12 `if pos > len + 1 { panic!() }` with the stack live | accepted: a panic is a legal exit for a linear value; only `#[total]`'s proof rules it out |
| m7 drop the `drop(value)` before a trailing-data error | accepted (expected: `Json` is `Drop`) |

m5 is a real, silent bug in an unproved build. With the Rattle-built `bench rejected` (1 000 000
malformed nested documents, each failing with ~8 frames open):

```
good lib:  rejected: 1000000 of 1000000 failed as expected, 438 ms  maxrss_KB= 10956
m5 lib:    rejected: 1000000 of 1000000 failed as expected, 788 ms  maxrss_KB= 704856
```

and the m5 self-check still says `all 281036 checks passed`. So the linear types close the
"forgot the stack" class; the "said it was empty when it wasn't" class needs the proof of the
`requires`. (A leak, not memory corruption: `destroy_empty` frees only the buffer.)

## 3. Measurements

Host: 32 cores, shared with a running bootstrap; builds used `--threads 8`.

**Compile time** (whole program, std compiled from source every time; no `.rti` reuse):

| Build | Wall | CPU |
|---|---|---|
| `fn main(){println!("hi")}` (baseline) | 5.0 s | 19.1 s |
| json_demo (cascabel_json + demo), warm | 5.05 s | 19.2 s |
| json_demo, first ever run | 7.3 s | 26.8 s |
| selfcheck | 5.5 s | 21.8 s |
| bench, dev | 5.1 s | 19.7 s |
| bench, `-O3` | 6.0 s | 22.8 s |
| whole `check-with-rattle.sh` (4 builds + runs) | 20.4 s | 78 s |
| rustc proxy, `check-with-rustc.sh` (strip + 3 rustc + runs) | 0.9 s | 1.1 s |

The 1 530-line crate itself adds no measurable time over hello-world; std dominates.

**Binary size** (Rattle binaries are static-pie, no libc, not stripped by default):

| Program | Rattle dev | Rattle -O3 | rustc proxy (unstripped / stripped) |
|---|---|---|---|
| hello | 74 520 | | |
| json_demo | 158 368 (stripped 137 512) | | 4 543 584 / 381 616 |
| selfcheck | 414 152 (stripped 352 200) | | 4 726 904 / 516 216 |
| bench | 210 256 | 237 840 | O3: 4 581 472 / 412 560 |

**Throughput**, `bench/main.rs`, 1 000 027-byte document (array of objects with every value kind,
escapes, nested arrays), best of 20 runs, `max_input` raised to 4 MiB:

| Build | decode + dispose | encode | 1M rejections |
|---|---|---|---|
| Rattle dev (unproved) | 4.82 ms = 207 MB/s | 1.08 ms = 926 MB/s | 592 ms |
| Rattle `-O3` (unproved) | 2.77 ms = 360 MB/s | 0.75 ms = 1 339 MB/s | 222 ms |
| rustc `-C opt-level=1`, overflow + debug checks (the proxy's flags) | 7.07 ms = 141 MB/s | 1.23 ms = 811 MB/s | 677 ms |
| rustc `-C opt-level=3`, checks on | 5.48 ms = 183 MB/s | 1.14 ms = 878 MB/s | 481 ms |
| rustc `-C opt-level=3`, checks off | 5.42 ms = 185 MB/s | 1.14 ms = 881 MB/s | 460 ms |

Rattle `-O3` decodes ~2x faster than rustc O3 on this code. Not investigated why (allocator is a
likely factor: Rattle has its own `heap` crate, rustc uses glibc malloc). Caveat: the Rattle
builds of plain-Rattle code carry no bounds/overflow checks (section 4), the rustc ones keep
bounds checks even with overflow checks off. Single host under load; numbers are indicative.

## 4. Rattle findings (differences from the docs or our guesses)

1. **The crate compiled with zero source changes.** All the README's "may need fixes on the first
   build" points (ghost fields in destructuring patterns, `types.X` in clauses, `impl Model` for a
   recursive enum through `Vec`, `given` field names) raised nothing, but see 2: most were simply
   not checked.
2. **Unproved mode checks only the layout of contract text, not its content.** Probes on a copy
   of `lib.rt`:
   - `ensures { result ≡\n    length self.now.frames }` → `error: antt text of several lines must start below its {`
   - `ensures { result ≡ no_such_function self.now.frames }` → accepted
   - `ensures { ) ( ≡ ≡ }` → accepted

   So "compiles unproved" says nothing about whether the contracts, ghost invariants, `impl
   Model` blocks or the `ghost { from ... use ... }` import are well-formed. The `contracts` step
   would check them, but it needs the `logic` step and the std crates' contracts (none exist under
   `build/stage2`), so it was not run here (memory-heavy while the bootstrap runs).
3. **Linearity is enforced in unproved builds**, by the type checker, with the message
   "a value that can't be dropped is lost here; pass it on, or give its type `Drop` by a derive or
   a bound" plus a note at where the value came from. It catches `return`, `?`, `_` patterns,
   `_name` bindings and fall-through at the end of a block/match. It does not treat `panic!` as a
   loss.
4. **`derive(Drop)` is refused on a struct with a linear field** ("the field `frames` of `Stack`
   doesn't implement `Drop` ... even if it derives `Copy`"), as the design assumed. So a
   one-line "fix" by derive can't silently switch off linearity for `Stack` alone; both types
   would have to change.
5. **Private type in a public signature is a hard error** (`` `Stack` is less visible than the
   item that shows it ``), and it stops the build before linearity is checked. rustc accepts it.
   Needed `pub struct Stack` in `broken/early_return.rt`.
6. **Plain Rattle (`.rt`) unproved: no run-time checks.** Probe (`probe/oob3.rt`): `s[i]` on a
   3-byte slice with `i = 5` printed `slice index 113`; `0usize - 1` printed
   `18446744073709551615`; `255u8 + 1` printed `0`; a `Vec` index 2e8 past the end printed `0`.
   All exit 0. This matches THREAT_MODEL_DETAILS.md ("A safe function's `requires` isn't
   checked ... `vec::at` checks no bound, even in a `.rs` file"). In `.rs` files the same
   operations **do** panic: `attempt to add with overflow`, `index out of bounds`, and the panic
   aborts with `Illegal instruction` (exit 132), not a Rust-style unwind/exit 101. (The doc's
   "even in a `.rs` file" for `vec::at` refers to the function `vec::at`, not `v[i]`, which was
   checked in my `.rs` probe.) Consequence: for this crate, the **rustc proxy remains the only
   build that turns an out-of-bounds index or overflow into a failure**; the Rattle-built
   self-check passing is weaker evidence than the proxy's until proofs are checked.
7. `std::env::args`, `std::time::Instant`, `format!`, `String::from_utf8_lossy`, `vec!`,
   iterator adapters/`collect`, closures and `std::thread::Builder` with a stack size all worked in
   the Rust dialect unchanged; no missing library method was hit.
8. `--library-crates` order and the positional crate order from TOOLCHAIN.md were correct as
   written; `build.sh` needed no change.
9. Panic output format: `panicked at FILE:LINE:COL:\nMESSAGE` then SIGILL (core dump).
10. No compiler crash or internal error in ~25 builds.

## 5. What was changed

- `broken/early_return.rt`: `struct Stack` → `pub struct Stack` (finding 5); header comment
  replaced "NOT YET OBSERVED" with the observed errors. The three bugs are unchanged.
- `src/lib.rt`: status comment only. **No code, contract, ghost item or linearity change.**
- New: `check-with-rattle.sh`, `bench/main.rs`, this file; README notes and status rows.
- The rustc proxy (`check-with-rustc.sh`) is unchanged and still passes (281 036 checks).

## 6. Not done / open

- No proof checked; no `contracts` step (finding 2), so contract well-formedness is unknown.
- `.rti` reuse of std (would cut the ~5 s) not tried: no std `.rti`/`.rtc`/`.rts` set exists
  outside Bazel, and `build` doesn't leave one.
- The 2x `-O3` speed-up over rustc is measured but unexplained.
