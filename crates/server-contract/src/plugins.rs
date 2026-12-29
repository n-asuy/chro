//! Declarative plugin descriptors, policy evidence and project-scoped RPCs.
use crate::ProjectId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    Policy,
    Connector,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnError {
    #[default]
    Deny,
    RequireApproval,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    RequireApproval,
    Deny,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    FileChange,
    Command,
    Push,
    PrCreate,
    ExternalWrite,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingType {
    String,
    Integer,
    Boolean,
    Enum,
    Secret,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub kind: PluginKind,
    pub version: String,
    pub description: Option<String>,
    pub chro: String,
    #[serde(default)]
    pub on_error: OnError,
    #[serde(default)]
    pub needs: Needs,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub settings: Vec<Setting>,
    pub connector: Option<Connector>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Needs {
    pub diff: Option<DiffNeed>,
    pub command: Option<CommandNeed>,
    pub net: Option<NetNeed>,
    pub secret: Option<Vec<String>>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiffNeed {
    pub read: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandNeed {
    pub inspect: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetNeed {
    pub https: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub title: String,
    pub on: Vec<ActionKind>,
    #[serde(default)]
    pub when: Conditions,
    pub decision: Decision,
    pub reason: String,
    #[serde(default = "owner")]
    pub approvers: Vec<String>,
}
fn owner() -> Vec<String> {
    vec!["owner".into()]
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Conditions {
    pub paths: Vec<String>,
    pub diff_matches: Vec<String>,
    pub commands: Vec<String>,
    pub origin: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub key: String,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: SettingType,
    #[serde(default)]
    pub options: Vec<String>,
    pub placeholder: Option<String>,
    pub help: Option<String>,
    #[serde(default)]
    pub required: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connector {
    pub webhook: Webhook,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    pub signature: Signature,
    pub event: String,
    pub accept: Vec<String>,
    pub vars: BTreeMap<String, String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    pub scheme: String,
    pub header: String,
    pub prefix: String,
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleMatch {
    pub plugin_id: String,
    pub version: String,
    pub sha256: String,
    pub rule_id: String,
    pub title: String,
    pub reason: String,
    pub target: String,
    pub decision: Decision,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyAction {
    pub kind: ActionKind,
    #[serde(default = "chat")]
    pub origin: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub added: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub destination: String,
    #[serde(default)]
    pub contents: String,
}
fn chat() -> String {
    "chat".into()
}
impl PolicyAction {
    pub fn new(kind: ActionKind, origin: impl Into<String>) -> Self {
        Self {
            kind,
            origin: origin.into(),
            path: String::new(),
            added: String::new(),
            command: String::new(),
            destination: String::new(),
            contents: String::new(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleTrace {
    pub plugin_id: String,
    pub rule_id: String,
    pub matched: bool,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct PolicyVerdict {
    pub decision: Option<Decision>,
    pub rule_matches: Vec<RuleMatch>,
    pub trace: Vec<RuleTrace>,
}
impl PolicyVerdict {
    pub fn denial(&self) -> Option<String> {
        self.rule_matches
            .iter()
            .find(|m| m.decision == Decision::Deny)
            .map(|m| format!("{} ({}): {}", m.title, m.rule_id, m.reason))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginView {
    pub plugin: String,
    pub sha256: String,
    pub manifest: Option<Manifest>,
    pub approved_sha256: Option<String>,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub trusted: bool,
    pub enabled: bool,
    pub last_error: Option<String>,
    pub settings: BTreeMap<String, Value>,
    pub secret_masks: BTreeMap<String, String>,
    pub missing: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginList {
    pub plugins: Vec<PluginView>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginRevision {
    pub project_id: ProjectId,
    pub plugin: String,
    pub sha256: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetPluginEnabled {
    pub revision: PluginRevision,
    pub enabled: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavePluginSettings {
    pub revision: PluginRevision,
    pub settings: BTreeMap<String, Value>,
}
/// Write-only. Deliberately has no Debug implementation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavePluginSecret {
    pub revision: PluginRevision,
    pub key: String,
    pub secret: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TryPluginRules {
    pub project_id: ProjectId,
    pub action: PolicyAction,
}
