# Matched runtime workloads

Compare two **selfhost Blood** compilers against C, C++, Rust and Go. This is a
whole-process test of two integer workloads, not a compiler-speed or CLBG test.
Each target builds one executable containing both workloads.

From the repository root, set `BASE` and `CANDIDATE` to executable paths and
choose **new** output directories with an existing parent:

```sh
benchmarks/agent-loop/run.sh "$BASE" "$CANDIDATE" bootstrap/libblood_runtime_blood.a build-smoke --smoke
benchmarks/agent-loop/run.sh "$BASE" "$CANDIDATE" bootstrap/libblood_runtime_blood.a build-bench
```

Use an archive compatible with **both** compilers. Giving the same compiler
twice is useful as a harness control, not as a compiler comparison. Use simple
paths without spaces or shell metacharacters for Blood's backend commands.
The runner sets `BLOOD_CACHE` to `blood-cache` under the new output directory:
the selfhost creates that directory even with `--no-cache`.

Requires **x86-64 Linux with glibc**, Bash, GNU coreutils, `getconf`, `grep`,
`diff`, LLVM/Clang 18, rustc and Go with the `min` builtin. No third-party
packages. Override `CC`, `CXX`, `RUSTC`, `GO`, `LLC` or `CLANG` with single
executable paths as needed. Blood emits `x86_64-unknown-linux-gnu` even on
other hosts. The runner checks the host, both emitted IR triples, the x86-64
Linux GNU defaults of llc, Clang, C, C++ and rustc, and Go's `linux/amd64`
target with `GOAMD64=v1`. Cross-target comparisons are not supported.

## Work and answers

Run any built program as `PROGRAM sort COUNT SEED` or `PROGRAM queue COUNT SEED`.
Both numbers must match `[1-9][0-9]{0,8}` in ASCII. Success is exit 0, three
base-ten integers, one per line including the final LF, and empty stderr.
Invalid arguments give exit 2, empty stdout and `usage: workload {sort|queue} count seed`
plus LF on stderr. A failed internal invariant gives exit 1 and no result.

Each item advances `x = (x * 48271) % 2147483647` from the supplied seed,
without resetting between windows. All workload arithmetic is signed 64-bit
with nonnegative integer division. Nothing wraps: the generator product is
at most `2147483646 * 48271`, the weighted sum at most `COUNT * 1024 * 9999`
and queue totals at most `COUNT * 64`. Rust casts bounded indices to `usize`.

* `sort`: take `x % 10000` as a latency sample. Pass one 1024-element scratch
  array by mutable reference or pointer in every language. Shell-sort each
  window (including a short tail) by gapped insertion with gaps starting at
  half its length and halving to 1. Check order and sum conservation per window.
  Print the total sum, sum of value times one-based rank within its window,
  and sum of nearest-rank 95th percentiles. This tests borrowed indexing, not
  copying an array by value. Bounds and reference checks differ by language.
* `queue`: simulate a single server with 64 ticks of pending-work capacity.
  Drain up to `x % 16` ticks before each arrival. Drop the job if its
  `(x / 16) % 14 + 1` ticks would exceed capacity. Otherwise accumulate its
  wait before adding the work. Check capacity and `admitted = served + pending`.
  Print drops, total wait of admitted jobs, and final pending work (no flush).

`cases.txt` holds profile, task, count, seed and the three expected numbers.
On every run, including `--smoke`, the runner builds the untimed C++ oracle
and feeds it the required input inventory independently of `cases.txt`.
It compares the complete generated `oracle.txt` byte for byte with `cases.txt`
before running a workload. Missing or duplicated checks and stale answers
fail the run; inspect `oracle.diff` and `oracle.stderr`. The oracle ignores
prior answers and uses `std::minstd_rand`, library sort, reverse cumulative
sums and an absolute server-availability timeline. To recompute answers for
the inputs in the file with the oracle from a smoke build:

```sh
cases=benchmarks/agent-loop/cases.txt
build-smoke/oracle < "$cases" | diff -u "$cases" -
```

## Protocol and interpretation

`build.log` records tool versions, targets, commands and compiler diagnostics.
`inputs.sha256` identifies the base and candidate compilers (in that order),
runtime archive, workload sources, fixtures, oracle and harness. These are
rechecked before publishing samples; version strings alone may be identical.
Blood uses `--no-cache --no-parallel --release -O3` (`--release` strips, then `-O3`
sets the llc level, not a separate LLVM optimization pass). C17 and C++17 use
`-O3 -s`; rustc uses edition 2021, `-C opt-level=3 -C strip=symbols`. Go uses
its default optimizations, `-buildvcs=false -trimpath -ldflags='-s -w'`,
`GOTOOLCHAIN=local`, `GOPROXY=off` and `GOMAXPROCS=2`. The runner requests no
native CPU tuning. Each implementation does one application thread's work
and emits three separate lines without batching: Blood and C flush after each
line, C++ uses `std::endl`, Rust uses line-buffered `println!` and Go writes
each `fmt.Println` directly to stdout. Runtime threads, startup, formatting
and argument handling can still differ.

Before any timing, all programs must pass malformed inputs, edge cases and
smoke fixtures; the default run also validates the full `bench` fixtures.
One discarded warmup per program/task uses the exact timed input. Then 12
rounds interleave implementations. Within each six-round block for a task,
each implementation occupies every position once and immediately follows
each other implementation once (within rounds). `--smoke` uses smaller
timed inputs and one six-round block **only to test the harness**.

The oracle and each workload invocation (not compilation) have a 120-second
deadline, then at most one second of grace before forced termination. A
measured child is killed if its supervisor exits. Every workload's status,
stdout and stderr are checked, even during timing. Build errors, timeouts
and mismatches abort; inspect `build.log` or the failing command and status
in `failure.log` alongside `stdout`, `stderr` and their expected files.
Only a complete run produces `samples.tsv`.

Each row records the inputs, round, implementation, stripped executable bytes
(not shared libraries), monotonic wall ns from before fork through wait, child
user/system CPU µs and Linux `wait4` peak RSS KiB. Timing excludes compilation,
validation diffs and recording. RSS includes runtime overhead, not just heap;
short runs can be dominated by startup and give imprecise memory figures.
The runner does not tune or isolate the host. Retain both compiler revisions,
the archive identity, hardware and isolation settings alongside raw samples.
Follow [the methodology](../METHODOLOGY.md) for isolation, variance, confidence
intervals and reporting before drawing conclusions.
