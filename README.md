# bundler

## What this is
`bundler` is a CLI that snapshots a Rust crate into a single `BUNDLE/1` file and later
rebuilds it with Cargo. The bundle records the crate's manifest, expanded sources,
and metadata (target/profile/features/toolchain) so you can compile the same snapshot
elsewhere or later.

## Expectations
- Requires the nightly toolchain (`cargo +nightly rustc -Zunpretty=expanded`).
- Bundles contain expanded Rust output, not original sources; non-doc comments are dropped.
- `compile` re-runs build scripts; `build-script.json` is diagnostic only and OUT_DIR
  artifacts are not bundled.
- Dependencies are fetched at compile time unless you create a closed bundle
  (`--closed`), which vendors dependencies and writes a `.cargo/config.toml`.
- Closed bundles can still require external tools, env vars, and native libs; use
  `--preflight` to detect missing requirements.
- Reproducibility depends on toolchain/target/features/environment; `meta.json`
  records those inputs.

## How to use
Build the CLI:

```sh
cargo build --bin bundler
```

Bundle a crate (default output is `bundle.rsb`):

```sh
target/debug/bundler bundle path/to/crate --out /tmp/crate.rsb
```

Pick a target with `--bin`, `--lib`, `--example`, `--test`, or `--bench`, and add
`--workspace` to include workspace members. Use `--closed` to vendor dependencies.

Compile a bundle:

```sh
target/debug/bundler compile /tmp/crate.rsb --out /tmp/crate-from-bundle
```

Verify a bundle against original sources:

```sh
target/debug/bundler verify /tmp/crate.rsb --path path/to/original
```

Optional: `--asm` compares normalized assembly and requires `llvm-objdump`
(`rustup component add llvm-tools-preview`).

## Example: bundle this repo
```sh
cargo build --bin bundler
target/debug/bundler bundle . --out /tmp/bundler.rsb
target/debug/bundler compile /tmp/bundler.rsb --out /tmp/bundler-from-bundle
target/debug/bundler verify /tmp/bundler.rsb --path .
```

## Development expectations
- Update tests when behavior changes.
- Validate changes with `bun scripts/ci.ts` (requires Bun).
