//! A plugin can add a veto or an approval, never remove a built-in gate.
use crate::plugins::CompiledPlugin;
use regex::Regex;
pub use server_contract::plugins::{ActionKind, Decision, PolicyAction, PolicyVerdict, RuleMatch};
use server_contract::plugins::{OnError, RuleTrace};

fn matches(patterns: &[Regex], text: &str) -> bool {
    patterns.is_empty() || patterns.iter().any(|r| r.is_match(text))
}
pub fn evaluate(plugins: &[CompiledPlugin], action: &PolicyAction) -> PolicyVerdict {
    let mut verdict = PolicyVerdict::default();
    for plugin in plugins {
        for (rule, p) in plugin.manifest.rules.iter().zip(&plugin.patterns) {
            let origin = &rule.when.origin;
            let relevant = rule.on.contains(&action.kind)
                && (origin.is_empty() || origin.contains(&action.origin));
            let error = relevant
                && (((!p.paths.is_empty() || !p.diff.is_empty()) && action.path.is_empty())
                    || (!p.commands.is_empty() && action.command.is_empty())
                    || action.added.len()
                        + action.command.len()
                        + action.path.len()
                        + action.destination.len()
                        + action.contents.len()
                        > 1024 * 1024);
            let matched = relevant
                && (error
                    || matches(&p.paths, &action.path)
                        && matches(&p.commands, &action.command)
                        && (p.diff.is_empty()
                            || action.added.lines().any(|line| matches(&p.diff, line))));
            verdict.trace.push(RuleTrace {
                plugin_id: plugin.plugin.clone(),
                rule_id: rule.id.clone(),
                matched,
            });
            if !matched {
                continue;
            }
            let decision = if error {
                match plugin.manifest.on_error {
                    OnError::Deny => Decision::Deny,
                    OnError::RequireApproval => Decision::RequireApproval,
                }
            } else {
                rule.decision
            };
            verdict.decision = verdict.decision.max(Some(decision));
            let target = match action.kind {
                ActionKind::FileChange => &action.path,
                ActionKind::Command => &action.command,
                _ => &action.destination,
            };
            verdict.rule_matches.push(RuleMatch {
                plugin_id: plugin.plugin.clone(),
                version: plugin.manifest.version.clone(),
                sha256: plugin.sha256.clone(),
                rule_id: rule.id.clone(),
                title: rule.title.clone(),
                reason: if error {
                    "Policy input missing or too large".into()
                } else {
                    rule.reason.clone()
                },
                target: target.chars().take(4096).collect(),
                decision,
            });
        }
    }
    verdict
}
