use crate::bundle_format::{Bundle, read_bundle};
use crate::cli::{CompileArgs, Profile};
use crate::error::{BundlerError, Result};
use crate::metadata::{BundleMeta, WorkspaceMetadata};
use crate::preflight::{PreflightReport, summarize_preflight};
use cargo_metadata::Message;
use cargo_metadata::camino::Utf8PathBuf;
use cargo_metadata::diagnostic::DiagnosticLevel;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use tar::Archive;
use tempfile::TempDir;
use zstd::Decoder;

pub fn run(args: &CompileArgs) -> Result<()> {
    let profile = Profile::parse(args.profile.as_deref())
        .map_err(|err| BundlerError::Parse(err.to_string()))?;
    let bundle = read_bundle(&args.bundle_file)?;
    bundle.validate_required()?;
    let meta = load_meta(&bundle)?;
    let workspace = load_workspace(&bundle)?;
    let preflight = load_preflight(&bundle)?;

    if meta.closed
        && meta
            .vendor_format
            .as_deref()
            .is_some_and(|format| format != "tar.zst")
    {
        return Err(BundlerError::Parse(format!(
            "unsupported vendor format: {}",
            meta.vendor_format.as_deref().unwrap_or_default()
        )));
    }

    let closed_assets = if meta.closed {
        Some(load_closed_assets(&bundle)?)
    } else {
        None
    };

    let temp_dir = TempDir::new()?;
    let workspace_root = temp_dir.path();

    write_manifest_and_sources(workspace_root, &bundle, &meta, workspace.as_ref())?;
    if let Some(assets) = closed_assets.as_ref() {
        extract_vendor_tarball(&assets.vendor_tarball, workspace_root)?;
        write_cargo_config(workspace_root, &assets.cargo_config)?;
    }

    let target_flags = target_flags(&meta)?;
    let manifest_path = workspace_root.join(PathBuf::from(&meta.manifest_rel_path));
    let mut cmd = Command::new("cargo");
    cmd.arg("+nightly");
    cmd.arg("build");
    cmd.arg("--message-format=json");
    cmd.arg("--color=never");
    cmd.arg("--manifest-path");
    cmd.arg(&manifest_path);
    for flag in target_flags {
        cmd.arg(flag);
    }
    append_features(&mut cmd, args.features.as_deref(), &meta);
    append_profile(&mut cmd, profile);
    if let Some(target) = args.target.as_deref() {
        cmd.arg("--target");
        cmd.arg(target);
    } else if !meta.target_triple.is_empty() {
        cmd.arg("--target");
        cmd.arg(&meta.target_triple);
    }
    let enforce_offline = meta.closed && !args.allow_network;
    if enforce_offline {
        cmd.env("CARGO_NET_OFFLINE", "true");
    }
    if args.locked || enforce_offline {
        cmd.arg("--locked");
    }
    if args.frozen || enforce_offline {
        cmd.arg("--frozen");
    }
    cmd.current_dir(workspace_root);

    let output = cmd.output()?;
    if !output.status.success() {
        let mut stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let rendered = render_compiler_messages(&output.stdout);
        if !rendered.is_empty() {
            stderr.push('\n');
            stderr.push_str(&rendered);
        }
        if let Some(preflight) = preflight.as_ref() {
            stderr.push('\n');
            stderr.push_str(&summarize_preflight(preflight));
        }
        return Err(BundlerError::CommandFailure {
            command: "cargo +nightly build".to_string(),
            status: output.status.code(),
            stderr,
        });
    }

    let artifact = find_output_artifact(&output.stdout, &meta)?;
    fs::copy(&artifact, &args.out)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&args.out)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&args.out, perms)?;
    }

    if args.keep_temp {
        let _ = temp_dir.keep();
    }
    Ok(())
}

fn load_meta(bundle: &Bundle) -> Result<BundleMeta> {
    let meta_section = bundle.require("meta.json")?;
    let meta_json = meta_section.decoded_string()?;
    Ok(serde_json::from_str(&meta_json)?)
}

fn load_workspace(bundle: &Bundle) -> Result<Option<WorkspaceMetadata>> {
    let Some(section) = bundle.get("workspace.json") else {
        return Ok(None);
    };
    let json = section.decoded_string()?;
    Ok(Some(serde_json::from_str(&json)?))
}

fn load_preflight(bundle: &Bundle) -> Result<Option<PreflightReport>> {
    let Some(section) = bundle.get("preflight.json") else {
        return Ok(None);
    };
    let json = section.decoded_string()?;
    Ok(Some(serde_json::from_str(&json)?))
}

struct ClosedAssets {
    vendor_tarball: Vec<u8>,
    cargo_config: String,
}

fn load_closed_assets(bundle: &Bundle) -> Result<ClosedAssets> {
    let vendor = bundle.require("vendor.tar.zst")?.decoded_bytes()?;
    let config = bundle.require("cargo-config.toml")?.decoded_string()?;
    Ok(ClosedAssets {
        vendor_tarball: vendor,
        cargo_config: config,
    })
}

fn write_manifest_and_sources(
    workspace_root: &Path,
    bundle: &Bundle,
    meta: &BundleMeta,
    workspace: Option<&WorkspaceMetadata>,
) -> Result<()> {
    let manifest_path = workspace_root.join(PathBuf::from(&meta.manifest_rel_path));
    let package_root = workspace_root.join(PathBuf::from(&meta.package_root_rel_path));
    let target_src_path = package_root.join(PathBuf::from(&meta.target_src_rel_path));
    write_section_to_path(bundle.require("Cargo.toml")?, &manifest_path)?;
    if let Some(root_manifest) =
        workspace.and_then(|workspace| workspace.workspace_manifest.as_ref())
        && meta.manifest_rel_path != "Cargo.toml"
    {
        write_bytes(&workspace_root.join("Cargo.toml"), root_manifest.as_bytes())?;
    }
    if let Some(lock) = bundle.get("Cargo.lock") {
        let lock_path = if let Some(workspace) = workspace {
            if workspace.workspace_manifest.is_some() {
                workspace_root.join("Cargo.lock")
            } else {
                package_root.join("Cargo.lock")
            }
        } else if meta.manifest_rel_path == "Cargo.toml" {
            workspace_root.join("Cargo.lock")
        } else {
            package_root.join("Cargo.lock")
        };
        write_section_to_path(lock, &lock_path)?;
    }
    write_expanded_to_path(bundle.require("src.expanded.rs")?, &target_src_path)?;
    if let Some(lib_src_rel_path) = meta.lib_target_src_rel_path.as_ref() {
        let lib_src_path = package_root.join(PathBuf::from(lib_src_rel_path));
        write_expanded_to_path(bundle.require("lib.expanded.rs")?, &lib_src_path)?;
    }
    if let Some(build_rs) = bundle.get("build.rs") {
        write_section_to_path(build_rs, &package_root.join("build.rs"))?;
    }
    if let Some(workspace) = workspace {
        for member in &workspace.members {
            let member_manifest = workspace_root.join(PathBuf::from(&member.manifest_rel_path));
            let member_root = workspace_root.join(PathBuf::from(&member.package_root_rel_path));
            let member_src = member_root.join(PathBuf::from(&member.target_src_rel_path));
            write_bytes(&member_manifest, member.manifest.as_bytes())?;
            if let Some(build_rs) = member.build_rs.as_ref() {
                write_bytes(&member_root.join("build.rs"), build_rs.as_bytes())?;
            }
            let section = bundle
                .get(&member.expanded_section)
                .ok_or_else(|| BundlerError::MissingSection(member.expanded_section.clone()))?;
            write_expanded_to_path(section, &member_src)?;
        }
    }
    Ok(())
}

fn extract_vendor_tarball(bytes: &[u8], dest: &Path) -> Result<()> {
    let decoder = Decoder::new(Cursor::new(bytes))?;
    let mut archive = Archive::new(decoder);
    archive
        .unpack(dest)
        .map_err(|err| BundlerError::Parse(format!("failed to unpack vendor tarball: {err}")))?;
    Ok(())
}

fn write_cargo_config(workspace_root: &Path, config: &str) -> Result<()> {
    let cargo_dir = workspace_root.join(".cargo");
    fs::create_dir_all(&cargo_dir)?;
    write_bytes(&cargo_dir.join("config.toml"), config.as_bytes())
}

fn write_section_to_path(section: &crate::bundle_format::Section, path: &Path) -> Result<()> {
    let bytes = section.decoded_bytes()?;
    write_bytes(path, &bytes)
}

fn write_expanded_to_path(section: &crate::bundle_format::Section, path: &Path) -> Result<()> {
    let bytes = section.decoded_bytes()?;
    let prepared = prepare_expanded_source(&bytes);
    write_bytes(path, &prepared)
}

// Normalize expanded output so it can be recompiled on nightly toolchains.
fn prepare_expanded_source(bytes: &[u8]) -> Vec<u8> {
    let content = String::from_utf8_lossy(bytes).to_string();
    let mut cleaned = String::new();
    let mut skip_helper = false;
    for line in content.lines() {
        if skip_helper {
            if line.contains(']') {
                skip_helper = false;
            }
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[") {
            let name = trimmed
                .trim_start_matches("#[")
                .split(['(', ']', ' '])
                .next()
                .unwrap_or("");
            if is_helper_attribute_name(name) {
                if !trimmed.contains(']') {
                    skip_helper = true;
                }
                continue;
            }
        }
        let mut line = line.to_string();
        if line.contains("Self::") && line.contains("ref mut ") {
            line = line.replace("ref mut ", "");
        }
        if line.contains("::clap_builder::") && !line.contains("\"::clap_builder::\"") {
            line = line.replace("::clap_builder::", "::clap::");
        }
        cleaned.push_str(&line);
        cleaned.push('\n');
    }
    let mut content = cleaned;
    let mut prefix = String::new();
    if !has_crate_line(&content, "#![allow(internal_features)]") {
        prefix.push_str("#![allow(internal_features)]\n");
    }
    if !has_crate_line(&content, "#![feature(print_internals)]") {
        prefix.push_str("#![feature(print_internals)]\n");
    }
    if !has_crate_line(&content, "#![feature(coverage_attribute)]") {
        prefix.push_str("#![feature(coverage_attribute)]\n");
    }
    if !has_crate_line(&content, "#![feature(structural_match)]") {
        prefix.push_str("#![feature(structural_match)]\n");
    }
    if !has_crate_line(&content, "#![feature(core_intrinsics)]") {
        prefix.push_str("#![feature(core_intrinsics)]\n");
    }
    if !has_crate_line(&content, "#![feature(derive_eq)]") {
        prefix.push_str("#![feature(derive_eq)]\n");
    }
    if !has_crate_line(&content, "#![feature(fmt_helpers_for_derive)]") {
        prefix.push_str("#![feature(fmt_helpers_for_derive)]\n");
    }
    if !has_crate_line(&content, "#![feature(stmt_expr_attributes)]") {
        prefix.push_str("#![feature(stmt_expr_attributes)]\n");
    }
    if !has_crate_line(&content, "#![feature(hint_must_use)]") {
        prefix.push_str("#![feature(hint_must_use)]\n");
    }
    if !has_crate_line(&content, "#![feature(liballoc_internals)]") {
        prefix.push_str("#![feature(liballoc_internals)]\n");
    }
    if !prefix.is_empty() {
        prefix.push_str(&content);
        content = prefix;
    }
    if content.contains("::alloc::") && !has_crate_line(&content, "extern crate alloc;") {
        content = insert_after_crate_attributes(&content, "extern crate alloc;\n");
    }
    content.into_bytes()
}

fn has_crate_line(content: &str, needle: &str) -> bool {
    content.lines().take(64).any(|line| line.trim() == needle)
}

fn insert_after_crate_attributes(content: &str, insert: &str) -> String {
    let mut result = String::new();
    let mut inserted = false;
    for line in content.lines() {
        if !inserted && !line.trim_start().starts_with("#![") {
            result.push_str(insert);
            inserted = true;
        }
        result.push_str(line);
        result.push('\n');
    }
    if !inserted {
        result.push_str(insert);
    }
    result
}

fn is_helper_attribute_name(name: &str) -> bool {
    matches!(
        name,
        "arg"
            | "backtrace"
            | "clap"
            | "command"
            | "error"
            | "flatten"
            | "from"
            | "group"
            | "serde"
            | "source"
            | "subcommand"
            | "value_enum"
    )
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(())
}

fn target_flags(meta: &BundleMeta) -> Result<Vec<String>> {
    match meta.target_kind.as_str() {
        "bin" => Ok(vec!["--bin".to_string(), meta.target_name.clone()]),
        "example" => Ok(vec!["--example".to_string(), meta.target_name.clone()]),
        "test" => Ok(vec!["--test".to_string(), meta.target_name.clone()]),
        "bench" => Ok(vec!["--bench".to_string(), meta.target_name.clone()]),
        "lib" => Ok(vec!["--lib".to_string()]),
        other => Err(BundlerError::Parse(format!(
            "unsupported target kind: {other}"
        ))),
    }
}

fn append_features(cmd: &mut Command, override_features: Option<&str>, meta: &BundleMeta) {
    if let Some(features) = override_features {
        cmd.arg("--features");
        cmd.arg(features);
    } else {
        if !meta.features.is_empty() {
            cmd.arg("--features");
            cmd.arg(meta.features.join(","));
        }
        if meta.all_features {
            cmd.arg("--all-features");
        }
        if meta.no_default_features {
            cmd.arg("--no-default-features");
        }
    }
}

fn append_profile(cmd: &mut Command, profile: Profile) {
    if profile == Profile::Release {
        cmd.arg("--release");
    }
}

fn find_output_artifact(stdout: &[u8], meta: &BundleMeta) -> Result<PathBuf> {
    let mut output = None;
    let target_kind = meta.target_kind.as_str();
    for message in Message::parse_stream(Cursor::new(stdout)) {
        match message {
            Ok(Message::CompilerArtifact(artifact)) => {
                if artifact.target.name == meta.target_name
                    && artifact.target.kind.iter().any(|kind| kind == target_kind)
                {
                    match meta.target_kind.as_str() {
                        "bin" | "example" | "test" | "bench" => {
                            if let Some(path) = artifact.executable {
                                output = Some(path.into_std_path_buf());
                            }
                        }
                        "lib" => {
                            output = select_library_artifact(&artifact.filenames);
                        }
                        _ => {}
                    }
                }
            }
            Ok(_) => {}
            Err(err) => {
                return Err(BundlerError::Parse(format!(
                    "failed to parse cargo JSON: {err}"
                )));
            }
        }
    }
    output.ok_or_else(|| {
        BundlerError::Parse(format!(
            "unable to locate built {} artifact",
            meta.target_kind
        ))
    })
}

fn select_library_artifact(filenames: &[Utf8PathBuf]) -> Option<PathBuf> {
    let mut rlib = None;
    let mut staticlib = None;
    let mut dylib = None;
    let mut other = None;
    for filename in filenames {
        let path = filename.as_std_path();
        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        match ext {
            "rlib" => rlib = Some(path.to_path_buf()),
            "a" => staticlib = Some(path.to_path_buf()),
            "so" | "dylib" | "dll" => dylib = Some(path.to_path_buf()),
            "rmeta" | "pdb" | "dSYM" => {}
            _ => {
                if other.is_none() {
                    other = Some(path.to_path_buf());
                }
            }
        }
    }
    rlib.or(staticlib).or(dylib).or(other)
}

fn render_compiler_messages(stdout: &[u8]) -> String {
    let mut rendered = String::new();
    for message in Message::parse_stream(Cursor::new(stdout)) {
        if let Ok(Message::CompilerMessage(message)) = message
            && message.message.level == DiagnosticLevel::Error
        {
            if let Some(text) = message.message.rendered {
                rendered.push_str(&text);
            } else {
                rendered.push_str(&message.message.message);
                rendered.push('\n');
            }
        }
    }
    rendered
}
