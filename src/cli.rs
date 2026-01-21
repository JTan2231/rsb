use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(name = "bundler", version, about = "Bundle and compile Rust crates.")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    #[command(about = "Bundle a crate into a BUNDLE/1 file (requires nightly).")]
    Bundle(BundleArgs),
    #[command(about = "Compile a bundle into a binary or library using Cargo.")]
    Compile(CompileArgs),
    #[command(about = "Verify a bundle against original sources (requires nightly).")]
    Verify(VerifyArgs),
}

#[derive(Debug, Args, Clone)]
pub struct BundleArgs {
    #[arg(value_name = "PATH")]
    pub path: Option<PathBuf>,
    #[arg(long)]
    pub package: Option<String>,
    #[arg(long)]
    pub bin: Option<String>,
    #[arg(long)]
    pub lib: bool,
    #[arg(long)]
    pub example: Option<String>,
    #[arg(long)]
    pub test: Option<String>,
    #[arg(long)]
    pub bench: Option<String>,
    #[arg(long)]
    pub features: Option<String>,
    #[arg(long)]
    pub all_features: bool,
    #[arg(long)]
    pub no_default_features: bool,
    #[arg(long)]
    pub profile: Option<String>,
    #[arg(long)]
    pub target: Option<String>,
    #[arg(long)]
    pub workspace: bool,
    #[arg(long)]
    pub closed: bool,
    #[arg(long, value_enum, default_value_t = PreflightPolicy::Fail)]
    pub preflight: PreflightPolicy,
    #[arg(long)]
    pub ignore_preflight: bool,
    #[arg(long, default_value = "bundle.rsb")]
    pub out: PathBuf,
}

#[derive(Debug, Args, Clone)]
pub struct CompileArgs {
    #[arg(value_name = "BUNDLE_FILE")]
    pub bundle_file: PathBuf,
    #[arg(long)]
    pub out: PathBuf,
    #[arg(long)]
    pub target: Option<String>,
    #[arg(long)]
    pub profile: Option<String>,
    #[arg(long)]
    pub features: Option<String>,
    #[arg(long)]
    pub locked: bool,
    #[arg(long)]
    pub frozen: bool,
    #[arg(long)]
    pub allow_network: bool,
    #[arg(long)]
    pub keep_temp: bool,
}

#[derive(Debug, Args, Clone)]
pub struct VerifyArgs {
    #[arg(value_name = "BUNDLE_FILE")]
    pub bundle_file: PathBuf,
    #[arg(long, value_name = "PATH")]
    pub path: Option<PathBuf>,
    #[arg(long)]
    pub asm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Debug,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PreflightPolicy {
    Fail,
    Warn,
    Off,
}

impl PreflightPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            PreflightPolicy::Fail => "fail",
            PreflightPolicy::Warn => "warn",
            PreflightPolicy::Off => "off",
        }
    }
}

impl Profile {
    pub fn parse(raw: Option<&str>) -> Result<Profile, String> {
        match raw {
            None => Ok(Profile::Debug),
            Some("debug") => Ok(Profile::Debug),
            Some("release") => Ok(Profile::Release),
            Some(other) => Err(format!("invalid profile: {other}")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Profile::Debug => "debug",
            Profile::Release => "release",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetRequest {
    Bin(String),
    Lib,
    Example(String),
    Test(String),
    Bench(String),
}

impl BundleArgs {
    pub fn target_request(&self) -> Result<Option<TargetRequest>, String> {
        let mut selected = Vec::new();
        if let Some(name) = self.bin.clone() {
            selected.push(TargetRequest::Bin(name));
        }
        if self.lib {
            selected.push(TargetRequest::Lib);
        }
        if let Some(name) = self.example.clone() {
            selected.push(TargetRequest::Example(name));
        }
        if let Some(name) = self.test.clone() {
            selected.push(TargetRequest::Test(name));
        }
        if let Some(name) = self.bench.clone() {
            selected.push(TargetRequest::Bench(name));
        }
        if selected.len() > 1 {
            return Err("select only one of --bin/--lib/--example/--test/--bench".to_string());
        }
        Ok(selected.pop())
    }
}
