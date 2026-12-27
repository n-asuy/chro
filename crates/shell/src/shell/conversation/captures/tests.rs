use super::*;
use backend_protocol::{display_entries_from_log_document, RunId};
use serde_json::{json, Value};

fn tool(name: &str, args: Value, result: Value) -> Value {
    json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":name,"status":{"status":"success"},"action_type":{"action":"tool","tool_name":name,"arguments":args,"result":{"type":"json","value":result}}}}})
}
fn capture(n: usize) -> Value {
    tool(
        "mcp:playwright:browser_click",
        json!({"element":format!("Link {n}")}),
        json!({"screenshot":format!("/tmp/{n}.png")}),
    )
}
fn log(values: &[Value]) -> Arc<Vec<DisplayEntry>> {
    Arc::new(display_entries_from_log_document(
        RunId::from_uuid(Uuid::nil()),
        values,
    ))
}

#[test]
fn parses_cli_without_echoing_input_or_url_secrets() {
    let cli = |cmd: &str| json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":"Bash","status":{"status":"success"},"action_type":{"action":"command_run","command":cmd,"result":{"output":"https://user:pw@example.org/billing?token=test#secret\nScreenshot saved to /tmp/billing.png"}}}}});
    let entries = log(&[
        cli("npx agent-browser --profile /tmp/work --cdp 9333 fill @e7 confidential"),
        cli("echo agent-browser-helper"),
    ]);
    let step = Step::parse(&entries[0]).unwrap();
    assert_eq!(step.description(), "fill  @e7");
    assert_eq!(step.identity(), "work :9333");
    assert_eq!(step.url, "https://example.org/billing");
    assert_eq!(step.image.as_deref(), Some("/tmp/billing.png"));
    assert!(!is_browser(&entries[1]));
}

#[test]
fn projects_mcp_images_coordinates_and_plain_data_urls() {
    let entries = log(&[
        tool(
            "mcp__playwright__browser_click",
            json!({"target":{"label":"Save","bounds":[100,200,72,34]},"cursor":{"x":140,"y":215}}),
            json!([{"type":"text","text":"Title: Billing"},{"type":"image","data":"YWJj","mimeType":"image/png"}]),
        ),
        tool(
            "browser",
            json!({"action":"open"}),
            json!("![shot](data:image/jpeg;base64,YWJj)"),
        ),
        tool("write_file", json!({"path":"x.png"}), json!("browser")),
    ]);
    let step = Step::parse(&entries[0]).unwrap();
    assert_eq!(step.title, "Billing");
    assert_eq!(step.description(), "click  Save");
    assert_eq!(step.cursor, Some([140., 215.]));
    assert_eq!(step.bounds, Some([100., 200., 72., 34.]));
    assert_eq!(step.image.as_deref(), Some("data:image/png;base64,YWJj"));
    assert_eq!(
        Step::parse(&entries[1]).unwrap().image.as_deref(),
        Some("data:image/jpeg;base64,YWJj")
    );
    assert!(!is_browser(&entries[2]));
}

#[test]
fn one_card_per_turn_even_across_prose_and_replaced_results() {
    let mut j = Journal::default();
    let mut entries = log(&[
        capture(1),
        json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"}}}),
        capture(2),
        json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"}}}),
        capture(3),
    ]);
    j.update(&mut entries, &[]);
    assert_eq!(
        j.steps
            .iter()
            .map(|s| (s.last, s.count))
            .collect::<Vec<_>>(),
        [(false, 1), (true, 2), (true, 1)]
    );
    j.update(&mut entries, &[]);
    assert_eq!(j.steps.len(), 3);
}

#[test]
fn selected_key_survives_paging_and_new_operations_until_following() {
    let mut j = Journal::default();
    let mut entries = log(&[capture(0), capture(1), capture(2), capture(3)]);
    j.update(&mut Arc::new(entries[1..3].to_vec()), &[]);
    j.select(Some(entries[1].key.clone()));
    j.update(&mut entries, &[]);
    assert_eq!(j.position(), Some(1));
    j.select(None);
    assert_eq!(j.position(), Some(3));
}

#[test]
fn manual_entries_and_replacements_stay_out_of_replay_after_restart() {
    let mut j = Journal::default();
    let mut first = log(&[capture(1), capture(2)]);
    j.update(&mut first, &[]);
    j.guard.pause(&j.steps);
    let mut manual = log(&[capture(1), capture(12), capture(13)]);
    j.update(&mut manual, &first);
    assert_eq!(manual.len(), 1);
    let saved = serde_json::to_string(&j.guard).unwrap();
    assert!(!saved.contains("png"));
    let mut restored = Journal {
        guard: serde_json::from_str(&saved).unwrap(),
        ..Default::default()
    };
    assert!(restored.guard.paused);
    restored.guard.resume();
    let mut replay = log(&[capture(1), capture(12), capture(13), capture(4)]);
    restored.update(&mut replay, &[]);
    assert_eq!(
        restored
            .steps
            .iter()
            .map(|s| s.target.as_str())
            .collect::<Vec<_>>(),
        ["Link 1", "Link 4"]
    );
    assert_eq!(restored.steps[1].count, 2);
}

#[test]
fn login_waits_and_explicit_manual_event_cuts_off_the_batch() {
    let mut j = Journal::default();
    let mut entries = log(&[
        tool("browser", Value::Null, json!({"status":"login_required"})),
        tool(
            "browser",
            Value::Null,
            json!({"manual":true,"image":"private.png"}),
        ),
        capture(3),
    ]);
    j.update(&mut entries, &[]);
    assert!(j.guard.paused);
    assert!(j.steps[0].waiting);
    assert_eq!(entries.len(), 1);
    assert!(step::login("Please complete CAPTCHA"));
    assert!(step::login("ログインしてください"));
    assert!(!step::login("Which branch?"));
}

#[test]
fn a_trailing_query_keeps_the_last_capture_without_borrowing_from_a_previous_turn() {
    let mut j = Journal::default();
    let query = tool(
        "browser",
        json!({"action":"get_title"}),
        json!({"title":"Invoice"}),
    );
    let mut entries = log(&[
        capture(0),
        query.clone(),
        json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"}}}),
        query,
    ]);
    j.update(&mut entries, &[]);
    assert_eq!(j.card_frame(1).image.as_deref(), Some("/tmp/0.png"));
    assert_eq!(j.steps[1].count, 2);
    assert!(j.card_frame(2).image.is_none());
}
