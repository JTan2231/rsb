# Bundler Spec

## Bundle Format (BUNDLE/1)
- Header line `BUNDLE/1`.
- Sections are length-delimited with `SECTION <name> <encoding> <bytes>` and `ENDSECTION`.
- Required sections: `meta.json`, `Cargo.toml`, `src.expanded.rs`.
- Optional open-bundle sections: `Cargo.lock`, `build.rs`, `build-script.json`, `lib.expanded.rs`,
  `workspace.json`, `crate.<name>.expanded.rs`, `diagnostics.txt`.

## Closed Bundles
- `bundle --closed` adds a vendored dependency snapshot so bundles can compile without network.
- Closed bundles add optional sections:
  - `vendor.tar.zst` (base64): tar+zstd archive of the `vendor/` tree.
  - `cargo-config.toml` (utf-8): Cargo config snippet to use vendored sources.
  - `preflight.json` (utf-8, optional): preflight requirements and missing inputs.
- `meta.json` additions for closed bundles:
  - `closed: true`
  - `vendor_format: "tar.zst"`
  - `vendor_digest: <sha256>`
  - `preflight_policy: "fail" | "warn" | "off"`

## Compile Behavior
- Bundles compile by reconstructing a temp workspace and running `cargo +nightly build`.
- Closed bundles extract `vendor.tar.zst`, write `.cargo/config.toml`, and default to offline
  builds unless `--allow-network` is used.

## Constraints
- Nightly toolchain is required for expanded output.
- Build scripts are executed at compile time; `build-script.json` is diagnostic only.
- Closed bundles are not hermetic; system libraries and external tools are still required.
