use super::panel::Status;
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
    assert_eq!(step.action, "fill");
    assert_eq!(step.verb(), Verb::Type);
    assert!(!format!("{step:?}").contains("confidential"));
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
    assert_eq!(step.verb(), Verb::Click);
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
fn the_right_pane_always_follows_the_latest_step() {
    let mut j = Journal::default();
    assert_eq!(j.latest(), None);
    let mut entries = log(&[capture(0), capture(1), capture(2), capture(3)]);
    j.update(&mut Arc::new(entries[1..3].to_vec()), &[]);
    assert_eq!(j.latest(), Some(1));
    j.update(&mut entries, &[]);
    let latest = j.latest().unwrap();
    assert_eq!(latest, 3);
    assert_eq!(j.steps[latest].key, entries[3].key);
    assert_eq!(j.card_frame(latest).image.as_deref(), Some("/tmp/3.png"));
    assert_eq!(j.status(latest, true, None), Status::Live);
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
            .map(|s| s.image.as_deref().unwrap_or_default())
            .collect::<Vec<_>>(),
        ["/tmp/1.png", "/tmp/4.png"]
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

fn visit(url: &str, image: Option<&str>) -> Value {
    let mut result = json!({"url": url});
    if let Some(image) = image {
        result["screenshot"] = json!(image);
    }
    tool("mcp:playwright:browser_navigate", Value::Null, result)
}
fn query() -> Value {
    tool("browser", json!({"action":"get_url"}), json!({}))
}
fn user() -> Value {
    json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"}}})
}

#[test]
fn sign_in_pages_wait_even_for_a_query_that_inherits_the_page() {
    for url in [
        "https://auth.example.com/v1/oidc/authorize",
        "https://example.com/login",
        "https://accounts.example.com/",
        "https://example.com/oauth2/callback",
    ] {
        assert!(step::sign_in_page(url), "{url}");
    }
    for url in [
        "https://admin.example.com/settings",
        "https://author.example.com/",
        "",
    ] {
        assert!(!step::sign_in_page(url), "{url}");
    }
    let mut j = Journal::default();
    let mut entries = log(&[
        visit(
            "https://auth.example.com/authorize?state=secret",
            Some("/tmp/a.png"),
        ),
        query(),
    ]);
    j.update(&mut entries, &[]);
    assert!(j.steps.iter().all(|s| s.waiting));
    assert_eq!(j.steps[1].page(), "auth.example.com/authorize");
}

#[test]
fn a_sign_in_is_asked_taken_over_without_recording_then_resolved() {
    let mut j = Journal::default();
    let mut entries = log(&[visit(
        "https://auth.example.com/authorize",
        Some("/tmp/a.png"),
    )]);
    j.update(&mut entries, &[]);
    let key = j.steps[0].key.clone();
    assert_eq!(
        j.presence(0, false, None),
        Presence::SignIn {
            request: key.clone()
        }
    );
    j.set_manual(Some(key.clone()));
    assert!(j.guard.paused);
    assert_eq!(j.presence(0, false, None), Presence::Manual);
    assert_eq!(j.status(0, false, None), Status::Manual);
    // Nothing from the manual interval reaches the journal or the transcript.
    let before = entries.as_ref().clone();
    let mut manual = log(&[
        visit("https://auth.example.com/authorize", Some("/tmp/a.png")),
        visit(
            "https://auth.example.com/password",
            Some("/tmp/password.png"),
        ),
    ]);
    j.update(&mut manual, &before);
    assert_eq!(manual.len(), 1);
    assert_eq!(j.steps.len(), 1);
    j.set_manual(None);
    assert!(!j.guard.paused);
    assert_eq!(
        j.presence(0, false, None),
        Presence::SignedIn { manual: true }
    );
    // The agent continuing on the real page resolves the request for good;
    // the replayed manual entry stays out.
    let mut next = log(&[
        visit("https://auth.example.com/authorize", Some("/tmp/a.png")),
        visit(
            "https://auth.example.com/password",
            Some("/tmp/password.png"),
        ),
        user(),
        visit("https://admin.example.com/settings", Some("/tmp/b.png")),
    ]);
    j.update(&mut next, &[]);
    assert_eq!(next.len(), 3);
    assert_eq!(j.steps.len(), 2);
    assert_eq!(
        j.presence(0, false, None),
        Presence::SignedIn { manual: true }
    );
    assert_eq!(j.presence(1, true, None), Presence::Live);
    assert_eq!(j.presence(1, false, None), Presence::Finished);
}

#[test]
fn a_pending_sign_in_approval_asks_on_the_latest_card_only_once() {
    let mut j = Journal::default();
    let mut entries = log(&[capture(1), capture(2)]);
    j.update(&mut entries, &[]);
    let ask = Presence::SignIn {
        request: "approval-1".into(),
    };
    assert_eq!(j.presence(1, true, Some("approval-1")), ask);
    j.set_manual(Some("approval-1".into()));
    j.set_manual(None);
    assert_eq!(
        j.presence(1, true, Some("approval-1")),
        Presence::SignedIn { manual: true }
    );
    assert_eq!(
        j.presence(1, true, Some("approval-2")),
        Presence::SignIn {
            request: "approval-2".into()
        }
    );
}

#[test]
fn the_conversation_never_repeats_a_screen_the_right_pane_shows() {
    use {Preview::*, Shape::*};
    let live = Presence::Live;
    assert_eq!(live.shape(false, true), Card(Frame));
    assert_eq!(live.shape(true, true), Card(Side));
    assert_eq!(live.shape(false, false), Line);
    assert_eq!(Presence::Finished.shape(false, true), Pill);
    assert_eq!(Presence::Finished.shape(true, true), Pill);
    assert_eq!(Presence::Finished.shape(false, false), Line);
    let ask = Presence::SignIn {
        request: "r".into(),
    };
    assert_eq!(ask.shape(false, true), Card(Frame));
    assert_eq!(ask.shape(true, true), Card(Side));
    assert_eq!(ask.shape(false, false), Card(Hidden));
    assert_eq!(Presence::Manual.shape(false, true), Note);
    assert_eq!(
        Presence::SignedIn { manual: false }.shape(true, true),
        Resolved
    );
}

#[test]
fn a_finished_turn_counts_its_pages_and_keeps_its_last_screen() {
    let mut j = Journal::default();
    let mut entries = log(&[
        visit("https://old.example.com/", Some("/tmp/0.png")),
        user(),
        visit("https://admin.example.com/", Some("/tmp/1.png")),
        visit(
            "https://admin.example.com/settings/reception",
            Some("/tmp/2.png"),
        ),
        query(),
    ]);
    j.update(&mut entries, &[]);
    assert_eq!(j.pages(3), ("admin.example.com", 2));
    assert_eq!(j.pages(0), ("old.example.com", 1));
    assert_eq!(j.card_frame(3).image.as_deref(), Some("/tmp/2.png"));
    assert_eq!(j.status(3, true, None), Status::Live);
    assert_eq!(j.status(3, false, None), Status::Done);
}

fn on(action: &str) -> Value {
    tool("browser", json!({ "action": action }), json!({}))
}

#[test]
fn a_query_on_the_same_site_keeps_its_last_screen() {
    let mut j = Journal::default();
    let mut entries = log(&[
        visit("https://kiyone.app/", Some("/tmp/kiyone.png")),
        on("click"),
        on("get_title"),
    ]);
    j.update(&mut entries, &[]);
    for index in [1, 2] {
        assert_eq!(j.steps[index].host(), "kiyone.app");
        assert_eq!(
            j.card_frame(index).image.as_deref(),
            Some("/tmp/kiyone.png")
        );
    }
}

#[test]
fn another_site_never_borrows_the_previous_sites_screen() {
    let mut j = Journal::default();
    let mut entries = log(&[
        visit("https://kiyone.app/", Some("/tmp/kiyone.png")),
        on("click"),
        visit("https://ads.google.com/aw/adgroups", None),
        query(),
    ]);
    j.update(&mut entries, &[]);
    for index in [2, 3] {
        let step = &j.steps[index];
        assert_eq!(step.host(), "ads.google.com");
        let frame = j.card_frame(index);
        assert_eq!(frame.key, step.key);
        assert!(frame.image.is_none());
    }
    // Without a screen of its own, the turn shows a line, not a stale frame.
    let image = j.card_frame(3).image.is_some();
    assert_eq!(j.presence(3, true, None).shape(false, image), Shape::Line);
    assert_eq!(j.presence(3, false, None).shape(false, image), Shape::Line);
    assert_eq!(j.status(3, true, None), Status::Live);
    assert_eq!(j.status(3, false, None), Status::Done);
    // A capture on the new site is used from then on, and going back to the
    // first site does not reach across the second one.
    let mut entries = log(&[
        visit("https://kiyone.app/", Some("/tmp/kiyone.png")),
        visit("https://ads.google.com/aw/adgroups", Some("/tmp/ads.png")),
        query(),
        visit("https://kiyone.app/settings", None),
    ]);
    j.update(&mut entries, &[]);
    assert_eq!(j.card_frame(2).image.as_deref(), Some("/tmp/ads.png"));
    assert!(j.card_frame(3).image.is_none());
}

#[test]
fn verbs_read_as_human_steps() {
    for (action, verb) in [
        ("open", Verb::Open),
        ("navigate", Verb::Open),
        ("take_screenshot", Verb::Capture),
        ("click", Verb::Click),
        ("fill", Verb::Type),
        ("get_title", Verb::Read),
        ("snapshot", Verb::Read),
        ("scroll", Verb::Scroll),
        ("wait_for", Verb::Wait),
        ("resize", Verb::Other),
    ] {
        let step = Step {
            action: action.into(),
            ..Default::default()
        };
        assert_eq!(step.verb(), verb, "{action}");
    }
}
