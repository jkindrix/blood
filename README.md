# Blood

[![License](https://img.shields.io/badge/license-MIT%2FApache--2.0-blue.svg)](LICENSE-MIT)

**A research compiler exploring how five language ideas combine in one systems language.**

Blood is a one-person research project, built with AI assistance. It asks what happens when
you put these ideas in the same language:

- **Algebraic effects** (from Koka) — side effects declared in function signatures and handled by user code
- **Generational references** (from Vale) — references that detect use of freed memory at runtime, without a garbage collector or borrow checker
- **Linear and affine types** — values that must be used exactly once, or at most once
- **Multiple dispatch** (from Julia) — choosing an implementation by the types of all arguments
- **Content-addressed code** (from Unison) — identifying definitions by a hash of their contents

Some of these are implemented, some partly, and some not yet. The table below says which, and
[KNOWN_LIMITATIONS.md](docs/KNOWN_LIMITATIONS.md) has the details. If a claim on this page turns
out to be wrong, please [open an issue](https://github.com/jkindrix/blood/issues).

> There are other, unrelated programming languages named Blood. This repository is
> `jkindrix/blood`.

## Status

> **Pre-release research compiler.** No version tag yet. Not suitable for production use.

The compiler is written in Blood and compiles itself: three successive generations produce
byte-identical binaries, with no Rust runtime dependency (only LLVM 18 on the host). It passes
**736/736 golden tests**, and 27 of the 30 real programs in [`corpus/`](corpus/) compile (the
three that don't are listed in [`corpus/known-failures.txt`](corpus/known-failures.txt)).
`./tools/health.sh` checks the golden-test count above against the repository.

| Component | Status | Details |
|-----------|--------|---------|
| Self-hosting | ✅ Working | 103K lines of Blood compile themselves; three-generation byte-identical bootstrap |
| Lexer & Parser | ✅ Working | Grammar in [GRAMMAR.md](docs/spec/GRAMMAR.md). The compilers still use `::` in a few places the grammar has replaced with `.` |
| Type Checking | ✅ Working | Inference, generics, exhaustiveness. Type errors inside *imported* modules are currently reported as warnings ([GAP-16](docs/KNOWN_LIMITATIONS.md)) |
| Linear & Affine Types | ✅ Working | Unused or reused linear values are compile errors |
| Effects | ⚠️ Partial | Effects in signatures are checked; deep and shallow handlers, `perform`/`resume`. Built on `setjmp`/`longjmp`, not captured continuations: no multi-shot or deferred `resume`, so no generators or async. Values wider than 8 bytes can't cross `resume` ([GAP-15](docs/KNOWN_LIMITATIONS.md)). Built-in I/O such as `println` is **not** tracked as an effect |
| Memory Safety | ⚠️ Partial | Stale references into freed regions and heap allocations are caught at runtime. Stack and FFI pointers are not tracked, by design. Returning a reference to a local is rejected, but without a source location, and `build`/`run` abort instead of reporting it cleanly ([GAP-20](docs/KNOWN_LIMITATIONS.md)) |
| Multiple Dispatch | 🔶 Partial | Methods in an `impl` can be overloaded by argument type, resolved at compile time. Free functions can't yet share a name, and runtime dispatch is not implemented |
| Content Addressing | 🔶 Partial | BLAKE3 hashing, a local codebase store, and `use hash("…")` imports work. Hashes are stable only for definitions that reference nothing else ([GAP-11](docs/KNOWN_LIMITATIONS.md)) |
| Concurrency | ❌ Not integrated | Thread spawn/join only; no scheduler, mutexes or channels |
| Code Generation | ✅ Working | LLVM 18 IR, per-instruction debug info |
| Runtime | ✅ Working | Blood-native runtime (no Rust): memory, effects, generation tracking |
| Formal Proofs | ✅ Complete for what they cover | 22 Coq files, 234 completed proofs, 0 `Admitted`, 0 `Axiom`. They cover a core calculus, not the compiler itself |

**Legend**: ✅ Working | ⚠️ Works with significant gaps | 🔶 Partial | ❌ Not integrated

[Tutorial](docs/TUTORIAL.md) | [Specification](docs/spec/SPECIFICATION.md) | [Known Limitations](docs/KNOWN_LIMITATIONS.md) | [Contributing](CONTRIBUTING.md)

## The Name

In engineering, regulations "written in blood" are rules that exist because something failed
catastrophically. The long-term aim was a language for software where failure is costly. That
is a design direction, not a claim: nothing here is certified, qualified, or ready for
safety-critical use.

## Design Goals

These describe what the specification aims for. The status table above says how far the
compiler has got.

1. **No hidden costs** — every abstraction has a predictable, visible cost
2. **Failure is data** — errors are tracked in the type system through effects
3. **Zero cost when provable** — compile-time proofs remove runtime checks
4. **Effects are universal** — I/O, state, exceptions and async share one mechanism (not yet: see Effects above)
5. **Interop is first-class** — a C FFI designed from the start

## Repository Structure

This is a **monorepo** containing both the Blood language project and the Rust bootstrap compiler.

```
blood/
├── stdlib/                 # Standard library (Blood source)
│   ├── core/               # Core types (Option, String, Box, etc.)
│   ├── collections/        # Vec, HashMap, LinkedList, etc.
│   ├── effects/            # Effect system primitives
│   └── ...
├── src/
│   ├── bootstrap/          # Rust bootstrap compiler (Rust)
│   │   ├── bloodc/src/     # Compiler source (Rust)
│   │   └── Cargo.toml      # Workspace manifest
│   └── selfhost/           # Self-hosted compiler (written in Blood)
├── corpus/                 # 30 real programs, compiled on every push
├── docs/                   # Language specification & documentation
├── examples/               # Blood language examples
├── proofs/                 # Coq formalization of a core calculus
└── tools/                  # Development & debugging tools
```

See [`src/bootstrap/README.md`](src/bootstrap/README.md) for Rust-compiler-specific details.

## Quick Example

This compiles and prints `3`. Deleting `/ {Counter}` from `three_ticks` makes it a compile error,
because the function performs an effect it doesn't declare.

```blood
effect Counter {
    op tick() -> i32;
}

// The handler owns the state; code that performs `tick` never sees it.
deep handler Count for Counter {
    let mut n: i32

    return(x) { x }

    op tick() {
        n += 1;
        resume(n)
    }
}

fn three_ticks() -> i32 / {Counter} {
    perform Counter.tick();
    perform Counter.tick();
    perform Counter.tick()
}

fn main() -> i32 {
    let total: i32 = with Count { n: 0 } handle { three_ticks() };
    println_int(total); // 3
    0
}
```

## Quick Start

### Using the Self-Hosted Compiler (recommended)

```bash
# Build the compiler from the bootstrap seed (requires LLVM 18)
cd src/selfhost
./build_selfhost.sh build first_gen

# Compile and run a program
build/first_gen run ../../examples/fizzbuzz.blood

# Development workflow: edit source, rebuild incrementally, test
./build_selfhost.sh build second_gen    # Incremental self-compilation
./build_selfhost.sh test golden second_gen
```

### Using the Bootstrap Compiler (legacy, requires Rust)

```bash
cd src/bootstrap
cargo build --release
cargo run -- run ../../examples/fizzbuzz.blood
```

See the [Specification](docs/spec/SPECIFICATION.md) for language details.

## Documentation

### Core Specifications

| Document | Description |
|----------|-------------|
| [SPECIFICATION.md](docs/spec/SPECIFICATION.md) | Core language specification |
| [MEMORY_MODEL.md](docs/spec/MEMORY_MODEL.md) | Synthetic Safety Model (generational references) |
| [DISPATCH.md](docs/spec/DISPATCH.md) | Multiple dispatch and type stability |
| [GRAMMAR.md](docs/spec/GRAMMAR.md) | Complete surface syntax grammar |
| [FORMAL_SEMANTICS.md](docs/spec/FORMAL_SEMANTICS.md) | Operational semantics and type rules |

### System Specifications

| Document | Description |
|----------|-------------|
| [CONTENT_ADDRESSED.md](docs/spec/CONTENT_ADDRESSED.md) | Content-addressed storage and VFT |
| [CONCURRENCY.md](docs/spec/CONCURRENCY.md) | Fiber model and scheduler |
| [FFI.md](docs/spec/FFI.md) | Foreign function interface |
| [STDLIB.md](docs/spec/STDLIB.md) | Standard library design |
| [DIAGNOSTICS.md](docs/spec/DIAGNOSTICS.md) | Error messages and diagnostics |

### Planning & Status

| Document | Description |
|----------|-------------|
| [ROADMAP.md](docs/planning/ROADMAP.md) | Implementation plan and milestones |
| [DECISIONS.md](docs/planning/DECISIONS.md) | Architecture decision records |
| [KNOWN_LIMITATIONS.md](docs/KNOWN_LIMITATIONS.md) | Honest gap enumeration (current) |

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

## Contributing

We welcome contributions! See [KNOWN_LIMITATIONS.md](docs/KNOWN_LIMITATIONS.md) for the current state and [CONTRIBUTING.md](CONTRIBUTING.md) for areas that need help.

- **Bug reports**: Open an issue with reproduction steps
- **Feature requests**: Open an issue describing the use case
- **Code contributions**: Fork, branch, and submit a PR

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
