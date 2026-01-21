use crate::bundle_format::{read_bundle, Bundle};
use crate::cli::{CompileArgs, Profile};
use crate::error::{BundlerError, Result};
use crate::metadata::{BundleMeta, WorkspaceMetadata};
use cargo_metadata::diagnostic::DiagnosticLevel;
use cargo_metadata::Message;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

pub fn run(args: &CompileArgs) -> Result<()> {
    let profile = Profile::parse(args.profile.as_deref())
        .map_err(|err| BundlerError::Parse(err.to_string()))?;
    let bundle = read_bundle(&args.bundle_file)?;
    bundle.validate_required()?;
    let meta = load_meta(&bundle)?;
    let workspace = load_workspace(&bundle)?;

    let temp_dir = TempDir::new()?;
    let workspace_root = temp_dir.path();

    write_manifest_and_sources(workspace_root, &bundle, &meta, workspace.as_ref())?;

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
    if args.locked {
        cmd.arg("--locked");
    }
    if args.frozen {
        cmd.arg("--frozen");
    }
    cmd.current_dir(workspace_root);

    let output = cmd.output()?;
    if !output.status.success() {
        let mut stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let rendered = render_compiler_messages(&output.stdout);
        if !rendered.is_empty() {
            stderr.push_str("\n");
            stderr.push_str(&rendered);
        }
        return Err(BundlerError::CommandFailure {
            command: "cargo +nightly build".to_string(),
            status: output.status.code(),
            stderr,
        });
    }

    let executable = find_executable(&output.stdout, &meta)?;
    fs::copy(&executable, &args.out)?;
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
    if let Some(workspace) = workspace {
        if let Some(root_manifest) = workspace.workspace_manifest.as_ref() {
            if meta.manifest_rel_path != "Cargo.toml" {
                write_bytes(&workspace_root.join("Cargo.toml"), root_manifest.as_bytes())?;
            }
        }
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
                .ok_or_else(|| {
                    BundlerError::MissingSection(member.expanded_section.clone())
                })?;
            write_expanded_to_path(section, &member_src)?;
        }
    }
    Ok(())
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

fn prepare_expanded_source(bytes: &[u8]) -> Vec<u8> {
    let mut content = String::from_utf8_lossy(bytes).to_string();
    let mut prefix = String::new();
    if !content.contains("#![allow(internal_features)]") {
        prefix.push_str("#![allow(internal_features)]\n");
    }
    if !content.contains("#![feature(print_internals)]") {
        prefix.push_str("#![feature(print_internals)]\n");
    }
    if !prefix.is_empty() {
        prefix.push_str(&content);
        content = prefix;
    }
    content.into_bytes()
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
        "lib" => Err(BundlerError::Parse(
            "compile expects a binary target; lib bundles are not yet supported".to_string(),
        )),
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

fn find_executable(stdout: &[u8], meta: &BundleMeta) -> Result<PathBuf> {
    let mut executable = None;
    for message in Message::parse_stream(Cursor::new(stdout)) {
        match message {
            Ok(Message::CompilerArtifact(artifact)) => {
                if artifact.target.name == meta.target_name
                    && artifact.target.kind.iter().any(|kind| kind == "bin")
                {
                    if let Some(path) = artifact.executable {
                        executable = Some(path.into_std_path_buf());
                    }
                }
            }
            Ok(_) => {}
            Err(err) => {
                return Err(BundlerError::Parse(format!(
                    "failed to parse cargo JSON: {err}"
                )))
            }
        }
    }
    executable.ok_or_else(|| {
        BundlerError::Parse("unable to locate built executable".to_string())
    })
}

fn render_compiler_messages(stdout: &[u8]) -> String {
    let mut rendered = String::new();
    for message in Message::parse_stream(Cursor::new(stdout)) {
        if let Ok(Message::CompilerMessage(message)) = message {
            if message.message.level == DiagnosticLevel::Error {
                if let Some(text) = message.message.rendered {
                    rendered.push_str(&text);
                } else {
                    rendered.push_str(&message.message.message);
                    rendered.push('\n');
                }
            }
        }
    }
    rendered
}
