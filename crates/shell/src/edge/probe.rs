//! Explicitly compiled native measurement control. It only changes ordinary
//! model state and the clock, and records actual prepaint layout bounds.
//! No alternate renderer, screenshots, or reference images enter the app.
use super::model::{Panel, Talk};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Fixture {
    pub project_name: String,
    pub exchange: backend_protocol::TaskLastMessageResponse,
    pub pending_question: Option<String>,
    #[serde(default)]
    pub interaction_states: std::collections::BTreeMap<String, InteractionState>,
}
#[derive(Default, Deserialize)]
pub struct InteractionState {
    pub first_task_status: Option<super::model::Status>,
    #[serde(default)]
    pub play_sounds: bool,
}

pub fn fixture() -> Fixture {
    serde_json::from_str(include_str!(
        "../../testdata/20261124-edge-pixel-parity/harness/fixtures.json"
    ))
    .expect("shared edge fixture")
}

#[derive(Clone, Deserialize)]
pub struct Config {
    pub surface: String,
    #[serde(default)]
    pub serial: u64,
    #[serde(default)]
    pub clock_ms: u64,
    #[serde(default)]
    pub fixtures: bool,
    #[serde(default)]
    pub elapsed_ms: std::collections::BTreeMap<String, f64>,
    #[serde(default)]
    pub levels: Option<Vec<f32>>,
    /// A pointer target held over the surface (`row:<session id>`), so a
    /// hovered state is captured without moving the system cursor.
    #[serde(default)]
    pub pointer: Option<String>,
    /// Draw the edge window's last frame into a PNG at this absolute path,
    /// once per path. It needs no screen access.
    #[serde(default)]
    pub capture: Option<std::path::PathBuf>,
}

/// Writes the frame `config` asks for, unless it is there already. Drawing it
/// renders the shell, so call it outside an update of the shell.
pub fn capture(config: &Config, window: &mut gpui::Window, cx: &mut gpui::App) {
    let Some(path) = config.capture.as_deref().filter(|path| !path.exists()) else {
        return;
    };
    let written = window
        .render_to_image(cx)
        .map_err(|error| error.to_string())
        .and_then(|image| {
            image
                .save_with_format(path, image::ImageFormat::Png)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = written {
        tracing::warn!(%error, path = %path.display(), "edge capture not written");
    }
}

/// Seed only state flags of the four explicitly named synthetic sessions.
/// These flags do not start an executor or change any rendering branch.
pub fn prepare_tasks(tasks: &mut Vec<backend_protocol::Task>, config: &Config) -> Vec<String> {
    if !config.fixtures {
        return tasks.iter().map(|t| t.id.to_string()).collect();
    }
    let grow = config.surface.starts_with("grow-");
    tasks.retain(|task| grow || task.title != "Appended conversation");
    if grow
        && !tasks
            .iter()
            .any(|task| task.title == "Appended conversation")
    {
        if let Some(mut task) = tasks
            .iter()
            .find(|task| task.title == "Read conversation")
            .cloned()
        {
            task.id = "00000000-0000-4000-8000-000000000005"
                .parse()
                .expect("fixture id");
            task.title = "Appended conversation".into();
            task.icon = Some("book".into());
            tasks.push(task);
        }
    }
    let mut ids = Vec::new();
    for (index, title) in [
        "Needs your answer",
        "Working on changes",
        "Finished changes",
        "Read conversation",
    ]
    .iter()
    .enumerate()
    {
        if let Some(task) = tasks.iter_mut().find(|t| t.title == *title) {
            task.awaiting_input = index == 0;
            task.active_session_id = (index == 1).then(|| uuid::Uuid::from_u128(0x10));
            task.status = if index == 1 {
                backend_protocol::TaskStatus::InProgress
            } else if index == 3 {
                backend_protocol::TaskStatus::Pending
            } else {
                backend_protocol::TaskStatus::Completed
            };
            task.last_executor = Some("CODEX".into());
            task.branch = Some("fixture/edge".into());
            ids.push(task.id.to_string());
        }
    }
    if let Some(status) = fixture()
        .interaction_states
        .get(&config.surface)
        .and_then(|state| state.first_task_status)
    {
        if let Some(task) = tasks
            .iter_mut()
            .find(|task| task.title == "Needs your answer")
        {
            task.awaiting_input = status == super::model::Status::Waiting;
            task.active_session_id =
                (status == super::model::Status::Running).then(|| uuid::Uuid::from_u128(0x10));
            task.status = match status {
                super::model::Status::Running => backend_protocol::TaskStatus::InProgress,
                super::model::Status::Idle => backend_protocol::TaskStatus::Pending,
                _ => backend_protocol::TaskStatus::Completed,
            };
        }
    }
    if grow {
        if let Some(task) = tasks
            .iter()
            .find(|task| task.title == "Appended conversation")
        {
            ids.push(task.id.to_string());
        }
    }
    ids
}

pub fn apply(state: &mut super::State, config: &Config, ids: &[String]) {
    state.parity_config = Some(config.clone());
    // The reference captures dock the edge on the right of the screen.
    state.prefs.side = super::model::Side::Right;
    state.prefs.play_sounds = fixture()
        .interaction_states
        .get(&config.surface)
        .is_some_and(|state| state.play_sounds);
    state.hidden = config.surface == "hidden";
    state.hidden_at = state.hidden.then_some(config.clock_ms);
    if config.surface == "take" {
        state.take_generation = 1;
    }
    if matches!(config.surface.as_str(), "flash" | "list-flash") {
        state
            .flashes
            .entry(ids.first().cloned().unwrap_or_default())
            .or_insert(config.clock_ms);
    } else if let Some(id) = ids.first() {
        state.flashes.remove(id);
    }
    state.levels = config.levels.clone().unwrap_or_else(|| {
        if config.surface == "talk-levels" {
            vec![0.1, 0.4, 0.8, 1.0]
        } else {
            Vec::new()
        }
    });
    state.more_open = matches!(
        config.surface.as_str(),
        "more"
            | "settings"
            | "settings-look"
            | "settings-look-sound"
            | "settings-language"
            | "settings-language-hover"
            | "settings-voice-model"
    );
    state.hint = config.surface == "hint";
    state.customize = config
        .surface
        .starts_with("list-customize")
        .then(super::model::Customize::default);
    state.notices.shown = (config.surface == "notice").then(|| super::model::Notice {
        task: ids.first().cloned().unwrap_or_default(),
        kind: super::model::AttentionKind::Question,
        at: 0,
    });
    state.settings_page = match config.surface.as_str() {
        "settings-look" | "settings-look-sound" => Some(super::model::SettingsPage::Look),
        "settings-language" | "settings-language-hover" => {
            Some(super::model::SettingsPage::Language)
        }
        "settings-voice-model" => Some(super::model::SettingsPage::VoiceModel),
        _ => None,
    };
    state.expanded = !matches!(
        config.surface.as_str(),
        "collapsed" | "notice" | "hint" | "take" | "grow-collapsed"
    );
    let first = ids.first().cloned().unwrap_or_default();
    state.panel = match config.surface.as_str() {
        "list"
        | "list-running"
        | "list-done"
        | "list-idle"
        | "list-flash"
        | "list-customize"
        | "list-customize-hover" => Panel::List { held: true },
        "settings"
        | "settings-look"
        | "settings-look-sound"
        | "settings-language"
        | "settings-language-hover"
        | "settings-voice-model" => Panel::Settings,
        "preview" => Panel::Peek(first.clone()),
        "preview-done" => Panel::Peek(ids.get(2).cloned().unwrap_or_default()),
        "preview-running" => Panel::Peek(ids.get(1).cloned().unwrap_or_default()),
        "session" => Panel::Session(first.clone()),
        _ => Panel::Closed,
    };
    state.talk = if matches!(config.surface.as_str(), "talk" | "talk-levels") {
        Talk::Listening {
            target: super::model::Target::NewSession(None),
            text: "Please check these changes".into(),
        }
    } else if config.surface == "receipt" {
        Talk::Sent {
            text: "Please check these changes".into(),
            title: "Needs your answer".into(),
            until: u64::MAX,
        }
    } else {
        Talk::Idle
    };
    state.pointer = matches!(config.surface.as_str(), "tiles-focus" | "tiles-hover")
        .then(|| format!("tile:{first}"));
    if config.surface == "list-customize-hover" {
        state.pointer = Some("control:customize/1".into());
    }
    if config.surface == "settings-language-hover" {
        state.pointer = Some("control:language/ar".into());
    }
    if let Some(pointer) = &config.pointer {
        state.pointer = Some(pointer.clone());
    }
    state.slots = Some(super::model::Slots {
        slots: ids.to_vec(),
        line: Default::default(),
    });
}

pub struct GeometrySample {
    pub region: super::model::HitRegion,
    pub layout: gpui::Bounds<gpui::Pixels>,
    pub transform: gpui::coordinate_mapping::CoordinateMapping,
}

/// The speech status the host reported, in the shape the geometry report
/// has always carried it; `null` before the host reported one.
pub fn dictation_report(voice: Option<&crate::dictation_flow::VoiceStatus>) -> serde_json::Value {
    use ui_core::host::SpeechModel;
    let Some(voice) = voice else {
        return serde_json::Value::Null;
    };
    let model = match &voice.model {
        SpeechModel::Absent => serde_json::json!({"state": "absent"}),
        SpeechModel::Downloading { received_bytes } => {
            serde_json::json!({"state": "downloading", "receivedBytes": received_bytes})
        }
        SpeechModel::Failed(reason) => serde_json::json!({"state": "failed", "reason": reason}),
        SpeechModel::Installed => serde_json::json!({"state": "installed"}),
    };
    serde_json::json!({
        "supported": voice.supported,
        "model": model,
        "totalBytes": voice.total_bytes,
        "languages": voice.languages.iter().map(|(code, _)| code).collect::<Vec<_>>(),
    })
}

/// The geometry report of one measured frame: every measured element's
/// box, layout box and transform, with the run's observed `data`.
pub fn geometry_report(
    regions: &[GeometrySample],
    bounds: gpui::Bounds<gpui::Pixels>,
    scale: f32,
    data: &serde_json::Value,
    config: &Config,
) -> serde_json::Value {
    let mut coordinate_mappings = Vec::new();
    let mut mapping_ids = std::collections::BTreeMap::new();
    let measured=regions.iter().map(|sample|{
        let mapping = format!("{:?}", sample.transform);
        let mapping_id = *mapping_ids.entry(mapping.clone()).or_insert_with(|| {
            let index = coordinate_mappings.len(); coordinate_mappings.push(mapping); index
        });
        let r=&sample.region;
        serde_json::json!({"id":r.id,"coordinate_mapping":mapping_id,"box":{"x":r.rect.x,"y":r.rect.y,"width":r.rect.width,"height":r.rect.height},
            "layout_box":{"x":f32::from(sample.layout.origin.x),"y":f32::from(sample.layout.origin.y),"width":f32::from(sample.layout.size.width),"height":f32::from(sample.layout.size.height)},
            "transform":{"rotation_scale":sample.transform.rotation_scale,"translation":sample.transform.translation}})
    }).collect::<Vec<_>>();
    serde_json::json!({"surface":config.surface,"serial":config.serial,"clock_ms":config.clock_ms,"scale":scale,"viewport":{"width":f32::from(bounds.size.width),"height":f32::from(bounds.size.height)},"elements":measured,"coordinate_mappings":coordinate_mappings,"data":data})
}

#[cfg(test)]
mod fixture_lifecycle_tests {
    use super::*;

    #[test]
    fn the_dictation_report_keeps_the_speech_status_shape() {
        let voice = crate::dictation_flow::VoiceStatus {
            supported: true,
            model: ui_core::host::SpeechModel::Absent,
            total_bytes: 2_520_744_608,
            languages: vec![
                ("ar".into(), "Arabic".into()),
                ("cs".into(), "Czech".into()),
            ],
        };
        assert_eq!(
            dictation_report(Some(&voice)),
            serde_json::json!({
                "supported": true,
                "model": {"state": "absent"},
                "totalBytes": 2_520_744_608_u64,
                "languages": ["ar", "cs"],
            })
        );
        assert_eq!(dictation_report(None), serde_json::Value::Null);
    }

    #[test]
    fn frozen_flash_survives_an_ordinary_feed_observation() {
        let mut state = super::super::test_state();
        let config: Config = serde_json::from_value(serde_json::json!({
            "surface": "list-flash", "clock_ms": 10_000, "fixtures": true
        }))
        .unwrap();
        let id = "synthetic-flash".to_owned();
        apply(&mut state, &config, std::slice::from_ref(&id));
        assert!(state.flashes.contains_key(&id));
        // The production feed callback expires flashes with the ordinary model
        // clock. A frozen fixture must supply a timestamp in that same clock.
        state.observe_flashes(&[], 1);
        assert!(state.flashes.contains_key(&id));
        assert_eq!(state.flashes[&id], config.clock_ms);
    }
}
