use bundler::bundle;
use bundler::cli::{BundleArgs, CompileArgs};
use bundler::compile;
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
        keep_temp: false,
    };
    compile::run(&compile_args).unwrap();

    let metadata = fs::metadata(out_path).unwrap();
    assert!(metadata.len() > 0);
}
