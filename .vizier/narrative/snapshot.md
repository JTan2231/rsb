# Snapshot

## Code State
- CLI provides `bundle` and `compile` commands with target selection plus feature/profile options; `bundle` defaults to `bundle.rsb`, while `compile` writes a binary to `--out` (`src/cli.rs`).
- Bundle file format is `BUNDLE/1` with length-delimited sections and `utf-8`/`base64` encodings; required sections are `meta.json`, `Cargo.toml`, and `src.expanded.rs`, with optional `Cargo.lock`, `build.rs`, `build-script.json`, `workspace.json`, `crate.<name>.expanded.rs`, and `diagnostics.txt` (`src/bundle_format.rs`, `src/bundle.rs`, `SPEC.md`).
- Bundling runs `cargo +nightly rustc -Zunpretty=expanded` for the selected target, captures build-script outputs for diagnostics, and records metadata including target/features/profile/toolchain plus workspace-relative paths (`src/bundle.rs`, `src/metadata.rs`).
- Workspace mode embeds workspace manifest data plus per-member manifest/build.rs/expanded output, skipping the target package and limiting to members under the workspace root (`src/bundle.rs`, `DECISIONS.md`).
- Compile reads bundles into a temp workspace, writes manifests/expanded sources, re-runs build.rs via `cargo +nightly build`, and copies the produced binary to `--out`; lib bundles are rejected with a clear error (`src/compile.rs`, `DECISIONS.md`).
- Integration tests exercise single-crate and workspace bundle+compile flows when nightly is available (`tests/integration_bundle.rs`).

## Narrative State
- Promise: a single-file bundle that can be compiled later with Cargo while preserving target/profile/features/toolchain; acceptance: `meta.json` reflects these inputs and round-trip bundling/compile produces a runnable binary that matches the original crate behavior.
- Decision: build.rs is always re-run during compile and `build-script.json` is diagnostic only; OUT_DIR artifacts are not bundled, so bundles remain sensitive to build-script side effects and external inputs (`DECISIONS.md`).
- Workspace bundling is scoped to members under the workspace root and reconstructs enough layout to compile without the original tree; acceptance: workspace bundles compile as long as dependencies are available or cached.
- Constraints: nightly toolchain required for expanded output; non-doc comments are dropped by expansion; offline builds are not guaranteed unless dependencies are cached (`SPEC.md`).
- Process: behavior changes should come with test updates where applicable and be validated via `bun scripts/ci.ts`; narrative updates are maintained directly in `.vizier/narrative/snapshot.md`, and other narrative docs stay untouched unless explicitly requested.
