//! `vectors/*.json`: each rule's answers for a fixed set of inputs, so a
//! change to a rule's behaviour shows up as a reviewed change to its file.
//!
//! The files are derived, never edited by hand. When a rule changes on
//! purpose, regenerate them with `DOMAIN_RULES_WRITE_VECTORS=1` set and
//! commit the result together with the change.

use domain_rules::{flags, line_diff, palette, prompt_markup, queue, voice_level};
use serde_json::{json, Value};

/// `value` with every object's keys in sorted order, whichever map type
/// serde_json was built with (workspace builds unify `preserve_order` in).
fn canonical(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key, canonical(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

fn check(name: &str, vectors: Value) {
    let path = format!("{}/vectors/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let rendered =
        serde_json::to_string_pretty(&canonical(vectors)).expect("vectors encode") + "\n";
    if std::env::var_os("DOMAIN_RULES_WRITE_VECTORS").is_some() {
        std::fs::write(&path, &rendered).expect("vectors are writable");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == rendered,
        "{path} is stale; rerun with DOMAIN_RULES_WRITE_VECTORS=1 and commit it"
    );
}

const TASK_ID: &str = "6b7248a4-d95a-43e6-8206-e3a14daac4d8";

fn prompts() -> Vec<String> {
    let annotations = prompt_markup::PageAnnotations {
        path: "docs/a&b/page.html".into(),
        viewport: Some(prompt_markup::AnnotationViewport {
            width: 390,
            height: 844,
        }),
        notes: vec![
            prompt_markup::PageAnnotation {
                selector: "#hero > h1".into(),
                element: "h1 \"Title\"".into(),
                text: Some("Title".into()),
                rect: prompt_markup::AnnotationRect {
                    x: -2,
                    y: 4,
                    width: 100,
                    height: 20,
                },
                comment: "Bigger <please>".into(),
            },
            prompt_markup::PageAnnotation {
                selector: "footer".into(),
                element: String::new(),
                text: None,
                rect: prompt_markup::AnnotationRect {
                    x: 0,
                    y: 800,
                    width: 390,
                    height: 44,
                },
                comment: "Drop it".into(),
            },
        ],
    };
    vec![
        "hello world".into(),
        String::new(),
        format!(
            "<context>\n<directory path=\"docs\" />\n<past_session task_id=\"{TASK_ID}\" branch=\"feature/x\">\nReferenced session.\n</past_session>\n<file path=\"a&amp;b&lt;c&gt;d&quot;e.ts\" branch=\"main\" />\n</context>\nship it"
        ),
        "<context>\n<file path=\"src/main.ts\" />\n</context>\n<skills_context>\n<skill id=\"workspace:a&amp;b&quot;c\" name=\"docs &amp; &quot;notes&quot;\" />\n</skills_context>\n![img.png](.chro-context/img.png)\nfix this".into(),
        "<skills_context>\n<skill xid=\"wrong\" id=\"right\" name=\"n\" />\n</skills_context>\nx".into(),
        "/review the open PR\n\n<context>\nScheduled run. Do the work again now.\n</context>".into(),
        "/review\n\n<context>\n<file path=\"src/a.ts\" />\n</context>\n".into(),
        "explain\n<context>\nliteral\n</context>\nthis markup".into(),
        "a\n\n<context>\nx\n</context>\nb\n\n<context>\ny\n</context> tail".into(),
        "a\n\n<context>\nx\n</context>\n\n<context>\n<file path=\"t.rs\" />\n</context>".into(),
        "some text\n<context>\n<file path=\"a.ts\" />\n</context>".into(),
        "before ![broken](path\n![one](a.png) middle ![two](b.png)\nafter".into(),
        "<context>\n<file path=\"a.rs\" />\n</context>".into(),
        "<context>\n<file path=\"a.rs\" branch=\"\" />\n</context>\n\n\nFix it\n\n".into(),
        format!("<context>\n{}\n</context>\nLook", annotations.context_tag()),
        format!(
            "Look\n\n<context>\n{}\n</context>\n",
            annotations.context_tag()
        ),
        "<context>\n<file path=\"a.rs\" />\n</context>\n<context>\n<directory path=\"b\" />\n</context>\n<skills_context>\n<skill id=\"s1\" name=\"review\" />\n<skill id=\"s2\" name=\"ship\" />\n</skills_context>\n![red.png](.chro-context/a.png)![blue.png](.chro-context/b.png)\nDescribe the images".into(),
        "<context>\nunclosed\nFix it".into(),
        "Compare ![a.png](x/a.png) with the spec".into(),
    ]
}

/// What a composer attaches to a prompt: files and directories, sessions
/// (each with a branch when known), skills, images and the text.
struct Composition {
    files: Vec<(&'static str, bool, Option<&'static str>)>,
    sessions: Vec<(&'static str, Option<&'static str>)>,
    skills: Vec<(&'static str, &'static str)>,
    images: Vec<(&'static str, &'static str)>,
    text: &'static str,
}

fn compositions() -> Vec<Composition> {
    vec![
        Composition {
            files: vec![],
            sessions: vec![],
            skills: vec![],
            images: vec![],
            text: "  Just text \n",
        },
        Composition {
            files: vec![
                ("src/a&b<c>.rs", true, Some("main")),
                ("docs", false, Some("")),
                ("quote\"d.md", true, None),
            ],
            sessions: vec![(TASK_ID, Some("feature/x")), ("abc", None)],
            skills: vec![("workspace:review", "review \"fast\""), ("s2", "s2")],
            images: vec![
                ("shot one.png", ".chro-context/a.png"),
                ("raw[2].jpg", "/uploads/b.jpg"),
            ],
            text: "Fix it",
        },
        Composition {
            files: vec![("a.rs", true, None)],
            sessions: vec![],
            skills: vec![],
            images: vec![],
            text: "   ",
        },
        Composition {
            files: vec![],
            sessions: vec![],
            skills: vec![("s1", "review")],
            images: vec![("x.png", "x.png")],
            text: "",
        },
    ]
}

fn context_entry(entry: &prompt_markup::ContextEntry) -> Value {
    match entry {
        prompt_markup::ContextEntry::File {
            path,
            is_file,
            branch,
        } => json!({"kind": "file", "path": path, "isFile": is_file, "branch": branch}),
        prompt_markup::ContextEntry::Session { task_id, branch } => {
            json!({"kind": "session", "taskId": task_id, "branch": branch})
        }
        prompt_markup::ContextEntry::Annotations(page) => json!({
            "kind": "annotations",
            "path": page.path,
            "viewport": page.viewport.map(|viewport| [viewport.width, viewport.height]),
            "notes": page.notes.iter().map(|note| json!({
                "selector": note.selector,
                "element": note.element,
                "text": note.text,
                "rect": [note.rect.x, note.rect.y, note.rect.width, note.rect.height],
                "comment": note.comment,
            })).collect::<Vec<_>>(),
        }),
    }
}

#[test]
fn prompt_markup_vectors() {
    let cases: Vec<Value> = prompts()
        .iter()
        .map(|prompt| {
            let parsed = prompt_markup::parse_context_from_content(prompt);
            json!({
                "prompt": prompt,
                "context": parsed.context_entries.iter().map(context_entry).collect::<Vec<_>>(),
                "skills": parsed.skill_entries.iter().map(|skill| json!({"id": skill.id, "name": skill.name})).collect::<Vec<_>>(),
                "images": parsed.image_entries.iter().map(|image| json!({"name": image.name, "path": image.path})).collect::<Vec<_>>(),
                "text": parsed.text,
                "copyText": prompt_markup::copy_text(prompt),
            })
        })
        .collect();
    let composed: Vec<Value> = compositions()
        .into_iter()
        .map(|composition| {
            let mut context: Vec<String> = composition
                .files
                .iter()
                .map(|(path, is_file, branch)| prompt_markup::file_tag(path, *is_file, *branch))
                .collect();
            context.extend(
                composition
                    .sessions
                    .iter()
                    .map(|(task_id, branch)| prompt_markup::session_tag(task_id, *branch)),
            );
            let skills: Vec<String> = composition
                .skills
                .iter()
                .map(|(id, name)| prompt_markup::skill_tag(id, name))
                .collect();
            json!({
                "files": composition.files.iter().map(|(path, is_file, branch)| json!({"path": path, "isFile": is_file, "branch": branch})).collect::<Vec<_>>(),
                "sessions": composition.sessions.iter().map(|(task_id, branch)| json!({"taskId": task_id, "branch": branch})).collect::<Vec<_>>(),
                "skills": composition.skills.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
                "images": composition.images.iter().map(|(name, path)| json!({"name": name, "path": path})).collect::<Vec<_>>(),
                "text": composition.text,
                "prompt": prompt_markup::compose_prompt(&context, &skills, &composition.images, composition.text),
            })
        })
        .collect();
    check(
        "prompt_markup",
        json!({ "cases": cases, "compose": composed }),
    );
}

#[test]
fn queue_vectors() {
    let intent = |intent| match intent {
        queue::ComposerSubmitIntent::Send => "send",
        queue::ComposerSubmitIntent::Queue => "queue",
        queue::ComposerSubmitIntent::Hold => "hold",
    };
    let mut intents = Vec::new();
    for has_task in [true, false] {
        for turn_in_flight in [false, true] {
            for waiting in [0, 2] {
                intents.push(json!({
                    "hasTask": has_task,
                    "turnInFlight": turn_in_flight,
                    "waiting": waiting,
                    "intent": intent(queue::composer_submit_intent(has_task, turn_in_flight, waiting)),
                }));
            }
        }
    }
    let prompts = prompts();
    let previews: Vec<Value> = prompts
        .iter()
        .map(|prompt| {
            let preview = queue::queued_message_preview(prompt);
            let (prefix, text) = queue::split_queued_message(prompt);
            json!({
                "prompt": prompt,
                "text": preview.text,
                "images": preview.images,
                "references": preview.references,
                "skills": preview.skills,
                "split": {"prefix": prefix, "text": text},
                "rewritten": queue::rewrite_queued_text(prompt, "Rewritten"),
            })
        })
        .collect();
    let ids = ["a", "b", "c", "d"];
    let mut moves = Vec::new();
    for from in ["a", "c", "d", "x"] {
        for to in ["a", "b", "d", "y"] {
            moves.push(json!({
                "ids": ids,
                "from": from,
                "to": to,
                "result": queue::move_queue_item(&ids, from, to),
            }));
        }
    }
    let orders: [(&[&str], Option<&[&str]>); 5] = [
        (&["a", "b"], Some(&["b", "a"])),
        (&["a", "b"], Some(&["a", "b"])),
        (&["a"], Some(&["b", "a"])),
        (&["a", "b"], Some(&["a", "c"])),
        (&["a", "b"], None),
    ];
    let pending: Vec<Value> = orders
        .into_iter()
        .map(|(streamed, order)| {
            json!({
                "streamed": streamed,
                "order": order,
                "result": queue::pending_queue_order(streamed, order),
            })
        })
        .collect();
    check(
        "queue",
        json!({
            "intents": intents,
            "previews": previews,
            "moves": moves,
            "pendingOrders": pending,
        }),
    );
}

#[test]
fn palette_vectors() {
    use palette::{Attention, PaletteEntry, PaletteSectionId, PaletteSessionKey};
    let session = |title, project_name, attention| PaletteSessionKey {
        title,
        project_name,
        attention,
    };
    let mut sessions = vec![
        session("Unrelated", Some("Alpha team"), None),
        session("Ship alpha work", Some("Beta"), Some(Attention::Failed)),
        session("Alphabetize", Some("Beta"), None),
        session("Approve the plan", None, Some(Attention::NeedsInput)),
        session("Nothing", Some("Gamma"), Some(Attention::NeedsInput)),
        session("ÄLPHA umlaut", None, None),
    ];
    for index in 0..20 {
        let attention = (index % 7 == 3).then_some(Attention::Failed);
        sessions.push(session(
            ["Recent work", "Older work", "Alpha notes"][index % 3],
            Some("Delta"),
            attention,
        ));
    }
    let commands = ["New chat", "Next tab", "Previous tab"];
    let projects = ["Beta", "alpha", "Alpha team", "Gamma", "Alphabet soup"];
    let section_id = |id| match id {
        PaletteSectionId::Commands => "commands",
        PaletteSectionId::Attention => "attention",
        PaletteSectionId::Recent => "recent",
        PaletteSectionId::Projects => "projects",
        PaletteSectionId::Sessions => "sessions",
    };
    let entry = |entry| match entry {
        PaletteEntry::Command(index) => json!({"kind": "command", "index": index}),
        PaletteEntry::Project(index) => json!({"kind": "project", "index": index}),
        PaletteEntry::Session(index) => json!({"kind": "session", "index": index}),
    };
    let cases: Vec<Value> = [
        "", "  ", "alpha", " ALPHA ", "tab", "delta", "work", "zzz", "älpha",
    ]
    .into_iter()
    .map(|query| {
        let sections = palette::rank_palette(query, &commands, &projects, &sessions);
        json!({
            "query": query,
            "sections": sections.iter().map(|section| json!({
                "id": section_id(section.id),
                "entries": section.entries.iter().copied().map(entry).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    })
    .collect();
    check(
        "palette",
        json!({
            "limits": {
                "attention": palette::ATTENTION_MAX,
                "recent": palette::RECENT_MAX,
                "projects": palette::PROJECT_RESULTS_MAX,
                "sessions": palette::SESSION_RESULTS_MAX,
            },
            "commands": commands,
            "projects": projects,
            "sessions": sessions.iter().map(|session| json!({
                "title": session.title,
                "projectName": session.project_name,
                "attention": session.attention.map(|attention| match attention {
                    Attention::NeedsInput => "needs_input",
                    Attention::Failed => "failed",
                }),
            })).collect::<Vec<_>>(),
            "cases": cases,
        }),
    );
}

#[test]
fn flags_vectors() {
    let registry: Vec<Value> = flags::registry()
        .into_iter()
        .map(|meta| {
            json!({
                "key": meta.key,
                "defaultEnabled": meta.default_enabled,
                "userSwitch": meta.user_switch.as_str(),
            })
        })
        .collect();
    let mut switches = Vec::new();
    for meta in flags::registry() {
        for offered in [false, true] {
            for listed in [false, true] {
                let mut chosen = flags::UserSwitches::default();
                if listed {
                    let list = match meta.user_switch {
                        flags::UserSwitch::OptIn => &mut chosen.opted_in,
                        flags::UserSwitch::OptOut => &mut chosen.opted_out,
                    };
                    list.insert(meta.key.to_owned());
                }
                switches.push(json!({
                    "key": meta.key,
                    "offered": offered,
                    "optedIn": chosen.opted_in,
                    "optedOut": chosen.opted_out,
                    "on": chosen.is_on(meta.key, offered),
                }));
            }
        }
    }
    check(
        "flags",
        json!({
            "optInsKey": flags::OPT_INS_KEY,
            "optOutsKey": flags::OPT_OUTS_KEY,
            "registry": registry,
            "switches": switches,
        }),
    );
}

#[derive(Clone, Copy)]
enum Signal {
    Tone {
        amplitude: f64,
        hz: f64,
        seconds: f64,
    },
    Silence {
        seconds: f64,
    },
}

/// The samples a signal plays at `rate`: a sine counted from the start of
/// the recording, computed in double precision.
fn samples(signal: &[Signal], rate: f64) -> Vec<f32> {
    let mut out = Vec::new();
    for part in signal {
        match *part {
            Signal::Tone {
                amplitude,
                hz,
                seconds,
            } => {
                let start = out.len();
                let count = (rate * seconds).round() as usize;
                out.extend((start..start + count).map(|index| {
                    (amplitude * (index as f64 * 2.0 * std::f64::consts::PI * hz / rate).sin())
                        as f32
                }));
            }
            Signal::Silence { seconds } => {
                out.extend(std::iter::repeat_n(0.0, (rate * seconds).round() as usize));
            }
        }
    }
    out
}

#[test]
fn voice_level_vectors() {
    let tone = |amplitude, seconds| Signal::Tone {
        amplitude,
        hz: 220.0,
        seconds,
    };
    let silence = |seconds| Signal::Silence { seconds };
    let syllables: Vec<Signal> = (0..4)
        .flat_map(|_| [tone(0.05, 0.03), silence(0.2)])
        .collect();
    let cases: [(f64, usize, Vec<Signal>); 6] = [
        (16_000.0, 500, vec![silence(0.5)]),
        (16_000.0, 333, vec![tone(0.2, 0.2), silence(0.3)]),
        (16_000.0, 1_600, vec![silence(0.5), tone(0.05, 0.15)]),
        (16_000.0, 4_096, syllables),
        (48_000.0, 4_800, vec![tone(0.3, 0.04), silence(0.4)]),
        (
            44_100.0,
            1_024,
            vec![tone(0.000_848_5, 0.5), tone(0.5, 0.1)],
        ),
    ];
    let cases: Vec<Value> = cases
        .into_iter()
        .map(|(rate, buffer, signal)| {
            let mut meter = voice_level::LevelMeter::default();
            let samples = samples(&signal, rate);
            let levels: Vec<Vec<f32>> = samples
                .chunks(buffer)
                .map(|chunk| meter.feed(chunk, rate))
                .collect();
            json!({
                "rate": rate,
                "buffer": buffer,
                "signal": signal.iter().map(|part| match *part {
                    Signal::Tone { amplitude, hz, seconds } => json!({"tone": {"amplitude": amplitude, "hz": hz, "seconds": seconds}}),
                    Signal::Silence { seconds } => json!({"silence": {"seconds": seconds}}),
                }).collect::<Vec<_>>(),
                "levels": levels,
                "heardSpeech": meter.heard_speech(),
            })
        })
        .collect();
    let rms: Vec<Value> = [0.0f32, 0.001, 0.001_778_28, 0.002, 0.01, 0.1, 0.5, f32::NAN]
        .into_iter()
        .map(|rms| {
            json!({
                "rms": if rms.is_nan() { Value::Null } else { json!(rms) },
                "level": voice_level::level_from_rms(rms),
            })
        })
        .collect();
    check(
        "voice_level",
        json!({
            "frameSeconds": voice_level::FRAME_SECONDS,
            "floorDb": voice_level::FLOOR_DB,
            "ceilingDb": voice_level::CEILING_DB,
            "silenceRms": voice_level::SILENCE_RMS,
            "minimumSpeechSeconds": voice_level::MINIMUM_SPEECH_SECONDS,
            "levelFromRms": rms,
            "cases": cases,
        }),
    );
}

#[test]
fn line_diff_vectors() {
    let lines = |prefix: &str, count: usize| -> String {
        (1..=count).map(|n| format!("{prefix}{n}\n")).collect()
    };
    let numbered = lines("l", 12);
    let pairs: Vec<(String, String, Option<usize>)> = vec![
        ("a\nb\nc\nd\n".into(), "a\nB\nc\ne\nd\n".into(), None),
        ("x\ny\nz\n".into(), "p\nq\n".into(), None),
        (
            "a\nb\nc\na\nb\nb\na\n".into(),
            "c\nb\na\nb\na\nc\n".into(),
            None,
        ),
        ("a\r\nb\r\n".into(), "a\nb\n".into(), None),
        ("a\nb".into(), "a\nb\n".into(), None),
        ("a\nb".into(), "a\nc".into(), None),
        (String::new(), "a\n".into(), None),
        ("a\n".into(), String::new(), None),
        (String::new(), String::new(), None),
        ("same\n".into(), "same\n".into(), None),
        ("\n\n\n".into(), "\n\n".into(), None),
        (
            numbered.clone(),
            numbered.replace("l2\n", "two\n").replace("l11\n", ""),
            None,
        ),
        (lines("a", 40), lines("b", 3) + &lines("a", 40), None),
        (
            "fn main() {\n    println!(\"hi\");\n}\n".into(),
            "fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n".into(),
            None,
        ),
        ("a\nb\nc\nd\ne\n".into(), "a\nc\nb\nd\ne\n".into(), Some(0)),
        (lines("o", 30), lines("n", 30), Some(100)),
        ("x\n".repeat(MAX_HALF), "y\n".into(), None),
    ];
    let kind = |kind| match kind {
        line_diff::DiffLineKind::Context => "context",
        line_diff::DiffLineKind::Addition => "addition",
        line_diff::DiffLineKind::Deletion => "deletion",
    };
    let cases: Vec<Value> = pairs
        .into_iter()
        .map(|(old, new, budget)| {
            let rows = match budget {
                Some(budget) => line_diff::diff_lines_within(&old, &new, budget),
                None => line_diff::diff_lines(&old, &new),
            };
            // The oversized case records its size instead of its contents.
            let oversized = old.len() + new.len() > line_diff::MAX_DIFF_BYTES;
            json!({
                "old": if oversized { json!({"repeat": "x\n", "times": MAX_HALF}) } else { json!(old) },
                "new": new,
                "budget": budget,
                "rows": rows.map(|rows| rows.iter().map(|row| json!({
                    "kind": kind(row.kind),
                    "oldLine": row.old_line,
                    "newLine": row.new_line,
                    "text": row.text,
                })).collect::<Vec<_>>()),
            })
        })
        .collect();
    check(
        "line_diff",
        json!({
            "maxBytes": line_diff::MAX_DIFF_BYTES,
            "workBudget": line_diff::WORK_BUDGET,
            "cases": cases,
        }),
    );
}

/// Half the size cap in two-byte lines, plus one: an old side alone over it.
const MAX_HALF: usize = line_diff::MAX_DIFF_BYTES / 2 + 1;
