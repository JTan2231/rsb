# Decisions

- Build scripts always re-run during compile; `build-script.json` is diagnostic and OUT_DIR
  artifacts are not bundled.
- Closed bundles include vendored dependency sources (`vendor.tar.zst`) and a Cargo config
  snippet; compile defaults to offline mode with locked/frozen resolution unless
  `--allow-network` is provided.
- Path dependencies must live under the workspace root for closed bundling; dependencies
  outside the root are rejected.
