use crate::bundle_format::{Bundle, Section, read_bundle};
use crate::cli::{Profile, VerifyArgs};
use crate::error::{BundlerError, Result};
use crate::metadata::{BuildScriptOutput, BundleMeta, WorkspaceMember, WorkspaceMetadata};
use cargo_metadata::camino::Utf8PathBuf;
use cargo_metadata::diagnostic::DiagnosticLevel;
use cargo_metadata::{Message, Metadata, MetadataCommand, Package, Target};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

pub fn run(args: &VerifyArgs) -> Result<()> {
    let bundle = read_bundle(&args.bundle_file)?;
    bundle.validate_required()?;
    let meta = load_meta(&bundle)?;
    let workspace = load_workspace(&bundle)?;

    let (workdir, manifest_path_opt) = resolve_manifest_path(args.path.as_deref())?;
    let metadata = load_metadata(&workdir, manifest_path_opt.as_deref())?;
    let workspace_root = metadata.workspace_root.clone().into_std_path_buf();
    let manifest_path_full = workspace_root.join(PathBuf::from(&meta.manifest_rel_path));
    let package_root = workspace_root.join(PathBuf::from(&meta.package_root_rel_path));

    let package = resolve_package(&metadata, &manifest_path_full, &meta.package)?;
    resolve_target(package, &meta.target_kind, &meta.target_name)?;

    let mut mismatches = Vec::new();
    let context = VerifyContext {
        bundle: &bundle,
        metadata: &metadata,
        workdir: &workdir,
        manifest_path: manifest_path_opt.as_deref(),
        meta: &meta,
        workspace_root: &workspace_root,
    };

    compare_required_section_to_path(&bundle, "Cargo.toml", &manifest_path_full, &mut mismatches)?;
    let lock_path = if let Some(workspace) = workspace.as_ref() {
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
    compare_optional_section_to_path(&bundle, "Cargo.lock", &lock_path, &mut mismatches)?;
    compare_optional_section_to_path(
        &bundle,
        "build.rs",
        &package_root.join("build.rs"),
        &mut mismatches,
    )?;

    if package.edition.to_string() != meta.edition {
        mismatches.push(format!(
            "edition mismatch for package {} (bundle: {}, original: {})",
            meta.package, meta.edition, package.edition
        ));
    }

    let expanded = run_cargo_rustc_expanded(
        &workdir,
        manifest_path_opt.as_deref(),
        &meta.package,
        &meta.target_kind,
        &meta.target_name,
        &meta,
    )?;
    compare_section_bytes(
        &bundle,
        "src.expanded.rs",
        &expanded.stdout,
        &mut mismatches,
    )?;

    let mut diagnostics = expanded.stderr;
    if let Some(lib_target_name) = meta.lib_target_name.as_deref() {
        let lib_expanded = run_cargo_rustc_expanded(
            &workdir,
            manifest_path_opt.as_deref(),
            &meta.package,
            "lib",
            lib_target_name,
            &meta,
        )?;
        compare_section_bytes(
            &bundle,
            "lib.expanded.rs",
            &lib_expanded.stdout,
            &mut mismatches,
        )?;
        if !lib_expanded.stderr.is_empty() {
            if !diagnostics.is_empty() {
                diagnostics.push('\n');
            }
            diagnostics.push_str("lib expansion:\n");
            diagnostics.push_str(&lib_expanded.stderr);
        }
    }

    compare_diagnostics_section(&bundle, diagnostics, &mut mismatches)?;

    if let Some(workspace) = workspace.as_ref() {
        verify_workspace(&context, workspace, &mut mismatches)?;
    }

    verify_build_script_outputs(
        &context,
        &meta.package,
        &meta.target_kind,
        &meta.target_name,
        &package.id.repr,
        &mut mismatches,
    )?;

    if args.asm {
        if meta.target_kind == "lib" {
            return Err(BundlerError::Parse(
                "--asm is not supported for lib targets".to_string(),
            ));
        }
        if let Some(message) = verify_asm(
            &args.bundle_file,
            &workdir,
            manifest_path_opt.as_deref(),
            &meta,
        )? {
            mismatches.push(message);
        }
    }

    if mismatches.is_empty() {
        Ok(())
    } else {
        Err(BundlerError::VerificationFailed(mismatches.join("\n")))
    }
}

struct VerifyContext<'a> {
    bundle: &'a Bundle,
    metadata: &'a Metadata,
    workdir: &'a Path,
    manifest_path: Option<&'a Path>,
    meta: &'a BundleMeta,
    workspace_root: &'a Path,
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

fn resolve_package<'a>(
    metadata: &'a Metadata,
    manifest_path: &Path,
    name: &str,
) -> Result<&'a Package> {
    let by_manifest = metadata
        .packages
        .iter()
        .find(|pkg| pkg.manifest_path.as_std_path() == manifest_path);
    if let Some(pkg) = by_manifest {
        return Ok(pkg);
    }
    metadata
        .packages
        .iter()
        .find(|pkg| pkg.name == name)
        .ok_or_else(|| BundlerError::Parse(format!("package not found: {name}")))
}

fn resolve_target<'a>(package: &'a Package, kind: &str, name: &str) -> Result<&'a Target> {
    let matches_kind =
        |target: &&Target, target_kind: &str| target.kind.iter().any(|item| item == target_kind);
    let target = match kind {
        "lib" => package
            .targets
            .iter()
            .find(|target| matches_kind(target, "lib")),
        other => package
            .targets
            .iter()
            .find(|target| matches_kind(target, other) && target.name == name),
    };
    let target = target.ok_or_else(|| {
        BundlerError::Parse(format!(
            "target not found: {kind} {name} in package {}",
            package.name
        ))
    })?;
    if kind == "lib" && target.name != name {
        return Err(BundlerError::Parse(format!(
            "lib target name mismatch: bundle {name}, original {}",
            target.name
        )));
    }
    Ok(target)
}

fn compare_required_section_to_path(
    bundle: &Bundle,
    section_name: &str,
    path: &Path,
    mismatches: &mut Vec<String>,
) -> Result<()> {
    let section = bundle.require(section_name)?;
    compare_section_to_path(section_name, section, path, mismatches)
}

fn compare_optional_section_to_path(
    bundle: &Bundle,
    section_name: &str,
    path: &Path,
    mismatches: &mut Vec<String>,
) -> Result<()> {
    let section = bundle.get(section_name);
    match (section, fs::read(path)) {
        (Some(section), Ok(contents)) => {
            compare_bytes(
                section_name,
                &section.decoded_bytes()?,
                &contents,
                mismatches,
                path,
            );
            Ok(())
        }
        (Some(_), Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            mismatches.push(format!(
                "{section_name} present in bundle but missing at {}",
                path.display()
            ));
            Ok(())
        }
        (Some(_), Err(err)) => Err(err.into()),
        (None, Ok(_)) => {
            mismatches.push(format!(
                "{section_name} missing in bundle but present at {}",
                path.display()
            ));
            Ok(())
        }
        (None, Err(err)) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        (None, Err(err)) => Err(err.into()),
    }
}

fn compare_section_to_path(
    section_name: &str,
    section: &Section,
    path: &Path,
    mismatches: &mut Vec<String>,
) -> Result<()> {
    match fs::read(path) {
        Ok(contents) => {
            compare_bytes(
                section_name,
                &section.decoded_bytes()?,
                &contents,
                mismatches,
                path,
            );
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            mismatches.push(format!(
                "{section_name} present in bundle but missing at {}",
                path.display()
            ));
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

fn compare_bytes(
    section_name: &str,
    bundled: &[u8],
    original: &[u8],
    mismatches: &mut Vec<String>,
    path: &Path,
) {
    if bundled != original {
        mismatches.push(format!(
            "{section_name} differs from original at {} (bundle: {} bytes, original: {} bytes)",
            path.display(),
            bundled.len(),
            original.len()
        ));
    }
}

fn compare_section_bytes(
    bundle: &Bundle,
    section_name: &str,
    expected: &[u8],
    mismatches: &mut Vec<String>,
) -> Result<()> {
    let section = bundle.require(section_name)?;
    let bundled = section.decoded_bytes()?;
    if bundled != expected {
        mismatches.push(format!(
            "{section_name} differs from re-expansion (bundle: {} bytes, original: {} bytes)",
            bundled.len(),
            expected.len()
        ));
    }
    Ok(())
}

fn compare_diagnostics_section(
    bundle: &Bundle,
    expected: String,
    mismatches: &mut Vec<String>,
) -> Result<()> {
    let expected_norm = normalize_diagnostics(&expected);
    let section = bundle.get("diagnostics.txt");
    if expected_norm.is_empty() {
        if let Some(section) = section {
            let bundled = section.decoded_string()?;
            let bundled_norm = normalize_diagnostics(&bundled);
            if !bundled_norm.is_empty() {
                mismatches.push(
                    "diagnostics.txt present in bundle but no diagnostics emitted".to_string(),
                );
            }
        }
        return Ok(());
    }
    let section = match section {
        Some(section) => section,
        None => {
            mismatches
                .push("diagnostics.txt missing in bundle but diagnostics emitted".to_string());
            return Ok(());
        }
    };
    let bundled = section.decoded_string()?;
    let bundled_norm = normalize_diagnostics(&bundled);
    if bundled_norm != expected_norm {
        mismatches.push("diagnostics.txt differs from re-expansion output".to_string());
    }
    Ok(())
}

fn run_cargo_rustc_expanded(
    workdir: &Path,
    manifest_path: Option<&Path>,
    package_name: &str,
    target_kind: &str,
    target_name: &str,
    meta: &BundleMeta,
) -> Result<CommandOutput> {
    let mut cmd = Command::new("cargo");
    cmd.arg("+nightly");
    cmd.arg("rustc");
    cmd.arg("--color=never");
    cmd.arg("--package");
    cmd.arg(package_name);
    append_target_flags(&mut cmd, target_kind, target_name)?;
    append_feature_flags(&mut cmd, meta);
    append_profile_flag(&mut cmd, meta)?;
    if !meta.target_triple.is_empty() && meta.target_triple != "unknown" {
        cmd.arg("--target");
        cmd.arg(&meta.target_triple);
    }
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
            command: "cargo +nightly rustc -Zunpretty=expanded".to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(CommandOutput {
        stdout: output.stdout,
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

fn append_target_flags(cmd: &mut Command, kind: &str, name: &str) -> Result<()> {
    match kind {
        "bin" => {
            cmd.arg("--bin");
            cmd.arg(name);
        }
        "lib" => {
            cmd.arg("--lib");
        }
        "example" => {
            cmd.arg("--example");
            cmd.arg(name);
        }
        "test" => {
            cmd.arg("--test");
            cmd.arg(name);
        }
        "bench" => {
            cmd.arg("--bench");
            cmd.arg(name);
        }
        other => {
            return Err(BundlerError::Parse(format!(
                "unsupported target kind: {other}"
            )));
        }
    }
    Ok(())
}

fn append_feature_flags(cmd: &mut Command, meta: &BundleMeta) {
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

fn append_profile_flag(cmd: &mut Command, meta: &BundleMeta) -> Result<()> {
    match Profile::parse(Some(&meta.profile)) {
        Ok(Profile::Debug) => Ok(()),
        Ok(Profile::Release) => {
            cmd.arg("--release");
            Ok(())
        }
        Err(err) => Err(BundlerError::Parse(err)),
    }
}

fn verify_workspace(
    ctx: &VerifyContext,
    workspace: &WorkspaceMetadata,
    mismatches: &mut Vec<String>,
) -> Result<()> {
    let workspace_manifest_path = ctx.workspace_root.join("Cargo.toml");
    match (
        workspace.workspace_manifest.as_ref(),
        fs::read(&workspace_manifest_path),
    ) {
        (Some(manifest), Ok(contents)) => {
            if manifest.as_bytes() != contents {
                mismatches.push(format!(
                    "workspace Cargo.toml differs from original at {}",
                    workspace_manifest_path.display()
                ));
            }
        }
        (Some(_), Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            mismatches.push(format!(
                "workspace Cargo.toml present in bundle but missing at {}",
                workspace_manifest_path.display()
            ));
        }
        (None, Ok(_)) => {
            mismatches.push(format!(
                "workspace Cargo.toml missing in bundle but present at {}",
                workspace_manifest_path.display()
            ));
        }
        (None, Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
        (Some(_), Err(err)) => return Err(err.into()),
        (None, Err(err)) => return Err(err.into()),
    }

    for member in &workspace.members {
        verify_workspace_member(ctx, member, mismatches)?;
    }
    Ok(())
}

fn verify_workspace_member(
    ctx: &VerifyContext,
    member: &WorkspaceMember,
    mismatches: &mut Vec<String>,
) -> Result<()> {
    let member_manifest_path = ctx
        .workspace_root
        .join(PathBuf::from(&member.manifest_rel_path));
    let package_root = ctx
        .workspace_root
        .join(PathBuf::from(&member.package_root_rel_path));
    match fs::read(&member_manifest_path) {
        Ok(contents) => {
            if member.manifest.as_bytes() != contents {
                mismatches.push(format!(
                    "workspace member {} manifest differs at {}",
                    member.name,
                    member_manifest_path.display()
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            mismatches.push(format!(
                "workspace member {} manifest missing at {}",
                member.name,
                member_manifest_path.display()
            ));
        }
        Err(err) => return Err(err.into()),
    }

    let build_rs_path = package_root.join("build.rs");
    match (member.build_rs.as_ref(), fs::read(&build_rs_path)) {
        (Some(contents), Ok(actual)) => {
            if contents.as_bytes() != actual {
                mismatches.push(format!(
                    "workspace member {} build.rs differs at {}",
                    member.name,
                    build_rs_path.display()
                ));
            }
        }
        (Some(_), Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            mismatches.push(format!(
                "workspace member {} build.rs missing at {}",
                member.name,
                build_rs_path.display()
            ));
        }
        (Some(_), Err(err)) => return Err(err.into()),
        (None, Ok(_)) => {
            mismatches.push(format!(
                "workspace member {} build.rs missing in bundle but present at {}",
                member.name,
                build_rs_path.display()
            ));
        }
        (None, Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
        (None, Err(err)) => return Err(err.into()),
    }

    if let Some(package) = find_package_by_manifest(ctx.metadata, &member_manifest_path) {
        if package.edition.to_string() != member.edition {
            mismatches.push(format!(
                "workspace member {} edition mismatch (bundle: {}, original: {})",
                member.name, member.edition, package.edition
            ));
        }
        if let Err(err) = resolve_target(package, &member.target_kind, &member.target_name) {
            mismatches.push(err.to_string());
        }
    } else {
        mismatches.push(format!(
            "workspace member {} missing in cargo metadata (manifest {})",
            member.name,
            member_manifest_path.display()
        ));
    }

    let expanded = run_cargo_rustc_expanded(
        ctx.workdir,
        ctx.manifest_path,
        &member.name,
        &member.target_kind,
        &member.target_name,
        ctx.meta,
    )?;
    let section = ctx
        .bundle
        .get(&member.expanded_section)
        .ok_or_else(|| BundlerError::MissingSection(member.expanded_section.clone()))?;
    let bundled = section.decoded_bytes()?;
    if bundled != expanded.stdout {
        mismatches.push(format!(
            "workspace member {} expansion differs ({})",
            member.name, member.expanded_section
        ));
    }
    Ok(())
}

fn find_package_by_manifest<'a>(
    metadata: &'a Metadata,
    manifest_path: &Path,
) -> Option<&'a Package> {
    metadata
        .packages
        .iter()
        .find(|pkg| pkg.manifest_path.as_std_path() == manifest_path)
}

fn verify_build_script_outputs(
    ctx: &VerifyContext,
    package_name: &str,
    target_kind: &str,
    target_name: &str,
    package_id: &str,
    mismatches: &mut Vec<String>,
) -> Result<()> {
    let bundle_section = ctx.bundle.get("build-script.json");
    let (mut outputs, build_script_used) = capture_build_script_outputs(
        ctx.workdir,
        ctx.manifest_path,
        package_name,
        target_kind,
        target_name,
        ctx.meta,
        package_id,
    )?;
    if build_script_used != ctx.meta.build_rs_used {
        mismatches.push(format!(
            "build.rs usage mismatch (bundle: {}, original: {})",
            ctx.meta.build_rs_used, build_script_used
        ));
    }

    let mut bundled_outputs = if let Some(section) = bundle_section {
        let json = section.decoded_string()?;
        serde_json::from_str::<Vec<BuildScriptOutput>>(&json)?
    } else {
        Vec::new()
    };

    let bundled_outputs_present = !bundled_outputs.is_empty();
    if ctx.meta.build_script_outputs_present != bundled_outputs_present {
        mismatches.push(format!(
            "build-script.json presence mismatch (bundle meta: {}, section: {})",
            ctx.meta.build_script_outputs_present, bundled_outputs_present
        ));
    }

    normalize_build_script_outputs(&mut outputs);
    normalize_build_script_outputs(&mut bundled_outputs);
    if outputs.is_empty() && bundled_outputs.is_empty() {
        return Ok(());
    }
    if !build_script_outputs_equal(&outputs, &bundled_outputs) {
        mismatches.push("build-script.json differs from re-run output".to_string());
    }
    Ok(())
}

fn capture_build_script_outputs(
    workdir: &Path,
    manifest_path: Option<&Path>,
    package_name: &str,
    target_kind: &str,
    target_name: &str,
    meta: &BundleMeta,
    package_id: &str,
) -> Result<(Vec<BuildScriptOutput>, bool)> {
    let mut cmd = Command::new("cargo");
    cmd.arg("+nightly");
    cmd.arg("build");
    cmd.arg("--message-format=json");
    cmd.arg("--color=never");
    cmd.arg("--package");
    cmd.arg(package_name);
    append_target_flags(&mut cmd, target_kind, target_name)?;
    append_feature_flags(&mut cmd, meta);
    append_profile_flag(&mut cmd, meta)?;
    if !meta.target_triple.is_empty() && meta.target_triple != "unknown" {
        cmd.arg("--target");
        cmd.arg(&meta.target_triple);
    }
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

fn normalize_build_script_outputs(outputs: &mut [BuildScriptOutput]) {
    for output in outputs.iter_mut() {
        output.linked_libs.sort();
        output.linked_paths = output
            .linked_paths
            .iter()
            .map(|value| normalize_build_output_path(value))
            .collect();
        output.linked_paths.sort();
        output.cfgs.sort();
        output.env = output
            .env
            .iter()
            .map(|(key, value)| (key.clone(), normalize_build_output_path(value)))
            .collect();
        output.env.sort_by(|left, right| {
            let key = left.0.cmp(&right.0);
            if key == std::cmp::Ordering::Equal {
                left.1.cmp(&right.1)
            } else {
                key
            }
        });
        output.out_dir = output.out_dir.as_deref().map(normalize_build_output_path);
    }
    outputs.sort_by(|left, right| {
        let id = left.package_id.cmp(&right.package_id);
        if id != std::cmp::Ordering::Equal {
            return id;
        }
        left.out_dir.cmp(&right.out_dir)
    });
}

fn build_script_outputs_equal(left: &[BuildScriptOutput], right: &[BuildScriptOutput]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter().zip(right.iter()).all(|(left, right)| {
        left.package_id == right.package_id
            && left.linked_libs == right.linked_libs
            && left.linked_paths == right.linked_paths
            && left.cfgs == right.cfgs
            && left.env == right.env
            && left.out_dir == right.out_dir
    })
}

fn verify_asm(
    bundle_path: &Path,
    workdir: &Path,
    manifest_path: Option<&Path>,
    meta: &BundleMeta,
) -> Result<Option<String>> {
    let original_artifact = build_original_artifact(workdir, manifest_path, meta)?;
    let temp_dir = TempDir::new()?;
    let bundled_artifact = temp_dir.path().join("bundled-artifact");
    let compile_args = crate::cli::CompileArgs {
        bundle_file: bundle_path.to_path_buf(),
        out: bundled_artifact.clone(),
        target: None,
        profile: Some(meta.profile.clone()),
        features: None,
        locked: false,
        frozen: false,
        allow_network: false,
        keep_temp: false,
    };
    crate::compile::run(&compile_args)?;

    let objdump = find_objdump_path()?;
    let original_asm = disassemble(&objdump, &original_artifact)?;
    let bundled_asm = disassemble(&objdump, &bundled_artifact)?;
    let original_norm = normalize_asm(&original_asm);
    let bundled_norm = normalize_asm(&bundled_asm);
    if original_norm != bundled_norm {
        return Ok(Some(
            "normalized asm differs between original and bundled artifacts".to_string(),
        ));
    }
    Ok(None)
}

fn build_original_artifact(
    workdir: &Path,
    manifest_path: Option<&Path>,
    meta: &BundleMeta,
) -> Result<PathBuf> {
    let mut cmd = Command::new("cargo");
    cmd.arg("+nightly");
    cmd.arg("build");
    cmd.arg("--message-format=json");
    cmd.arg("--color=never");
    cmd.arg("--package");
    cmd.arg(&meta.package);
    append_target_flags(&mut cmd, &meta.target_kind, &meta.target_name)?;
    append_feature_flags(&mut cmd, meta);
    append_profile_flag(&mut cmd, meta)?;
    if !meta.target_triple.is_empty() && meta.target_triple != "unknown" {
        cmd.arg("--target");
        cmd.arg(&meta.target_triple);
    }
    if let Some(manifest_path) = manifest_path {
        cmd.arg("--manifest-path");
        cmd.arg(manifest_path);
    }
    cmd.current_dir(workdir);
    let output = cmd.output()?;
    if !output.status.success() {
        let mut stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let rendered = render_compiler_messages(&output.stdout);
        if !rendered.is_empty() {
            stderr.push('\n');
            stderr.push_str(&rendered);
        }
        return Err(BundlerError::CommandFailure {
            command: "cargo +nightly build".to_string(),
            status: output.status.code(),
            stderr,
        });
    }
    find_output_artifact(&output.stdout, meta)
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

fn find_objdump_path() -> Result<PathBuf> {
    let sysroot = rustc_sysroot()?;
    let host = rustc_host_triple()?;
    let bin_name = if cfg!(windows) {
        "llvm-objdump.exe"
    } else {
        "llvm-objdump"
    };
    let candidate = sysroot
        .join("lib")
        .join("rustlib")
        .join(host)
        .join("bin")
        .join(bin_name);
    if candidate.exists() {
        return Ok(candidate);
    }
    if Command::new("llvm-objdump")
        .arg("--version")
        .output()
        .is_ok()
    {
        return Ok(PathBuf::from("llvm-objdump"));
    }
    Err(BundlerError::Parse(
        "llvm-objdump not found; install with rustup component add llvm-tools-preview".to_string(),
    ))
}

fn rustc_sysroot() -> Result<PathBuf> {
    let output = Command::new("rustc")
        .arg("+nightly")
        .arg("--print")
        .arg("sysroot")
        .output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: "rustc +nightly --print sysroot".to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(PathBuf::from(
        String::from_utf8(output.stdout)?.trim().to_string(),
    ))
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

fn disassemble(objdump: &Path, binary: &Path) -> Result<Vec<u8>> {
    let output = Command::new(objdump)
        .arg("-d")
        .arg("--no-show-raw-insn")
        .arg("--demangle")
        .arg(binary)
        .output()?;
    if !output.status.success() {
        return Err(BundlerError::CommandFailure {
            command: format!("{:?} -d --no-show-raw-insn --demangle", objdump),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(output.stdout)
}

fn normalize_asm(data: &[u8]) -> String {
    let content = String::from_utf8_lossy(data);
    let mut normalized = String::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(".file")
            || trimmed.starts_with(".loc")
            || trimmed.starts_with(".cfi")
            || trimmed.starts_with(".ident")
            || trimmed.starts_with(".section")
        {
            continue;
        }
        let mut line = strip_address_prefix(trimmed);
        line = normalize_hash_suffix(&line);
        line = normalize_local_labels(&line);
        normalized.push_str(&line);
        normalized.push('\n');
    }
    normalized
}

fn normalize_diagnostics(value: &str) -> String {
    let mut normalized = String::new();
    for line in value.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("Compiling ")
            || trimmed.starts_with("Finished `")
            || trimmed.starts_with("Running ")
        {
            continue;
        }
        normalized.push_str(trimmed);
        normalized.push('\n');
    }
    normalized
}

fn normalize_build_output_path(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let segments: Vec<String> = value
        .replace('\\', "/")
        .split('/')
        .map(|segment| segment.to_string())
        .collect();
    let mut normalized = Vec::with_capacity(segments.len());
    let mut idx = 0;
    while idx < segments.len() {
        if segments[idx] == "target" && idx + 2 < segments.len() {
            let next = &segments[idx + 2];
            let candidate = &segments[idx + 1];
            if (next == "debug" || next == "release") && candidate.contains('-') {
                normalized.push("target".to_string());
                idx += 2;
                continue;
            }
        }
        let segment = &segments[idx];
        if segment == "build"
            && idx + 1 < segments.len()
            && let Some(rewrite) = normalize_build_hash_segment(&segments[idx + 1])
        {
            normalized.push("build".to_string());
            normalized.push(rewrite);
            idx += 2;
            continue;
        }
        normalized.push(segment.clone());
        idx += 1;
    }
    normalized.join("/")
}

fn normalize_build_hash_segment(segment: &str) -> Option<String> {
    let (name, hash) = segment.rsplit_once('-')?;
    if hash.len() < 8 || !hash.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("{name}-HASH"))
}

fn strip_address_prefix(line: &str) -> String {
    let trimmed = line.trim_start();
    if let Some(idx) = trimmed.find(':') {
        let (prefix, rest) = trimmed.split_at(idx);
        if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_hexdigit()) {
            return rest[1..].trim_start().to_string();
        }
    }
    trimmed.to_string()
}

fn normalize_hash_suffix(line: &str) -> String {
    let mut output = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        output.push(ch);
        if ch == ':' {
            continue;
        }
        if ch == 'h' && output.ends_with("::h") {
            let mut hex = String::new();
            while let Some(peek) = chars.peek() {
                if peek.is_ascii_hexdigit() {
                    hex.push(*peek);
                    chars.next();
                } else {
                    break;
                }
            }
            if hex.len() >= 16 {
                output.push_str("HASH");
            } else {
                output.push_str(&hex);
            }
        }
    }
    output
}

fn normalize_local_labels(line: &str) -> String {
    let mut output = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '.' && chars.peek() == Some(&'L') {
            output.push('.');
            output.push('L');
            chars.next();
            while let Some(peek) = chars.peek() {
                if peek.is_ascii_alphanumeric() || *peek == '_' {
                    chars.next();
                } else {
                    break;
                }
            }
            continue;
        }
        output.push(ch);
    }
    output
}

struct CommandOutput {
    stdout: Vec<u8>,
    stderr: String,
}
