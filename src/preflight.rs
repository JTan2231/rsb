use crate::cli::PreflightPolicy;
use crate::error::Result;
use crate::metadata::BuildScriptOutput;
use cargo_metadata::{DependencyKind, Metadata};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PreflightReport {
    pub version: u8,
    pub policy: String,
    pub requirements: PreflightRequirements,
    pub missing: PreflightMissing,
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct PreflightRequirements {
    pub tools: Vec<String>,
    pub env: Vec<String>,
    pub libs: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct PreflightMissing {
    pub tools: Vec<String>,
    pub env: Vec<String>,
    pub libs: Vec<String>,
}

impl PreflightReport {
    pub fn has_missing(&self) -> bool {
        !(self.missing.tools.is_empty()
            && self.missing.env.is_empty()
            && self.missing.libs.is_empty())
    }
}

pub fn evaluate(
    policy: PreflightPolicy,
    metadata: &Metadata,
    workspace_root: &Path,
    build_script_outputs: &[BuildScriptOutput],
) -> Result<PreflightReport> {
    if policy == PreflightPolicy::Off {
        return Ok(PreflightReport {
            version: 1,
            policy: policy.as_str().to_string(),
            requirements: PreflightRequirements::default(),
            missing: PreflightMissing::default(),
            notes: vec!["preflight disabled".to_string()],
        });
    }

    let mut tools = BTreeSet::new();
    let mut env_vars = BTreeSet::new();
    let mut libs = BTreeSet::new();
    let mut notes = Vec::new();

    for output in build_script_outputs {
        for lib in &output.linked_libs {
            libs.insert(lib.clone());
        }
    }

    let mut linked_paths = BTreeSet::new();
    for output in build_script_outputs {
        for path in &output.linked_paths {
            linked_paths.insert(path.clone());
        }
    }

    for package in &metadata.packages {
        if let Some(links) = package.links.as_ref() {
            libs.insert(links.clone());
        }
        for dependency in &package.dependencies {
            if dependency.kind != DependencyKind::Build {
                continue;
            }
            if let Some(tool) = tool_from_build_dep(&dependency.name) {
                tools.insert(tool.to_string());
            }
        }
    }

    let mut build_scripts = Vec::new();
    for package in &metadata.packages {
        let manifest_path = package.manifest_path.clone().into_std_path_buf();
        if !manifest_path.starts_with(workspace_root) {
            continue;
        }
        if package.source.is_some() {
            continue;
        }
        let Some(package_root) = manifest_path.parent() else {
            continue;
        };
        let build_rs = package_root.join("build.rs");
        if build_rs.exists() {
            build_scripts.push(build_rs);
        }
    }

    for path in build_scripts {
        scan_build_script(&path, &mut tools, &mut env_vars, &mut notes)?;
    }

    if tools
        .iter()
        .any(|tool| matches!(tool.as_str(), "git" | "curl" | "wget"))
    {
        notes.push("network-capable tools detected in build scripts".to_string());
    }

    let mut missing_tools = Vec::new();
    for tool in &tools {
        if !tool_exists(tool) {
            missing_tools.push(tool.clone());
        }
    }

    let mut missing_env = Vec::new();
    for key in &env_vars {
        if std::env::var_os(key).is_none() {
            missing_env.push(key.clone());
        }
    }

    let mut missing_libs = Vec::new();
    let mut missing_paths = Vec::new();
    for path in &linked_paths {
        let path = PathBuf::from(path);
        if !path.exists() {
            missing_paths.push(path);
        }
    }
    if !missing_paths.is_empty() && !libs.is_empty() {
        missing_libs = libs.iter().cloned().collect();
        let missing = missing_paths
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        notes.push(format!("missing linked library paths: {missing}"));
    } else if !libs.is_empty() {
        notes.push("native libraries detected; presence not validated".to_string());
    }

    let requirements = PreflightRequirements {
        tools: tools.iter().cloned().collect(),
        env: env_vars.iter().cloned().collect(),
        libs: libs.iter().cloned().collect(),
    };
    let missing = PreflightMissing {
        tools: missing_tools,
        env: missing_env,
        libs: missing_libs,
    };

    Ok(PreflightReport {
        version: 1,
        policy: policy.as_str().to_string(),
        requirements,
        missing,
        notes,
    })
}

fn tool_from_build_dep(name: &str) -> Option<&'static str> {
    match name {
        "cc" => Some("cc"),
        "bindgen" => Some("bindgen"),
        "cmake" => Some("cmake"),
        "pkg-config" => Some("pkg-config"),
        "nasm" => Some("nasm"),
        "vcpkg" => Some("vcpkg"),
        _ => None,
    }
}

fn scan_build_script(
    path: &Path,
    tools: &mut BTreeSet<String>,
    env_vars: &mut BTreeSet<String>,
    notes: &mut Vec<String>,
) -> Result<()> {
    let contents = fs::read_to_string(path)?;
    for line in contents.lines() {
        if let Some(tool) = extract_string_literal_after(line, "Command::new(") {
            tools.insert(tool);
        }
        if let Some(name) = extract_string_literal_after(line, "env::var(") {
            env_vars.insert(name);
        }
        if let Some(name) = extract_string_literal_after(line, "env::var_os(") {
            env_vars.insert(name);
        }
        if let Some(name) = extract_string_literal_after(line, "std::env::var(") {
            env_vars.insert(name);
        }
        if let Some(name) = extract_string_literal_after(line, "std::env::var_os(") {
            env_vars.insert(name);
        }
    }
    if contents.contains("http://") || contents.contains("https://") {
        notes.push(format!(
            "build script references URLs ({})",
            path.to_string_lossy()
        ));
    }
    Ok(())
}

fn extract_string_literal_after(line: &str, needle: &str) -> Option<String> {
    let start = line.find(needle)? + needle.len();
    let rest = &line[start..];
    let quote_start = rest.find('"')? + start;
    let rest = &line[quote_start + 1..];
    let quote_end = rest.find('"')?;
    Some(rest[..quote_end].to_string())
}

fn tool_exists(tool: &str) -> bool {
    let path = Path::new(tool);
    if path.is_absolute() || tool.contains(std::path::MAIN_SEPARATOR) {
        return path.exists();
    }
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    #[cfg(windows)]
    let extensions: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_default()
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(|ext| ext.to_string())
        .collect();
    #[cfg(not(windows))]
    let extensions = vec!["".to_string()];

    for dir in std::env::split_paths(&paths) {
        for ext in &extensions {
            let candidate = dir.join(format!("{tool}{ext}"));
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

pub fn format_preflight_failure(report: &PreflightReport) -> String {
    let mut lines = Vec::new();
    if !report.missing.tools.is_empty() {
        lines.push(format!(
            "missing tools: {}",
            report.missing.tools.join(", ")
        ));
    }
    if !report.missing.env.is_empty() {
        lines.push(format!(
            "missing env vars: {}",
            report.missing.env.join(", ")
        ));
    }
    if !report.missing.libs.is_empty() {
        lines.push(format!(
            "missing native libs: {}",
            report.missing.libs.join(", ")
        ));
    }
    if !report.notes.is_empty() {
        lines.push(format!("notes: {}", report.notes.join("; ")));
    }
    if lines.is_empty() {
        return "preflight failed with unknown requirements".to_string();
    }
    format!("preflight failed: {}", lines.join(" | "))
}

pub fn summarize_preflight(report: &PreflightReport) -> String {
    let mut lines = Vec::new();
    if report.has_missing() {
        lines.push("preflight missing requirements".to_string());
    }
    if !report.missing.tools.is_empty() {
        lines.push(format!("tools: {}", report.missing.tools.join(", ")));
    }
    if !report.missing.env.is_empty() {
        lines.push(format!("env: {}", report.missing.env.join(", ")));
    }
    if !report.missing.libs.is_empty() {
        lines.push(format!("libs: {}", report.missing.libs.join(", ")));
    }
    if !report.notes.is_empty() {
        lines.push(format!("notes: {}", report.notes.join("; ")));
    }
    if lines.is_empty() {
        "preflight results available".to_string()
    } else {
        lines.join(" | ")
    }
}
