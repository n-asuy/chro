fn invoke(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    process::std_command(env!("CARGO_BIN_EXE_chro"))
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
        .env("CODEX_HOME", home.join(".codex"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn skill_commands_work_without_a_running_desktop_and_emit_the_json_envelope() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    let output = invoke(home.path(), &["skill", "install", "--dry-run", "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["result"]["dry_run"], true);
    let canonical = home.path().join(".agents").join("skills").join("chro");
    assert_eq!(report["result"]["skill"], serde_json::json!(canonical));
    assert_eq!(report["result"]["targets"][0]["harness"], "agents");
    assert_eq!(report["result"]["targets"][0]["outcome"], "installed");
    assert!(!home.path().join(".agents").exists());

    let output = invoke(home.path(), &["skill", "install", "--json"]);
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["result"]["targets"][1]["outcome"], "installed");
    assert_eq!(
        std::fs::read(canonical.join("SKILL.md")).unwrap(),
        include_bytes!("../skill/SKILL.md")
    );
    let output = invoke(home.path(), &["skill", "install", "--json", "--dry-run"]);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["result"]["targets"][0]["outcome"], "unchanged");
    assert_eq!(report["result"]["targets"][1]["outcome"], "unchanged");
    assert_eq!(report["result"]["targets"][2]["outcome"], "skipped");
    assert_eq!(
        report["result"]["targets"][2]["detail"],
        "harness not found"
    );

    let output = invoke(home.path(), &["skill", "show", "--human"]);
    assert!(output.status.success());
    assert_eq!(output.stdout, include_bytes!("../skill/guide.md"));
    let output = invoke(home.path(), &["--json", "skill", "show"]);
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["result"]["markdown"], include_str!("../skill/guide.md"));
}

#[test]
fn skill_home_prefers_home_then_userprofile() {
    let home = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    for (value, expected) in [
        (home.path(), home.path()),
        (std::path::Path::new(""), profile.path()),
    ] {
        let output = process::std_command(env!("CARGO_BIN_EXE_chro"))
            .env("HOME", value)
            .env("USERPROFILE", profile.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .args(["skill", "install", "--dry-run", "--json"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let canonical = expected.join(".agents").join("skills").join("chro");
        assert_eq!(report["result"]["skill"], serde_json::json!(canonical));
    }
}

#[test]
fn force_dry_run_preserves_conflicting_skills() {
    let home = tempfile::tempdir().unwrap();
    let canonical = home.path().join(".agents/skills/chro");
    std::fs::create_dir_all(&canonical).unwrap();
    std::fs::write(canonical.join("SKILL.md"), "name: someone-else\n").unwrap();
    let output = invoke(home.path(), &["skill", "install", "--json"]);
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["result"]["targets"][0]["outcome"], "conflict");
    let output = invoke(
        home.path(),
        &["skill", "install", "--force", "--dry-run", "--json"],
    );
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["result"]["targets"][0]["outcome"], "updated");
    assert_eq!(
        std::fs::read_to_string(canonical.join("SKILL.md")).unwrap(),
        "name: someone-else\n"
    );
}

#[test]
fn browser_command_and_print_flag_are_discoverable() {
    let home = tempfile::tempdir().unwrap();
    let output = invoke(home.path(), &["web", "--help"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("--print-url"));
    let output = invoke(home.path(), &["schema"]);
    assert!(output.status.success());
    let schema: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let text = serde_json::to_string(&schema).unwrap();
    assert!(text.contains("print-url"));
    assert!(text.contains("web"));
}
