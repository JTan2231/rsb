use bundler::bundle;
use bundler::bundle_format::read_bundle;
use bundler::cli::{BundleArgs, CompileArgs, PreflightPolicy};
use bundler::compile;
use bundler::metadata::BundleMeta;
use bundler::preflight::PreflightReport;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::tempdir;

fn nightly_available() -> bool {
    Command::new("rustc")
        .arg("+nightly")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

fn out_path(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join("bundle.exe")
    } else {
        dir.join("bundle")
    }
}

#[test]
fn bundle_and_compile_single_crate() {
    if !nightly_available() {
        eprintln!("skipping: rustc +nightly not available");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    write_file(
        &root.join("Cargo.toml"),
        r#"[package]
name = "hello"
version = "0.1.0"
edition = "2021"
"#,
    );
    write_file(
        &root.join("src/lib.rs"),
        r#"pub fn message() -> &'static str {
    "hello"
}
"#,
    );
    write_file(
        &root.join("src/main.rs"),
        r#"fn main() {
    println!("{}", hello::message());
}
"#,
    );

    let bundle_path = root.join("bundle.rsb");
    let args = BundleArgs {
        path: Some(root.to_path_buf()),
        package: None,
        bin: None,
        lib: false,
        example: None,
        test: None,
        bench: None,
        features: None,
        all_features: false,
        no_default_features: false,
        profile: None,
        target: None,
        workspace: false,
        closed: false,
        preflight: PreflightPolicy::Fail,
        ignore_preflight: false,
        out: bundle_path.clone(),
    };
    bundle::run(&args).unwrap();

    let out_path = out_path(root);
    let compile_args = CompileArgs {
        bundle_file: bundle_path,
        out: out_path.clone(),
        target: None,
        profile: None,
        features: None,
        locked: false,
        frozen: false,
        allow_network: false,
        keep_temp: false,
    };
    compile::run(&compile_args).unwrap();

    let output = Command::new(&out_path).output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
}

#[test]
fn bundle_and_compile_workspace_member() {
    if !nightly_available() {
        eprintln!("skipping: rustc +nightly not available");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    write_file(
        &root.join("Cargo.toml"),
        r#"[workspace]
members = ["app", "util"]
"#,
    );
    write_file(
        &root.join("util/Cargo.toml"),
        r#"[package]
name = "util"
version = "0.1.0"
edition = "2021"

[lib]
name = "util"
"#,
    );
    write_file(
        &root.join("util/src/lib.rs"),
        r#"pub fn message() -> &'static str {
    "workspace"
}
"#,
    );
    write_file(
        &root.join("app/Cargo.toml"),
        r#"[package]
name = "app"
version = "0.1.0"
edition = "2021"

[dependencies]
util = { path = "../util" }
"#,
    );
    write_file(
        &root.join("app/src/main.rs"),
        r#"fn main() {
    println!("{}", util::message());
}
"#,
    );

    let bundle_path = root.join("bundle.rsb");
    let args = BundleArgs {
        path: Some(root.to_path_buf()),
        package: Some("app".to_string()),
        bin: None,
        lib: false,
        example: None,
        test: None,
        bench: None,
        features: None,
        all_features: false,
        no_default_features: false,
        profile: None,
        target: None,
        workspace: true,
        closed: false,
        preflight: PreflightPolicy::Fail,
        ignore_preflight: false,
        out: bundle_path.clone(),
    };
    bundle::run(&args).unwrap();

    let out_path = out_path(root);
    let compile_args = CompileArgs {
        bundle_file: bundle_path,
        out: out_path.clone(),
        target: None,
        profile: None,
        features: None,
        locked: false,
        frozen: false,
        allow_network: false,
        keep_temp: false,
    };
    compile::run(&compile_args).unwrap();

    let output = Command::new(&out_path).output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "workspace");
}

#[test]
fn bundle_and_compile_lib_only() {
    if !nightly_available() {
        eprintln!("skipping: rustc +nightly not available");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    write_file(
        &root.join("Cargo.toml"),
        r#"[package]
name = "libonly"
version = "0.1.0"
edition = "2021"
"#,
    );
    write_file(
        &root.join("src/lib.rs"),
        r#"pub fn value() -> i32 {
    42
}
"#,
    );

    let bundle_path = root.join("bundle.rsb");
    let args = BundleArgs {
        path: Some(root.to_path_buf()),
        package: None,
        bin: None,
        lib: false,
        example: None,
        test: None,
        bench: None,
        features: None,
        all_features: false,
        no_default_features: false,
        profile: None,
        target: None,
        workspace: false,
        closed: false,
        preflight: PreflightPolicy::Fail,
        ignore_preflight: false,
        out: bundle_path.clone(),
    };
    bundle::run(&args).unwrap();

    let out_path = root.join("libonly.rlib");
    let compile_args = CompileArgs {
        bundle_file: bundle_path,
        out: out_path.clone(),
        target: None,
        profile: None,
        features: None,
        locked: false,
        frozen: false,
        allow_network: false,
        keep_temp: false,
    };
    compile::run(&compile_args).unwrap();

    let metadata = fs::metadata(out_path).unwrap();
    assert!(metadata.len() > 0);
}

#[test]
fn bundle_closed_compile_offline() {
    if !nightly_available() {
        eprintln!("skipping: rustc +nightly not available");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    write_file(
        &root.join("Cargo.toml"),
        r#"[package]
name = "offline"
version = "0.1.0"
edition = "2021"
"#,
    );
    write_file(
        &root.join("src/main.rs"),
        r#"fn main() {
    println!("closed");
}
"#,
    );

    let bundle_path = root.join("bundle.rsb");
    let args = BundleArgs {
        path: Some(root.to_path_buf()),
        package: None,
        bin: None,
        lib: false,
        example: None,
        test: None,
        bench: None,
        features: None,
        all_features: false,
        no_default_features: false,
        profile: None,
        target: None,
        workspace: false,
        closed: true,
        preflight: PreflightPolicy::Off,
        ignore_preflight: false,
        out: bundle_path.clone(),
    };
    bundle::run(&args).unwrap();

    let bundle_file = read_bundle(&bundle_path).unwrap();
    let meta_section = bundle_file.require("meta.json").unwrap();
    let meta: BundleMeta = serde_json::from_str(&meta_section.decoded_string().unwrap()).unwrap();
    assert!(meta.closed);
    assert_eq!(meta.vendor_format.as_deref(), Some("tar.zst"));
    assert!(
        meta.vendor_digest
            .as_ref()
            .is_some_and(|value| !value.is_empty())
    );
    assert_eq!(meta.preflight_policy.as_deref(), Some("off"));
    assert!(bundle_file.get("vendor.tar.zst").is_some());
    assert!(bundle_file.get("cargo-config.toml").is_some());

    let out_path = out_path(root);
    let compile_args = CompileArgs {
        bundle_file: bundle_path,
        out: out_path.clone(),
        target: None,
        profile: None,
        features: None,
        locked: false,
        frozen: false,
        allow_network: false,
        keep_temp: false,
    };
    compile::run(&compile_args).unwrap();

    let output = Command::new(&out_path).output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "closed");
}

#[test]
fn bundle_closed_preflight_fail() {
    if !nightly_available() {
        eprintln!("skipping: rustc +nightly not available");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    write_file(
        &root.join("Cargo.toml"),
        r#"[package]
name = "preflight-fail"
version = "0.1.0"
edition = "2021"
"#,
    );
    write_file(
        &root.join("build.rs"),
        r#"fn main() {
    let _ = std::process::Command::new("bundler-preflight-missing-tool");
    let _ = std::env::var("BUNDLER_REQUIRED_ENV");
}
"#,
    );
    write_file(
        &root.join("src/lib.rs"),
        r#"pub fn value() -> i32 {
    7
}
"#,
    );

    let bundle_path = root.join("bundle.rsb");
    let args = BundleArgs {
        path: Some(root.to_path_buf()),
        package: None,
        bin: None,
        lib: false,
        example: None,
        test: None,
        bench: None,
        features: None,
        all_features: false,
        no_default_features: false,
        profile: None,
        target: None,
        workspace: false,
        closed: true,
        preflight: PreflightPolicy::Fail,
        ignore_preflight: false,
        out: bundle_path.clone(),
    };
    let err = bundle::run(&args).unwrap_err();
    let message = err.to_string();
    assert!(message.contains("preflight failed"));
    assert!(message.contains("bundler-preflight-missing-tool"));
}

#[test]
fn bundle_closed_preflight_warn_writes_report() {
    if !nightly_available() {
        eprintln!("skipping: rustc +nightly not available");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    write_file(
        &root.join("Cargo.toml"),
        r#"[package]
name = "preflight-warn"
version = "0.1.0"
edition = "2021"
"#,
    );
    write_file(
        &root.join("build.rs"),
        r#"fn main() {
    let _ = std::process::Command::new("bundler-preflight-missing-tool");
    let _ = std::env::var("BUNDLER_REQUIRED_ENV");
}
"#,
    );
    write_file(
        &root.join("src/lib.rs"),
        r#"pub fn value() -> i32 {
    9
}
"#,
    );

    let bundle_path = root.join("bundle.rsb");
    let args = BundleArgs {
        path: Some(root.to_path_buf()),
        package: None,
        bin: None,
        lib: false,
        example: None,
        test: None,
        bench: None,
        features: None,
        all_features: false,
        no_default_features: false,
        profile: None,
        target: None,
        workspace: false,
        closed: true,
        preflight: PreflightPolicy::Warn,
        ignore_preflight: false,
        out: bundle_path.clone(),
    };
    bundle::run(&args).unwrap();

    let bundle_file = read_bundle(&bundle_path).unwrap();
    let section = bundle_file
        .get("preflight.json")
        .expect("preflight.json missing");
    let report: PreflightReport = serde_json::from_str(&section.decoded_string().unwrap()).unwrap();
    assert_eq!(report.policy, "warn");
    assert!(
        report
            .missing
            .tools
            .contains(&"bundler-preflight-missing-tool".to_string())
    );
    assert!(
        report
            .missing
            .env
            .contains(&"BUNDLER_REQUIRED_ENV".to_string())
    );
}
