#[cfg(test)]
mod tests {
    use super::*;

    const PACK_KEY: &str = include_str!("../../native-packs/tests/fixtures/public.pub");

    fn dictation(dir: &Path) -> Dictation {
        let packs = native_packs::Config::new(
            "https://packs.invalid/",
            &crate::model::engine_directory(dir),
            "0.0.0",
            "test-target",
            PACK_KEY,
        )
        .unwrap();
        Dictation::new(dir, "chro".into(), packs)
    }

    #[test]
    fn remote_switch_announces_readiness_without_installing_a_model() {
        let dir = tempfile::tempdir().unwrap();
        let engine = dictation(dir.path());
        let mut events = engine.subscribe();
        let mut config = RemoteSttConfig {
            url: "ssh://box:80".into(),
            model: None,
            api_key: Some("private-value".into()),
        };
        engine.set_remote(Some(config.clone())).unwrap();
        let Event::Status(status) = events.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(status.model, ModelState::Installed);
        assert_eq!(status.remote_url.as_deref(), Some("ssh://box:80"));
        assert!(!serde_json::to_string(&status)
            .unwrap()
            .contains("private-value"));
        assert_eq!(engine.local_model_state(), ModelState::Absent);
        config.url = "broken".into();
        assert!(engine.set_remote(Some(config)).is_err());
        assert!(engine.is_remote());
        engine.set_remote(None).unwrap();
        assert_eq!(engine.status().model, ModelState::Absent);
        assert!(serde_json::to_value(engine.status())
            .unwrap()
            .get("remoteUrl")
            .is_none());
    }

    #[test]
    fn the_status_travels_in_the_renderers_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let status = serde_json::to_value(dictation.status()).unwrap();
        assert_eq!(status["model"], serde_json::json!({ "state": "absent" }));
        assert_eq!(status["totalBytes"], 2_520_744_608u64);
        dictation.set_download(Download::Running {
            received: 5,
            cancel: None,
        });
        assert_eq!(
            serde_json::to_value(dictation.model_state()).unwrap(),
            serde_json::json!({ "state": "downloading", "receivedBytes": 5 })
        );
        dictation.set_download(Download::Failed("no network".into()));
        assert_eq!(
            serde_json::to_value(dictation.model_state()).unwrap(),
            serde_json::json!({ "state": "failed", "reason": "no network" })
        );
    }

    #[test]
    fn the_microphone_is_one_windows_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let composer = dictation.take("window-1").unwrap();
        assert!(dictation.take("edge").is_none());
        assert!(dictation.listening_in(|label| label == "window-1"));
        assert!(!dictation.listening_in(|label| label == "edge"));
        // Another window cannot end it.
        assert!(!dictation.release_owner("edge"));
        assert!(dictation.holds(&composer));
        assert!(dictation.release_owner("window-1"));
        assert!(dictation.take("edge").is_some());
    }

    #[test]
    fn an_ended_start_does_not_take_a_later_one_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let first = dictation.take("edge").unwrap();
        dictation.release_owner("edge");
        let second = dictation.take("edge").unwrap();
        assert!(!dictation.holds(&first));
        dictation.release(&first);
        assert!(dictation.holds(&second));
    }

    #[tokio::test]
    async fn foreign_stops_and_cancels_preserve_the_pending_gesture() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        dictation.take("edge").unwrap();
        assert_eq!(dictation.session_status().status, SessionStatus::Starting);
        assert!(dictation.stop_text("other").await.unwrap().is_empty());
        dictation.cancel("other").await.unwrap();
        assert_eq!(dictation.session_status().status, SessionStatus::Starting);
        dictation.cancel("edge").await.unwrap();
        assert_eq!(dictation.session_status().status, SessionStatus::Idle);
        assert!(dictation.take("composer").is_some());
    }

    #[tokio::test]
    async fn cancellation_during_finalization_releases_ownership_and_suppresses_late_text() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let claim = dictation.take("edge").unwrap();
        dictation.observation.update("edge", claim.start, |state| {
            state.status = SessionStatus::Finalizing
        });
        assert!(dictation.stop_text("edge").await.unwrap().is_empty());
        assert!(dictation.take("composer").is_none());
        dictation.cancel("edge").await.unwrap();
        dictation.take("composer").unwrap();
        assert!(!dictation
            .observation
            .complete("edge", claim.start, "late text".into(), None));
        assert_eq!(
            dictation.session_status().owner.as_deref(),
            Some("composer")
        );
    }

    #[tokio::test]
    async fn failed_starts_report_an_error_and_can_be_cleared_or_retried() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let outcome = dictation.start("edge", None, true).await.unwrap();
        assert!(matches!(
            outcome,
            DictationStart::ModelMissing | DictationStart::Unavailable { .. }
        ));
        assert_eq!(dictation.status().session.status, SessionStatus::Error);
        assert!(dictation.session_status().error.is_some());
        assert!(!dictation.listening_in(|_| true));
        dictation.cancel("edge").await.unwrap();
        assert_eq!(dictation.session_status().status, SessionStatus::Idle);
        assert!(dictation.session_status().error.is_none());
        assert!(dictation.take("composer").is_some());
    }

    #[tokio::test]
    async fn a_busy_start_blocks_only_the_requester_in_every_active_phase() {
        for phase in [
            SessionStatus::Starting,
            SessionStatus::Listening,
            SessionStatus::Finalizing,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let dictation = dictation(dir.path());
            let active = dictation.take("composer").unwrap();
            dictation
                .observation
                .update("composer", active.start, |state| state.status = phase);
            let before = dictation.session_status();
            let mut events = dictation.subscribe_events();
            let outcome = dictation.start("edge-capture", None, true).await.unwrap();
            assert_eq!(outcome, DictationStart::Busy);
            let blocked = events.recv().await.unwrap();
            assert_eq!(blocked.owner, "edge-capture");
            assert_eq!(blocked.event, SessionEvent::Blocked);
            assert_ne!(blocked.generation, active.start);
            assert_eq!(dictation.session_status(), before);
            assert!(dictation.holds(&active));
            dictation.cancel("edge-capture").await.unwrap();
            assert_eq!(dictation.session_status(), before);
        }
    }

    #[tokio::test]
    async fn a_duplicate_start_cannot_replace_its_recording_or_late_permission_request() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let active = dictation.take("edge-capture").unwrap();
        let mut events = dictation.subscribe_events();
        dictation.start("edge-capture", None, true).await.unwrap();
        assert_eq!(events.recv().await.unwrap().event, SessionEvent::Blocked);
        assert!(dictation.holds(&active));
    }

    #[tokio::test]
    async fn the_start_event_reports_missing_weights_separately_from_an_unavailable_platform() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let mut events = dictation.subscribe_events();
        dictation.start("edge-capture", None, true).await.unwrap();
        let event = events.recv().await.unwrap();
        assert_eq!(event.owner, "edge-capture");
        assert_eq!(event.generation, dictation.session_status().generation);
        if SUPPORTED {
            assert_eq!(event.event, SessionEvent::ModelMissing);
        } else {
            assert!(matches!(event.event, SessionEvent::Unavailable(_)));
        }
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn the_start_event_vocabulary_maps_each_outcome_without_an_event_for_cancellation() {
        for (outcome, event) in [
            (DictationStart::Started, Some(SessionEvent::Listening)),
            (
                DictationStart::ModelMissing,
                Some(SessionEvent::ModelMissing),
            ),
            (DictationStart::Busy, Some(SessionEvent::Blocked)),
            (
                DictationStart::Blocked {
                    privacy: Privacy::Microphone,
                },
                Some(SessionEvent::Blocked),
            ),
            (
                DictationStart::Unavailable {
                    reason: "no device".into(),
                },
                Some(SessionEvent::Unavailable("no device".into())),
            ),
            (DictationStart::Cancelled, None),
        ] {
            assert_eq!(outcome.session_event(), event);
        }
    }

    /// Sparse files of the pinned sizes: installed by size, no weights.
    fn place_model_files(dictation: &Dictation) {
        let model = dictation.model_directory().to_path_buf();
        std::fs::create_dir_all(&model).unwrap();
        for file in [crate::model::DECODER, crate::model::PROJECTOR] {
            std::fs::File::create(model.join(file.name))
                .unwrap()
                .set_len(file.size)
                .unwrap();
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    async fn model_files_without_the_engine_are_not_installed_and_never_fetch_on_start() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        place_model_files(&dictation);
        assert_eq!(dictation.model_state(), ModelState::Absent);
        let outcome = dictation.start("composer", None, false).await.unwrap();
        assert_eq!(outcome, DictationStart::ModelMissing);
        assert!(!dictation.listening_in(|_| true));
        // Starting is not a download: nothing was written for the engine.
        assert!(!crate::model::engine_directory(dir.path()).exists());
    }

    #[tokio::test]
    async fn the_download_fetches_the_engine_first_and_stops_when_it_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let error = dictation.download_all(|_| {}).await.unwrap_err();
        assert!(format!("{error:#}").starts_with("the dictation engine could not be downloaded"));
        // No model bytes were requested before the engine was in place.
        assert_eq!(dictation.model.received_bytes(), 0);
        assert!(!dictation.model_directory().exists());
    }

    #[tokio::test]
    async fn removing_the_model_releases_only_its_engine_reference() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        place_model_files(&dictation);
        let engine = crate::model::engine_directory(dir.path());
        let own_reference = engine.join("0.0.0/test-target");
        let other_reference = engine.join("another-release/test-target");
        std::fs::create_dir_all(&own_reference).unwrap();
        std::fs::create_dir_all(&other_reference).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [
                engine.clone(),
                engine.join("0.0.0"),
                own_reference.clone(),
                engine.join("another-release"),
                other_reference.clone(),
            ] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        dictation.remove_model().await.unwrap();
        assert!(!own_reference.exists());
        assert!(other_reference.exists(), "another application owns this reference");
        assert!(!dictation.model_directory().exists());
        dictation.remove_model().await.unwrap();
    }

    #[tokio::test]
    async fn stopping_before_permission_resolves_finishes_once_without_listening() {
        let dir = tempfile::tempdir().unwrap();
        let dictation = dictation(dir.path());
        let claim = dictation.take("edge-capture").unwrap();
        let mut events = dictation.subscribe_events();
        assert!(dictation
            .stop_text("edge-capture")
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            events.recv().await.unwrap(),
            OwnerEvent {
                owner: "edge-capture".into(),
                generation: claim.start,
                event: SessionEvent::Stopped(String::new()),
            }
        );
        assert!(!dictation.holds(&claim));
        assert_eq!(dictation.session_status().status, SessionStatus::Idle);
        dictation.stop_text("edge-capture").await.unwrap();
        dictation.cancel("edge-capture").await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn failed_recognition_never_auto_sends_a_partial_message() {
        let transcript = Transcript {
            pieces: vec!["readable".into(), "text".into()],
            error: None,
        };
        assert_eq!(
            SessionEvent::from(&transcript),
            SessionEvent::Stopped("readable text".into())
        );
        let failed = Transcript {
            error: Some("timed out".into()),
            ..transcript
        };
        assert_eq!(
            SessionEvent::from(&failed),
            SessionEvent::Failed("timed out".into())
        );
        assert_eq!(
            crate::transcript::join_pieces(&failed.pieces),
            "readable text"
        );
    }

    #[test]
    fn a_start_reports_its_outcome_by_name() {
        assert_eq!(
            serde_json::to_value(DictationStart::ModelMissing).unwrap(),
            serde_json::json!({ "outcome": "modelMissing" })
        );
        assert_eq!(
            serde_json::to_value(DictationStart::Blocked {
                privacy: Privacy::Microphone
            })
            .unwrap(),
            serde_json::json!({ "outcome": "blocked", "privacy": "microphone" })
        );
    }
}
