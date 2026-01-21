use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BundleMeta {
    pub bundle_version: String,
    pub created_utc: String,
    pub toolchain: String,
    pub cargo_version: String,
    pub target_triple: String,
    pub profile: String,
    pub features: Vec<String>,
    pub all_features: bool,
    pub no_default_features: bool,
    pub package: String,
    pub target_kind: String,
    pub target_name: String,
    pub edition: String,
    pub workspace_root: String,
    pub manifest_rel_path: String,
    pub package_root_rel_path: String,
    pub target_src_rel_path: String,
    #[serde(default)]
    pub lib_target_name: Option<String>,
    #[serde(default)]
    pub lib_target_src_rel_path: Option<String>,
    pub build_rs_present: bool,
    pub build_rs_used: bool,
    pub build_script_outputs_present: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight_policy: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BuildScriptOutput {
    pub package_id: String,
    pub linked_libs: Vec<String>,
    pub linked_paths: Vec<String>,
    pub cfgs: Vec<String>,
    pub env: Vec<(String, String)>,
    pub out_dir: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkspaceMetadata {
    pub workspace_root: String,
    pub workspace_manifest: Option<String>,
    pub members: Vec<WorkspaceMember>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkspaceMember {
    pub name: String,
    pub package_root_rel_path: String,
    pub manifest_rel_path: String,
    pub target_kind: String,
    pub target_name: String,
    pub target_src_rel_path: String,
    pub expanded_section: String,
    pub manifest: String,
    pub build_rs: Option<String>,
    pub edition: String,
}
