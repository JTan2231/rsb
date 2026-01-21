# Rust Bundler Spec

## Goal
Produce a single plain-text bundle file that can be compiled into a binary using Cargo and rustc tooling. The bundle must be correct relative to the selected target, features, and toolchain. The bundle embeds the expanded crate source, build script (if any), and manifest data.

## Non-goals (for v1)
- No attempt to merge multiple Rust crates into a single Rust crate.
- No guarantee of preserving non-doc comments in the expanded output.
- No promise of offline builds unless dependencies are already cached.
- No support for arbitrary binary attachments except through base64 sections.

## Terminology
- bundle file: a single plain-text file containing multiple sections.
- target crate: the crate selected by package and target flags.
- workspace mode: bundle includes multiple crates from a workspace as separate sections.
- expanded source: rustc output from -Zunpretty=expanded.

## Output format (bundle file)
The bundle is a plain-text container with length-delimited sections. All content is UTF-8 unless specified otherwise. Lengths are byte counts, not character counts.

Header:
- First line must be: BUNDLE/1

Section format:
- Section header line: SECTION <name> <encoding> <length>
- Section body: exactly <length> bytes
- Section footer line: ENDSECTION <name>

Encoding values:
- utf-8: raw UTF-8 bytes
- base64: base64-encoded bytes (for binary content)

Example:
SECTION src.rs utf-8 1234
<1234 bytes>
ENDSECTION src.rs

## Required sections
- meta.json (utf-8): bundle metadata (see below)
- Cargo.toml (utf-8): original manifest for the target crate
- Cargo.lock (utf-8): lockfile (if present)
- src.expanded.rs (utf-8): rustc expanded output for the target crate

## Optional sections
- build.rs (utf-8): build script source if present
- build-script.json (utf-8): build script outputs captured from cargo (cfgs, env, link flags)
- workspace.json (utf-8): workspace graph metadata when bundling a workspace
- crate.<name>.expanded.rs (utf-8): expanded source for path dependency crates in workspace mode
- diagnostics.txt (utf-8): warnings emitted during bundling

## Metadata (meta.json)
Recommended fields:
- bundle_version: string, e.g. "1"
- created_utc: ISO-8601 timestamp
- toolchain: rustc version and channel
- cargo_version: cargo version
- target_triple: target passed to cargo
- profile: debug or release
- features: list of enabled features
- package: crate package name
- target_kind: bin|lib|example|test|bench
- target_name: target name
- edition: Rust edition
- workspace_root: absolute path at bundle time
- build_rs_present: bool
- build_rs_used: bool (true when build.rs executed during bundling)
- build_script_outputs_present: bool

## CLI (proposed)
### Bundle
bundler bundle [PATH]
  --package <name>         Package in a workspace
  --bin <name>             Binary target
  --lib                    Library target
  --example <name>
  --test <name>
  --bench <name>
  --features <list>
  --all-features
  --no-default-features
  --profile <debug|release>
  --target <triple>
  --workspace              Bundle all workspace members and path deps
  --out <file>             Output bundle file (default: bundle.rsb)

Default behavior:
- Bundles the current package and selected target into a single bundle file.
- Outputs a combined bundle file (not split files).

### Compile
bundler compile <bundle-file>
  --out <path>             Output binary path
  --target <triple>        Override bundle target
  --profile <debug|release>
  --features <list>        Override features (must be compatible)
  --locked                 Pass --locked to Cargo
  --frozen                 Pass --frozen to Cargo
  --keep-temp              Do not delete temp directory

## Bundle process (high level)
1) Resolve package and target using Cargo semantics.
2) Run cargo +nightly rustc with -Zunpretty=expanded for the selected target.
3) Capture expanded output into src.expanded.rs.
4) Capture build script outputs from cargo JSON messages (build-script-executed).
5) Read Cargo.toml and Cargo.lock into sections.
6) If build.rs exists, include it as a section.
7) If --workspace, identify path dependencies and workspace members; include expanded outputs for each referenced crate as crate.<name>.expanded.rs.
8) Write a bundle file with required and optional sections.

## Compile process (high level)
1) Read the bundle file and validate required sections.
2) Create a temp workspace directory.
3) Write Cargo.toml and Cargo.lock.
4) Write src/main.rs or src/lib.rs from src.expanded.rs.
5) Write build.rs if present.
6) If workspace mode sections exist, create additional crate directories for each referenced crate and write their expanded source.
7) Run cargo build to produce the final binary.
8) Copy the binary to --out.
9) Delete temp directory unless --keep-temp.

## Validation concerns
- build.rs side effects: build scripts can read arbitrary files or depend on system tools. The bundler cannot detect all inputs. If build.rs reads files not included in the bundle, compile will fail.
- link args: build scripts can emit link settings. If build.rs is not re-run, these can be lost. If it is re-run, missing inputs can break builds.
- proc-macros: correctness depends on running proc-macros during bundling. This requires compiling and executing them.
- cfg and features: expanded output is target- and feature-specific. Mismatched compile settings can produce incorrect binaries.
- comments: only doc comments are guaranteed to survive expansion. Non-doc comments are dropped by rustc.
- dependency resolution: compiling from a bundle can still require downloading external crates unless a cache is present.

## CI/CD pipeline (suggested)
- Lint: cargo fmt --check, cargo clippy --all-targets --all-features
- Unit tests: cargo test --all
- Golden bundle tests: bundle fixtures under testdata/, compare bundle metadata and ensure bundle parses
- Compile tests: bundle -> compile -> run smoke test for each fixture
- Cross-platform matrix: linux, macos, windows; toolchain pinned to nightly
- Determinism check: run bundle twice and compare src.expanded.rs hashes for the same target and features
- Security: cargo audit (if using advisory DB)

## Open questions
- Should the compile step avoid running build.rs by replaying captured build-script outputs?
- Should the bundle embed generated files from OUT_DIR to reduce build.rs dependency?
- Should non-UTF-8 files be base64-encoded to allow binary sections?

