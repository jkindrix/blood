# Selfhost compiler feedback on Linux

Time `check` and the path from Blood source through linking. Unlike
[agent-loop](../agent-loop/), this driver runs executables only to verify answers.

From the repository root, use two selfhost executable paths, one runtime archive
compatible with both and a **new** directory under an existing parent:

```sh
bash benchmarks/feedback/run.sh "$BASE" "$CANDIDATE" bootstrap/libblood_runtime_blood.a feedback-smoke --smoke
bash benchmarks/feedback/run.sh "$BASE" "$CANDIDATE" bootstrap/libblood_runtime_blood.a feedback-results
```

Use x86-64 Linux, Bash 5+, GNU time at `/usr/bin/time`, GNU coreutils, `cmp`,
`grep`, `llc-18` and `clang-18`. `LLC` and `CLANG` can select other absolute tool
paths. Use simple paths without spaces or shell metacharacters for legacy drivers.
For a harness control, pass the same known-good compiler twice.

## Protocol

Round 0 validates and warms up both tools. Then 12 paired rounds alternate
base-first and candidate-first. `--smoke` runs two measured pairs for testing
only. Each round, compiler and scenario gets a fresh copy of the same three
modules, home, temporary directory, build directory and Blood cache. The driver
never flushes host caches or assumes a particular compiler cache layout.

* `check` runs `check main.blood`.
* `mono-no-cache` and `split-no-cache` each link once with `--no-cache`.
* `mono` and `split` each link with normal caching, first from empty build state
  (`cold`), then unchanged (`warm`), then after changing only `settings.blood`
  (`edit`). They reuse the same output path and build state for all three steps.
  These names describe inputs, not inferred cache hits.

All builds use `build main.blood --no-parallel -o build/app.ll`. Both split
scenarios add `--split-modules`. Neither side requests optimization passes.
Every successful build must yield an executable that exits 0 with empty stderr
and exact stdout, including both line feeds. Packing 37 items at six per carton
needs seven cartons and 15 labels (two per carton plus one). Changing capacity
to nine gives five cartons and 11 labels. The driver checks `7\n15\n` and
`5\n11\n` against fixed answers, never against the other compiler.

Check and both ordinary sequences end with an untimed malformed dependency
(`9 +` without a right operand). The driver moves the previous executable aside
but keeps the cache and output path. Rejection requires exit 1, a parse diagnostic
naming `settings` and no output executable. A crash or timeout cannot pass.
Compiler and program deadlines: 30 s and 5 s, with 1 s of termination grace.

## Reading the results

* `raw.tsv` records round, order, compiler, scenario, step, status, exit codes and
  metrics. `-` means unavailable or intentionally unmeasured, never zero. See
  `ROUND/COMPILER/SCENARIO/STEP.{stdout,stderr}` for compiler logs and
  `STEP.{out,err}` for program output. `tools.log` records the profile and tools;
  `inputs.cksum` lists base, candidate, runtime, LLVM tools, driver and fixtures
  in that order. The driver rechecks those inputs before summarizing.
* `summary.tsv` reports median, minimum and maximum per side only for complete,
  validated pairs. Any failure, including warmup or rejection, suppresses the
  whole affected scenario on **both** sides. Do not compare a subset of rounds.
  Some older compilers fail the valid cached split edit. If only the base fails
  that edit (compiler exit 1 or wrong stdout), the driver flags `base_failed`,
  retains independent comparisons and exits 0. Any other failure exits nonzero.
* `wall_us` uses Bash `EPOCHREALTIME` around the compiler invocation, including
  process startup, GNU time and timeout overhead. It excludes setup, running
  the result, verification and statistics. This wall clock can jump; discard a
  run across clock adjustments. `peak_rss_kib` uses GNU time `%M` for the
  compiler command, not the sum of simultaneous processes. `exe_bytes` counts
  the linked file, not shared libraries. Check produces no executable.

This small project includes startup and toolchain costs. Record compiler
revisions and host conditions with the raw samples. Consider noise and the
[benchmark methodology](../METHODOLOGY.md) before drawing conclusions.
