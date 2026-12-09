//! Edge session glyphs share the inbox renderer and the single SVG asset set.
pub fn render(value: Option<&str>, size: f32, color: gpui::Rgba) -> gpui::Svg {
    crate::session_icons::render(value, size, color)
        .pixel_snap()
        .raster_at_device_scale()
}

/// Only edge chrome lives here; session assets belong to session_icons.
pub fn asset(path: &str) -> Option<&'static [u8]> {
    match path {
        // CSS radial-gradient(circle, var(--edge-chip) 13px, transparent 13.5px).
        "icons/edge/more-selected.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 34 32"><defs><radialGradient id="selected" gradientUnits="userSpaceOnUse" cx="17" cy="16" r="13.5"><stop offset="0" stop-color="currentColor"/><stop offset="0.9629629629629629" stop-color="currentColor"/><stop offset="1" stop-color="currentColor" stop-opacity="0"/></radialGradient></defs><path d="M0 0H34V32H0Z" fill="url(#selected)"/></svg>"#),
        // Lucide 0.441.0, as used by the original edge session panel.
        "icons/edge/card-mic.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22"/></svg>"#),
        "icons/edge/card-camera.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14.5 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3l-2.5-3z"/><circle cx="12" cy="13" r="3"/></svg>"#),
        "icons/edge/card-external-link.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></svg>"#),
        "icons/edge/flare-top.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="6" viewBox="0 0 6 6"><defs><radialGradient id="flare" cx="0" cy="0" r="1.4142135623730951"><stop offset="0" stop-color="white" stop-opacity="0"/><stop offset="0.6599663496017456" stop-color="white" stop-opacity="0"/><stop offset="0.7071068286895752" stop-color="white"/><stop offset="1" stop-color="white"/></radialGradient></defs><path d="M0 0H6V6H0Z" fill="url(#flare)"/></svg>"#),
        "icons/edge/flare-bottom.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="6" viewBox="0 0 6 6"><defs><radialGradient id="flare" cx="0" cy="1" r="1.4142135623730951"><stop offset="0" stop-color="white" stop-opacity="0"/><stop offset="0.6599663496017456" stop-color="white" stop-opacity="0"/><stop offset="0.7071068286895752" stop-color="white"/><stop offset="1" stop-color="white"/></radialGradient></defs><path d="M0 0H6V6H0Z" fill="url(#flare)"/></svg>"#),
        "icons/edge/app.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="4.75" width="17" height="14.5" rx="2.5" /> <path d="M3.5 9h17" /> <circle cx="6.4" cy="6.9" r="0.55" fill="currentColor" stroke="none" /> <circle cx="8.6" cy="6.9" r="0.55" fill="currentColor" stroke="none" /></svg>"#),
        "icons/edge/feedback.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="12" cy="14" rx="5" ry="6" /> <path d="M12 8v12M7 14H3.5M20.5 14H17M7.8 10.5 5 8.5M16.2 10.5l2.8-2M7.8 17.5 5 19.5M16.2 17.5l2.8 2" /> <path d="M9 8.5a3 3 0 0 1 6 0" /></svg>"#),
        "icons/edge/status-arc.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="5" cy="5" r="3.9" stroke-dasharray="17 7.5"/></svg>"#),
        "icons/edge/mic.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="2.75" width="6" height="11.5" rx="3" /> <path d="M5.75 11a6.25 6.25 0 0 0 12.5 0" /> <path d="M12 17.25v3.5" /> <path d="M8.75 20.75h6.5" /></svg>"#),
        "icons/edge/camera.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 7.25h2.6l1.4-2.1a1 1 0 0 1 .83-.45h4.84a1 1 0 0 1 .83.45l1.4 2.1h2.6a2 2 0 0 1 2 2v8.5a2 2 0 0 1-2 2H4.75a2 2 0 0 1-2-2v-8.5a2 2 0 0 1 2-2Z" /> <circle cx="12" cy="13.1" r="3.4" /></svg>"#),
        // Lucide 0.441.0 paths used by the original list, with its CSS strokes.
        "icons/edge/list-plus.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="M12 5v14"/></svg>"#),
        "icons/edge/list-mic.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><path d="M12 19v3"/></svg>"#),
        "icons/edge/sort-check.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 12.5 10 17l8.5-9.5" /></svg>"#),
        "icons/edge/sort.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M8 4.5v15M4.25 15.75 8 19.5l3.75-3.75" /> <path d="M16 19.5v-15M12.25 8.25 16 4.5l3.75 3.75" /></svg>"#),
        "icons/edge/check.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 12.5 10 17l8.5-9.5" /></svg>"#),
        "icons/edge/arrowup.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19.5v-15M5.75 10.75 12 4.5l6.25 6.25" /></svg>"#),
        "icons/edge/gear.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3" /> <path d="M12 2.75v2.5M12 18.75v2.5M2.75 12h2.5M18.75 12h2.5M5.46 5.46l1.77 1.77M16.77 16.77l1.77 1.77M5.46 18.54l1.77-1.77M16.77 7.23l1.77-1.77" /> <circle cx="12" cy="12" r="6.25" /></svg>"#),
        "icons/edge/palette.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3.25a8.75 8.75 0 1 0 0 17.5c1.2 0 1.8-.8 1.8-1.7 0-1.4-1.3-1.6-1.3-2.8 0-1 .8-1.8 1.8-1.8h2.2a4.25 4.25 0 0 0 4.25-4.25c0-3.9-3.9-7-8.75-7Z" /> <circle cx="7.6" cy="11.5" r="1.2" fill="currentColor" stroke="none" /> <circle cx="9.8" cy="7.6" r="1.2" fill="currentColor" stroke="none" /> <circle cx="14.4" cy="7.4" r="1.2" fill="currentColor" stroke="none" /></svg>"#),
        "icons/edge/globe.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="8.5" /> <path d="M3.5 12h17" /> <path d="M12 3.5c2.4 2.3 3.6 5.2 3.6 8.5s-1.2 6.2-3.6 8.5c-2.4-2.3-3.6-5.2-3.6-8.5s1.2-6.2 3.6-8.5Z" /></svg>"#),
        "icons/edge/download.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4.5v10M7.75 10.75 12 15l4.25-4.25" /> <path d="M4.75 15.5v2a2 2 0 0 0 2 2h10.5a2 2 0 0 0 2-2v-2" /></svg>"#),
        "icons/edge/chevronright.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M9.5 5.5 16 12l-6.5 6.5" /></svg>"#),
        "icons/edge/chevronleft.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M14.5 5.5 8 12l6.5 6.5" /></svg>"#),
        "icons/edge/keyboard.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="2.75" y="6" width="18.5" height="12" rx="2" /> <path d="M6.5 9.5h.01M10 9.5h.01M14 9.5h.01M17.5 9.5h.01M6.5 12.75h.01M17.5 12.75h.01M9 15.25h6" /></svg>"#),
        "icons/edge/speaker.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 9.5h3l4.5-4v13l-4.5-4h-3z" /> <path d="M15.5 9a4 4 0 0 1 0 6M18 6.5a7.5 7.5 0 0 1 0 11" /></svg>"#),
        "icons/edge/edge.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M15 6.5 9.5 12l5.5 5.5" /> <path d="M19.5 4v16" /></svg>"#),
        "icons/edge/power.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3.5v8" /> <path d="M7.2 6.3a7.5 7.5 0 1 0 9.6 0" /></svg>"#),
        "icons/edge/externallink.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 4.5h6v6M19.5 4.5 11 13" /> <path d="M17.5 13.5v4a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2h4" /></svg>"#),
        "icons/edge/inbox.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.75 13.25v4a2.5 2.5 0 0 0 2.5 2.5h11.5a2.5 2.5 0 0 0 2.5-2.5v-4" /><path d="M3.75 13.25 6.1 6.3A2.2 2.2 0 0 1 8.2 4.75h7.6a2.2 2.2 0 0 1 2.1 1.55l2.35 6.95" /><path d="M3.75 13.25h4.4l1.2 2.5h5.3l1.2-2.5h4.4" /></svg>"#),
        "icons/edge/all.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><path d="M4.75 6.5h.01M4.75 12h.01M4.75 17.5h.01" stroke-width="2"/><path d="M9 6.5h10.5M9 12h10.5M9 17.5h10.5"/></svg>"#),
        "icons/edge/more.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="5.5" cy="12" r="1.7"/><circle cx="12" cy="12" r="1.7"/><circle cx="18.5" cy="12" r="1.7"/></svg>"#),
        // The list's fold row: the original's hairline dots, kept apart from
        // the bolder shared `icons/ellipsis.svg` of the main window.
        "icons/edge/ellipsis.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><path d="M5 12h.01M12 12h.01M19 12h.01"/></svg>"#),
        "icons/edge/tab-ring.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 7 7" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="butt"><circle cx="3.5" cy="3.5" r="2.9"/></svg>"#),
        // SVG pathLength=100 uses the original geometry metric, not 2πr.
        // Exact normalized values are bound to svg-dash-reference.json.
        "icons/edge/tab-arc.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 7 7" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="butt"><circle cx="3.5" cy="3.5" r="2.9" stroke-dasharray="5.326952934265137 12.429556846618652"/></svg>"#),
        "icons/edge/tile-ring.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 30" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><circle cx="15.0" cy="15.0" r="14"/></svg>"#),
        "icons/edge/tile-arc.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 30" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><circle cx="15.0" cy="15.0" r="14" stroke-dasharray="19.22750518798828 68.1702456665039"/></svg>"#),

        "icons/camera.svg" => crate::session_icons::asset("icons/session/camera.svg"),
        _ => None,
    }
}

#[cfg(test)]
mod reference_tests {
    #[test]
    fn normalized_circle_dashes_retain_original_svg_path_length_semantics() {
        let spec: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/svg-dash-reference.json"
        ))
        .unwrap();
        for name in ["tab", "tile"] {
            let source =
                std::str::from_utf8(super::asset(&format!("icons/edge/{name}-arc.svg")).unwrap())
                    .unwrap();
            let reference = &spec["cases"][name];
            let dash = reference["dasharray"].as_str().unwrap();
            assert!(source.contains(&format!("stroke-dasharray=\"{dash}\"")));
            let numbers = dash
                .split_whitespace()
                .map(|n| n.parse::<f64>().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(
                numbers.iter().sum::<f64>(),
                reference["length"].as_f64().unwrap()
            );
        }
    }
}

#[cfg(test)]
mod flare_reference_tests {
    #[test]
    fn flare_radial_radius_and_stop_table_match_original_css_paint() {
        let spec: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-flare-gradient.json"
        ))
        .unwrap();
        for side in ["top", "bottom"] {
            let source =
                std::str::from_utf8(super::asset(&format!("icons/edge/flare-{side}.svg")).unwrap())
                    .unwrap();
            assert!(source.contains(&format!(
                "r=\"{}\"",
                spec["normalized_radius"].as_str().unwrap()
            )));
            for offset in spec["normalized_stops"].as_array().unwrap() {
                assert!(source.contains(&format!("offset=\"{}\"", offset.as_str().unwrap())));
            }
        }
        assert_eq!(
            spec["original_paint"]["radius_device_px"].as_f64().unwrap() as f32,
            (6.0_f32 * 2.0) * 2.0_f32.sqrt()
        );
    }
}
