# Decisions

- build.rs is always re-run during compile; build-script.json is captured for diagnostics only.
- OUT_DIR artifacts are not embedded in bundles; rebuilds must regenerate any generated files.
- workspace.json embeds member manifests (and build.rs when present) plus relative paths needed to reconstruct the workspace layout; only workspace members under the workspace root are included.
