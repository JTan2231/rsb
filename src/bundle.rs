use crate::bundle_format::{Bundle, Section, read_bundle, write_bundle};
use crate::cli::{BundleArgs, PreflightPolicy, Profile, TargetRequest};
use crate::error::{BundlerError, Result};
use crate::metadata::{BuildScriptOutput, BundleMeta, WorkspaceMember, WorkspaceMetadata};
use crate::preflight::{PreflightReport, evaluate as evaluate_preflight, format_preflight_failure};
use cargo_metadata::{Message, Metadata, MetadataCommand, Package, Target};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use tar::Builder;
use tempfile::TempDir;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use zstd::Encoder;

/// v1 decision: compile always re-runs build.rs; build-script.json is for diagnostics only,
/// and OUT_DIR artifacts are not bundled.
const BUILD_SCRIPT_DECISION: &str =
    "compile re-runs build.rs; build-script.json is diagnostic; OUT_DIR artifacts are not bundled";

pub fn run(args: &BundleArgs) -> Result<()> {
    if args.all_features && args.no_default_features {
        return Err(BundlerError::Parse(
            "--all-features and --no-default-features are mutually exclusive".to_string(),
        ));
    }
    if !args.closed && (args.ignore_preflight || args.preflight != PreflightPolicy::Fail) {
        return Err(BundlerError::Parse(
            "--preflight/--ignore-preflight requires --closed".to_string(),
        ));
    }
    let preflight_policy = resolve_preflight_policy(args)?;
    let profile = Profile::parse(args.profile.as_deref())
        .map_err(|err| BundlerError::Parse(err.to_string()))?;
    let target_request = args
        .target_request()
        .map_err(|err| BundlerError::Parse(err.to_string()))?;
    let (workdir, manifest_path) = resolve_manifest_path(args.path.as_deref())?;
    let metadata = load_metadata(&workdir, manifest_path.as_deref())?;
    let package = resolve_package(&metadata, args.package.as_deref())?;
    let target = resolve_target(package, target_request.as_ref())?;
    let workspace_root = metadata.workspace_root.clone().into_std_path_buf();
    let manifest_path_std = package.manifest_path.clone().into_std_path_buf();
    let package_root = manifest_path_std
        .parent()
        .ok_or_else(|| BundlerError::Parse("missing package root".to_string()))?
        .to_path_buf();
    let manifest_rel_path = relative_path(&workspace_root, &manifest_path_std)?;
    let package_root_rel_path = relative_path(&workspace_root, &package_root)?;
    let target_src_rel_path = relative_path(&package_root, target.src_path.as_std_path())?;
    let target_kind = target_kind_string(target);
    let lib_target = if target_kind != "lib" {
        find_lib_target(package)
    } else {
        None
    };
    let lib_target_name = lib_target.map(|target| target.name.clone());
    let lib_target_src_rel_path = match lib_target {
        Some(lib_target) => Some(relative_path(
            &package_root,
            lib_target.src_path.as_std_path(),
        )?),
        None => None,
    };
    let target_triple = args
        .target
        .clone()
        .unwrap_or_else(|| rustc_host_triple().unwrap_or_else(|_| "unknown".to_string()));

    let expanded = run_cargo_rustc_expanded(
        &workdir,
        manifest_path.as_deref(),
        args,
        package.name.as_str(),
        target,
        &target_triple,
    )?;
    let lib_expanded = if let Some(lib_target) = lib_target {
        Some(run_cargo_rustc_expanded(
            &workdir,
            manifest_path.as_deref(),
            args,
            package.name.as_str(),
            lib_target,
            &target_triple,
        )?)
    } else {
        None
    };
    let (build_script_outputs, build_script_used) = capture_build_script_outputs(
        &workdir,
        manifest_path.as_deref(),
        args,
        package.name.as_str(),
        target,
        &target_triple,
        &package.id.repr,
    )?;

    let mut closed_artifacts = None;
    let mut preflight_policy_meta = None;
    if args.closed {
        let locked_metadata = load_locked_metadata(&workdir, Some(&manifest_path_std), args)?;
        ensure_path_deps_within_workspace(&locked_metadata)?;
        let vendor_snapshot = create_vendor_snapshot(Some(&manifest_path_std), args)?;
        let report = evaluate_preflight(
            preflight_policy,
            &locked_metadata,
            &workspace_root,
            &build_script_outputs,
        )?;
        if preflight_policy == PreflightPolicy::Fail && report.has_missing() {
            return Err(BundlerError::Parse(format_preflight_failure(&report)));
        }
        let preflight_report = if preflight_policy == PreflightPolicy::Fail {
            None
        } else {
            Some(report)
        };
        closed_artifacts = Some(ClosedArtifacts {
            vendor_tarball: vendor_snapshot.tarball,
            vendor_digest: vendor_snapshot.digest,
            cargo_config: vendor_snapshot.config,
            preflight: preflight_report,
        });
        preflight_policy_meta = Some(preflight_policy.as_str().to_string());
    }

    let toolchain = rustc_version()?;
    let cargo_version = cargo_version()?;
    let manifest_contents = fs::read(&manifest_path_std)?;
    let lock_path = workspace_root.join("Cargo.lock");
    let lock_contents = fs::read(&lock_path).ok();
    let build_rs_path = package_root.join("build.rs");
    let build_rs_contents = fs::read(&build_rs_path).ok();
    let mut diagnostics = expanded.stderr;
    if let Some(lib_expanded) = lib_expanded.as_ref()
        && !lib_expanded.stderr.is_empty()
    {
        if !diagnostics.is_empty() {
            diagnostics.push('\n');
        }
        diagnostics.push_str("lib expansion:\n");
        diagnostics.push_str(&lib_expanded.stderr);
    }

    let features = parse_features(args.features.as_deref());
    let meta = BundleMeta {
        bundle_version: "1".to_string(),
        created_utc: OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .map_err(|err| BundlerError::Parse(err.to_string()))?,
        toolchain,
        cargo_version,
        target_triple: target_triple.clone(),
        profile: profile.as_str().to_string(),
        features,
        all_features: args.all_features,
        no_default_features: args.no_default_features,
        package: package.name.clone(),
        target_kind,
        target_name: target.name.clone(),
        edition: package.edition.to_string(),
        workspace_root: workspace_root.to_string_lossy().to_string(),
        manifest_rel_path,
        package_root_rel_path,
        target_src_rel_path,
        lib_target_name,
        lib_target_src_rel_path,
        build_rs_present: build_rs_contents.is_some(),
        build_rs_used: build_script_used,
        build_script_outputs_present: !build_script_outputs.is_empty(),
        closed: closed_artifacts.is_some(),
        vendor_format: closed_artifacts.as_ref().map(|_| "tar.zst".to_string()),
        vendor_digest: closed_artifacts
            .as_ref()
            .map(|artifact| artifact.vendor_digest.clone()),
        preflight_policy: preflight_policy_meta.clone(),
    };

    let mut sections = Vec::new();
    sections.push(Section::utf8(
        "meta.json",
        serde_json::to_string_pretty(&meta)?,
    ));
    sections.push(Section::utf8("Cargo.toml", manifest_contents));
    if let Some(lock_contents) = lock_contents {
        sections.push(Section::utf8("Cargo.lock", lock_contents));
    }
    sections.push(Section::utf8("src.expanded.rs", expanded.stdout));
    if let Some(lib_expanded) = lib_expanded {
        sections.push(Section::utf8("lib.expanded.rs", lib_expanded.stdout));
    }
    if let Some(build_rs) = build_rs_contents {
        sections.push(Section::utf8("build.rs", build_rs));
    }
    if !build_script_outputs.is_empty() {
        sections.push(Section::utf8(
            "build-script.json",
            serde_json::to_string_pretty(&build_script_outputs)?,
        ));
    }
    if !diagnostics.is_empty() {
        sections.push(Section::utf8("diagnostics.txt", diagnostics));
    }

    if let Some(closed) = closed_artifacts.as_ref() {
        sections.push(Section::base64("vendor.tar.zst", &closed.vendor_tarball));
        sections.push(Section::utf8(
            "cargo-config.toml",
            closed.cargo_config.as_bytes(),
        ));
        if let Some(preflight) = closed.preflight.as_ref() {
            sections.push(Section::utf8(
                "preflight.json",
                serde_json::to_string_pretty(preflight)?,
            ));
        }
    }

    if args.workspace {
        let (workspace_meta, workspace_sections) = bundle_workspace_members(
            &metadata,
            &workdir,
            manifest_path.as_deref(),
            args,
            package.id.repr.as_str(),
            &target_triple,
        )?;
        sections.push(Section::utf8(
            "workspace.json",
            serde_json::to_string_pretty(&workspace_meta)?,
        ));
        sections.extend(workspace_sections);
    }

    write_bundle(&args.out, &sections)?;
    Ok(())
}

fn resolve_manifest_path(path: Option<&Path>) -> Result<(PathBuf, Option<PathBuf>)> {
    let cwd = std::env::current_dir()?;
    let Some(path) = path else {
        return Ok((cwd, None));
    };
    let metadata = fs::metadata(path)?;
    if metadata.is_file() {
        let parent = path
            .parent()
            .ok_or_else(|| BundlerError::Parse("manifest path has no parent".to_string()))?;
        Ok((parent.to_path_buf(), Some(path.to_path_buf())))
    } else {
        Ok((path.to_path_buf(), None))
    }
}

fn load_metadata(workdir: &Path, manifest_path: Option<&Path>) -> Result<Metadata> {
    let mut cmd = MetadataCommand::new();
    cmd.current_dir(workdir);
    if let Some(manifest_path) = manifest_path {
        cmd.manifest_path(manifest_path);
    }
    Ok(cmd.exec()?)
}

fn resolve_package<'a>(metadata: &'a Metadata, name: Option<&str>) -> Result<&'a Package> {
    if let Some(name) = name {
        return metadata
            .packages
            .iter()
            .find(|pkg| pkg.name == name)
            .ok_or_else(|| BundlerError::Parse(format!("package not found: {name}")));
    }
    if let Some(root) = metadata.root_package() {
        return Ok(root);
    }
    Err(BundlerError::Parse(
        "workspace has multiple packages; use --package".to_string(),
    ))
}

fn resolve_target<'a>(package: &'a Package, request: Option<&TargetRequest>) -> Result<&'a Target> {
    let matches_kind = |target: &&Target, kind: &str| target.kind.iter().any(|k| k == kind);
    match request {
        Some(TargetRequest::Bin(name)) => package
            .targets
            .iter()
            .find(|target| matches_kind(target, "bin") && target.name == *name)
            .ok_or_else(|| BundlerError::Parse(format!("bin target not found: {name}"))),
        Some(TargetRequest::Lib) => package
            .targets
            .iter()
            .find(|target| matches_kind(target, "lib"))
            .ok_or_else(|| BundlerError::Parse("lib target not found".to_string())),
        Some(TargetRequest::Example(name)) => package
            .targets
            .iter()
            .find(|target| matches_kind(target, "example") && target.name == *name)
            .ok_or_else(|| BundlerError::Parse(format!("example target not found: {name}"))),
        Some(TargetRequest::Test(name)) => package
            .targets
            .iter()
            .find(|target| matches_kind(target, "test") && target.name == *name)
            .ok_or_else(|| BundlerError::Parse(format!("test target not found: {name}"))),
        Some(TargetRequest::Bench(name)) => package
            .targets
            .iter()
            .find(|target| matches_kind(target, "bench") && target.name == *name)
            .ok_or_else(|| BundlerError::Parse(format!("bench target not found: {name}"))),
        None => {
            let bins: Vec<&Target> = package
                .targets
                .iter()
                .filter(|target| matches_kind(target, "bin"))
                .collect();
            let libs: Vec<&Target> = package
                .targets
                .iter()
                .filter(|target| matches_kind(target, "lib"))
                .collect();
            if let Some(default_run) = package.default_run.as_deref() {
                if let Some(target) = bins.iter().find(|target| target.name == default_run) {
                    return Ok(*target);
                }
                return Err(BundlerError::Parse(format!(
                    "default-run target not found: {default_run}"
                )));
            }
            if bins.len() == 1 {
                return Ok(bins[0]);
            }
            if bins.len() > 1 {
                return Err(BundlerError::Parse(
                    "multiple bin targets found; specify --bin".to_string(),
                ));
            }
            if libs.len() == 1 {
                return Ok(libs[0]);
            }
            if libs.is_empty() {
                return Err(BundlerError::Parse(
                    "no bundle targets found; specify --bin/--lib/--example/--test/--bench"
                        .to_string(),
                ));
            }
            Err(BundlerError::Parse(
                "multiple lib targets found; specify --lib".to_string(),
            ))
        }
    }
}

fn find_lib_target(package: &Package) -> Option<&Target> {
    let matches_kind = |target: &&Target, kind: &str| target.kind.iter().any(|k| k == kind);
    package
        .targets
        .iter()
        .find(|target| matches_kind(target, "lib"))
}

fn run_cargo_rustc_expanded(
    workdir: &Path,
    manifest_path: Option<&Path>,
    args: &BundleArgs,
    package_name: &str,
    target: &Target,
    target_triple: &str,
) -> Result<CommandOutput> {
    let mut cmd = Command::new("cargo");
    cmd.arg("+nightly");
    cmd.arg("rustc");
    cmd.arg("--color=never");
    cmd.arg("--package");
    cmd.arg(package_name);
    append_target_flags(&mut cmd, target)?;
    append_feature_flags(
        &mut cmd,
        args.features.as_deref(),
        args.all_features,
        args.no_default_features,
    );
    append_profile_flag(&mut cmd, args.profile.as_deref())?;
    append_target_triple(&mut cmd, target_triple);
    if let Some(manifest_path) = manifest_path {
        cmd.arg("--manifest-path");
        cmd.arg(manifest_path);
    }
    cmd.arg("--");
    cmd.arg("-Zunpretty=expanded");
    cmd.current_dir(workdir);
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: format!("cargo +nightly rustc ({BUILD_SCRIPT_DECISION})"),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(CommandOutput {
        stdout: output.stdout,
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

fn capture_build_script_outputs(
    workdir: &Path,
    manifest_path: Option<&Path>,
    args: &BundleArgs,
    package_name: &str,
    target: &Target,
    target_triple: &str,
    package_id: &str,
) -> Result<(Vec<BuildScriptOutput>, bool)> {
    let mut cmd = Command::new("cargo");
    cmd.arg("+nightly");
    cmd.arg("build");
    cmd.arg("--message-format=json");
    cmd.arg("--color=never");
    cmd.arg("--package");
    cmd.arg(package_name);
    append_target_flags(&mut cmd, target)?;
    append_feature_flags(
        &mut cmd,
        args.features.as_deref(),
        args.all_features,
        args.no_default_features,
    );
    append_profile_flag(&mut cmd, args.profile.as_deref())?;
    append_target_triple(&mut cmd, target_triple);
    if let Some(manifest_path) = manifest_path {
        cmd.arg("--manifest-path");
        cmd.arg(manifest_path);
    }
    cmd.current_dir(workdir);
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: "cargo +nightly build".to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    let mut outputs = Vec::new();
    let mut build_script_used = false;
    for message in Message::parse_stream(Cursor::new(output.stdout)) {
        match message {
            Ok(Message::BuildScriptExecuted(script)) => {
                let entry = BuildScriptOutput {
                    package_id: script.package_id.repr.clone(),
                    linked_libs: script
                        .linked_libs
                        .into_iter()
                        .map(|item| item.to_string())
                        .collect(),
                    linked_paths: script
                        .linked_paths
                        .into_iter()
                        .map(|item| item.to_string())
                        .collect(),
                    cfgs: script.cfgs,
                    env: script.env,
                    out_dir: Some(script.out_dir.to_string()),
                };
                if script.package_id.repr == package_id {
                    build_script_used = true;
                }
                outputs.push(entry);
            }
            Ok(_) => {}
            Err(err) => {
                return Err(BundlerError::Parse(format!(
                    "failed to parse cargo JSON: {err}"
                )));
            }
        }
    }
    Ok((outputs, build_script_used))
}

fn bundle_workspace_members(
    metadata: &Metadata,
    workdir: &Path,
    manifest_path: Option<&Path>,
    args: &BundleArgs,
    target_package_id: &str,
    target_triple: &str,
) -> Result<(WorkspaceMetadata, Vec<Section>)> {
    let workspace_root = metadata.workspace_root.clone().into_std_path_buf();
    // Workspace metadata carries manifests/build.rs inline so compile can reconstruct layout.
    let workspace_manifest = fs::read_to_string(workspace_root.join("Cargo.toml")).ok();
    let mut members = Vec::new();
    let mut sections = Vec::new();
    for member_id in &metadata.workspace_members {
        if member_id.repr == target_package_id {
            continue;
        }
        let package = metadata
            .packages
            .iter()
            .find(|pkg| pkg.id == *member_id)
            .ok_or_else(|| BundlerError::Parse("workspace member missing".to_string()))?;
        let member_target = default_member_target(package)?;
        let expanded = run_cargo_rustc_expanded(
            workdir,
            manifest_path,
            args,
            package.name.as_str(),
            member_target,
            target_triple,
        )?;
        let section_name = format!("crate.{}.expanded.rs", package.name);
        sections.push(Section::utf8(&section_name, expanded.stdout));
        let manifest_path_std = package.manifest_path.clone().into_std_path_buf();
        let manifest = fs::read(&manifest_path_std)?;
        let package_root = package
            .manifest_path
            .parent()
            .ok_or_else(|| BundlerError::Parse("missing package root".to_string()))?
            .as_std_path()
            .to_path_buf();
        let manifest_rel_path = relative_path(&workspace_root, &manifest_path_std)?;
        let package_root_rel_path = relative_path(&workspace_root, &package_root)?;
        let target_src_rel_path =
            relative_path(&package_root, member_target.src_path.as_std_path())?;
        let build_rs_path = package_root.join("build.rs");
        let build_rs = fs::read(&build_rs_path).ok();
        let member = WorkspaceMember {
            name: package.name.clone(),
            package_root_rel_path,
            manifest_rel_path,
            target_kind: target_kind_string(member_target),
            target_name: member_target.name.clone(),
            target_src_rel_path,
            expanded_section: section_name,
            manifest: String::from_utf8(manifest)?,
            build_rs: build_rs.map(String::from_utf8).transpose()?,
            edition: package.edition.to_string(),
        };
        members.push(member);
    }
    let workspace_meta = WorkspaceMetadata {
        workspace_root: workspace_root.to_string_lossy().to_string(),
        workspace_manifest,
        members,
    };
    Ok((workspace_meta, sections))
}

fn default_member_target(package: &Package) -> Result<&Target> {
    let matches_kind = |target: &&Target, kind: &str| target.kind.iter().any(|k| k == kind);
    if let Some(lib) = package
        .targets
        .iter()
        .find(|target| matches_kind(target, "lib"))
    {
        return Ok(lib);
    }
    package
        .targets
        .first()
        .ok_or_else(|| BundlerError::Parse("workspace member has no targets".to_string()))
}

fn append_target_flags(cmd: &mut Command, target: &Target) -> Result<()> {
    let kind = target_kind_string(target);
    match kind.as_str() {
        "bin" => {
            cmd.arg("--bin");
            cmd.arg(&target.name);
        }
        "lib" => {
            cmd.arg("--lib");
        }
        "example" => {
            cmd.arg("--example");
            cmd.arg(&target.name);
        }
        "test" => {
            cmd.arg("--test");
            cmd.arg(&target.name);
        }
        "bench" => {
            cmd.arg("--bench");
            cmd.arg(&target.name);
        }
        other => {
            return Err(BundlerError::Parse(format!(
                "unsupported target kind: {other}"
            )));
        }
    }
    Ok(())
}

fn append_feature_flags(
    cmd: &mut Command,
    features: Option<&str>,
    all_features: bool,
    no_default_features: bool,
) {
    if let Some(features) = features {
        cmd.arg("--features");
        cmd.arg(features);
    }
    if all_features {
        cmd.arg("--all-features");
    }
    if no_default_features {
        cmd.arg("--no-default-features");
    }
}

fn append_profile_flag(cmd: &mut Command, profile: Option<&str>) -> Result<()> {
    match Profile::parse(profile) {
        Ok(Profile::Debug) => Ok(()),
        Ok(Profile::Release) => {
            cmd.arg("--release");
            Ok(())
        }
        Err(err) => Err(BundlerError::Parse(err)),
    }
}

fn append_target_triple(cmd: &mut Command, target_triple: &str) {
    if !target_triple.is_empty() && target_triple != "unknown" {
        cmd.arg("--target");
        cmd.arg(target_triple);
    }
}

fn parse_features(raw: Option<&str>) -> Vec<String> {
    raw.map(|value| {
        value
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

struct ClosedArtifacts {
    vendor_tarball: Vec<u8>,
    vendor_digest: String,
    cargo_config: String,
    preflight: Option<PreflightReport>,
}

struct VendorSnapshot {
    tarball: Vec<u8>,
    digest: String,
    config: String,
}

fn resolve_preflight_policy(args: &BundleArgs) -> Result<PreflightPolicy> {
    if args.ignore_preflight {
        if args.preflight != PreflightPolicy::Fail {
            return Err(BundlerError::Parse(
                "--ignore-preflight conflicts with --preflight".to_string(),
            ));
        }
        Ok(PreflightPolicy::Warn)
    } else {
        Ok(args.preflight)
    }
}

fn load_locked_metadata(
    workdir: &Path,
    manifest_path: Option<&Path>,
    args: &BundleArgs,
) -> Result<Metadata> {
    let mut cmd = Command::new("cargo");
    cmd.arg("metadata");
    cmd.arg("--format-version=1");
    cmd.arg("--color=never");
    cmd.arg("--locked");
    if let Some(manifest_path) = manifest_path {
        cmd.arg("--manifest-path");
        cmd.arg(manifest_path);
    }
    append_feature_flags(
        &mut cmd,
        args.features.as_deref(),
        args.all_features,
        args.no_default_features,
    );
    cmd.current_dir(workdir);
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: "cargo metadata --locked".to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn ensure_path_deps_within_workspace(metadata: &Metadata) -> Result<()> {
    let workspace_root = metadata.workspace_root.clone().into_std_path_buf();
    for package in &metadata.packages {
        if package.source.is_some() {
            continue;
        }
        let manifest_path = package.manifest_path.clone().into_std_path_buf();
        if !manifest_path.starts_with(&workspace_root) {
            return Err(BundlerError::Parse(format!(
                "path dependency outside workspace root: {} (workspace root: {})",
                manifest_path.to_string_lossy(),
                workspace_root.to_string_lossy()
            )));
        }
    }
    Ok(())
}

fn create_vendor_snapshot(
    manifest_path: Option<&Path>,
    args: &BundleArgs,
) -> Result<VendorSnapshot> {
    let temp_dir = TempDir::new()?;
    let vendor_root = temp_dir.path().join("vendor");
    fs::create_dir_all(&vendor_root)?;
    let mut cmd = Command::new("cargo");
    cmd.arg("vendor");
    cmd.arg("vendor");
    cmd.arg("--locked");
    if let Some(manifest_path) = manifest_path {
        cmd.arg("--manifest-path");
        cmd.arg(manifest_path);
    }
    append_feature_flags(
        &mut cmd,
        args.features.as_deref(),
        args.all_features,
        args.no_default_features,
    );
    cmd.current_dir(temp_dir.path());
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: "cargo vendor --locked".to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    let config = extract_vendor_config(&String::from_utf8_lossy(&output.stdout))?;
    let tarball = archive_vendor_dir(&vendor_root)?;
    let digest = sha256_hex(&tarball);
    Ok(VendorSnapshot {
        tarball,
        digest,
        config,
    })
}

fn extract_vendor_config(stdout: &str) -> Result<String> {
    let mut lines = Vec::new();
    let mut capture = false;
    for line in stdout.lines() {
        if line.trim_start().starts_with("[source") {
            capture = true;
        }
        if capture {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return Ok(default_vendor_config());
    }
    let mut config = lines.join("\n");
    config.push('\n');
    Ok(config)
}

fn default_vendor_config() -> String {
    let mut config = String::new();
    config.push_str("[source.crates-io]\n");
    config.push_str("replace-with = \"vendored-sources\"\n\n");
    config.push_str("[source.vendored-sources]\n");
    config.push_str("directory = \"vendor\"\n");
    config
}

fn archive_vendor_dir(path: &Path) -> Result<Vec<u8>> {
    let encoder = Encoder::new(Vec::new(), 0)?;
    let mut builder = Builder::new(encoder);
    builder
        .append_dir_all("vendor", path)
        .map_err(|err| BundlerError::Parse(format!("failed to archive vendor dir: {err}")))?;
    let encoder = builder
        .into_inner()
        .map_err(|err| BundlerError::Parse(format!("failed to finish archive: {err}")))?;
    let compressed = encoder.finish()?;
    Ok(compressed)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{:02x}", byte)).collect()
}

fn rustc_version() -> Result<String> {
    let output = Command::new("rustc")
        .arg("+nightly")
        .arg("--version")
        .output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: "rustc +nightly --version".to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

fn cargo_version() -> Result<String> {
    let output = Command::new("cargo")
        .arg("+nightly")
        .arg("--version")
        .output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: "cargo +nightly --version".to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

fn rustc_host_triple() -> Result<String> {
    let output = Command::new("rustc").arg("+nightly").arg("-vV").output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: "rustc +nightly -vV".to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    let stdout = String::from_utf8(output.stdout)?;
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("host: ") {
            return Ok(rest.trim().to_string());
        }
    }
    Err(BundlerError::Parse("host triple not found".to_string()))
}

fn relative_path(base: &Path, path: &Path) -> Result<String> {
    let rel = path
        .strip_prefix(base)
        .map_err(|_| BundlerError::Parse(format!("path {path:?} not under {base:?}")))?;
    Ok(rel.to_string_lossy().to_string())
}

fn target_kind_string(target: &Target) -> String {
    if target.kind.iter().any(|kind| kind == "bin") {
        "bin"
    } else if target.kind.iter().any(|kind| kind == "lib") {
        "lib"
    } else if target.kind.iter().any(|kind| kind == "example") {
        "example"
    } else if target.kind.iter().any(|kind| kind == "test") {
        "test"
    } else if target.kind.iter().any(|kind| kind == "bench") {
        "bench"
    } else {
        target
            .kind
            .first()
            .map(|kind| kind.as_str())
            .unwrap_or("unknown")
    }
    .to_string()
}

struct CommandOutput {
    stdout: Vec<u8>,
    stderr: String,
}

#[allow(dead_code)]
pub fn read_existing_bundle(path: &Path) -> Result<Bundle> {
    read_bundle(path)
}
