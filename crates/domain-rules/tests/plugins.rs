use domain_rules::{approval_rules::*, plugins::*};
const POLICY: &str = include_str!("../vectors/policy.toml");
const CONNECTOR: &str = include_str!("../vectors/connector.toml");

#[test]
fn golden_rules() {
    let compiled = compile(POLICY, "repo", "digest").unwrap();
    let vectors: Vec<(PolicyAction, Option<Decision>)> =
        serde_json::from_str(include_str!("../vectors/approval_rules.json")).unwrap();
    for (action, expected) in vectors {
        let result = evaluate(std::slice::from_ref(&compiled), &action);
        assert_eq!(result.decision, expected, "{action:?}");
        assert_eq!(result.trace.len(), 3);
        assert_eq!(result.rule_matches.len(), usize::from(expected.is_some()));
    }
}
#[test]
fn strict_manifests() {
    compile(CONNECTOR, "local", "digest").unwrap();
    for invalid in [
        POLICY.replace("schema = 1", "schema = 2"),
        POLICY.replace("schema = 1", "schema = 1\nentry='../bad'"),
        POLICY.replace("deny", "pass"),
        POLICY.replace("[needs]", "[needs]\nsecret=[]"),
        POLICY.replace("[needs]", "[needs]\nnet.https=['example.org']"),
        POLICY.replace("diff.read = true", "diff.read = false"),
        POLICY.replace("when.paths", "when.unknown"),
        POLICY.replace("migrations/", "../"),
        POLICY.replace("1.2.0", "invalid"),
        CONNECTOR.replace("api.pagerduty.com", "*.example.org"),
        CONNECTOR.replace("[needs]", "[needs]\ncommand.inspect=false"),
        CONNECTOR.replace("scheme =", "unknown ="),
        CONNECTOR.replace("/event/data/title", "bad"),
        CONNECTOR.replace("webhook_secret\" }", "missing\" }"),
    ] {
        assert!(compile(&invalid, "repo", "digest").is_err());
    }
}
#[test]
fn digest_is_order_independent_and_framed() {
    let hash = directory_sha256([("a", b"bc".as_slice()), ("d", b"e")]);
    assert_eq!(
        hash,
        directory_sha256([("d", b"e".as_slice()), ("a", b"bc")])
    );
    assert_ne!(
        hash,
        directory_sha256([("ab", b"c".as_slice()), ("d", b"e")])
    );
}

#[test]
fn strictest_across_plugins_and_errors() {
    let rule = |decision: &str| {
        compile(
            &POLICY.replace("require_approval", decision),
            "repo",
            "digest",
        )
        .unwrap()
    };
    let mut action = PolicyAction::new(ActionKind::Command, "chat");
    action.command = "bun run db:migrate --env prod".into();
    assert_eq!(
        evaluate(&[rule("allow"), rule("require_approval")], &action).decision,
        Some(Decision::RequireApproval)
    );
    assert_eq!(
        evaluate(&[rule("deny"), rule("allow")], &action).decision,
        Some(Decision::Deny)
    );
    action.command.clear();
    assert_eq!(
        evaluate(&[rule("allow")], &action).decision,
        Some(Decision::Deny)
    );
    let fallback = compile(
        &POLICY.replace("on_error = \"deny\"", "on_error = \"require_approval\""),
        "local",
        "sha",
    )
    .unwrap();
    assert_eq!(
        evaluate(&[fallback], &action).decision,
        Some(Decision::RequireApproval)
    );
}
