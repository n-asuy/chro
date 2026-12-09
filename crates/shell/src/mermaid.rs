//! Native Mermaid rendering for conversation and editor previews.
//!
//! The original desktop delegates this surface to Mermaid.js. The GPUI port
//! keeps rendering native and deterministic by using mmdr's parser/layout/SVG
//! pipeline, including every diagram family currently recognized by Mermaid
//! and a lossless raw fallback for invalid or future syntax.

use mermaid_rs_renderer::{
    compute_layout, measure_svg_dimensions, parse_mermaid_strict, render_svg, LayoutConfig, Theme,
};

const MAX_MERMAID_BYTES: usize = 64 * 1024;
const MAX_MERMAID_LINES: usize = 2_000;

#[derive(Clone, Debug, PartialEq)]
pub struct MermaidDiagram {
    pub svg: String,
    pub width: f32,
    pub height: f32,
}

pub fn render_mermaid(code: &str, dark: bool) -> Result<MermaidDiagram, String> {
    if code.trim().is_empty() {
        return Err("Mermaid diagram is empty".into());
    }
    if code.len() > MAX_MERMAID_BYTES || code.lines().count() > MAX_MERMAID_LINES {
        return Err(format!(
            "Mermaid diagram exceeds the safe rendering limit ({MAX_MERMAID_BYTES} bytes or {MAX_MERMAID_LINES} lines)"
        ));
    }

    let mut theme = if dark {
        Theme::dark()
    } else {
        Theme::mermaid_default()
    };
    // Mermaid.js in chro-orig is initialized with `fontFamily: inherit`; the
    // native shell's inherited face is the bundled Inter family.
    theme.font_family =
        "Inter, ui-sans-serif, system-ui, -apple-system, 'Segoe UI', sans-serif".into();
    let layout_config = LayoutConfig::default();
    let parsed =
        parse_mermaid_strict(code).map_err(|error| format!("Invalid Mermaid syntax: {error}"))?;
    let layout = compute_layout(&parsed.graph, &theme, &layout_config);
    let dimensions = measure_svg_dimensions(&layout, &layout_config, None);
    let svg = render_svg(&layout, &theme, &layout_config);

    if !svg.starts_with("<svg") || svg.contains("<script") {
        return Err("Mermaid renderer produced unsafe SVG".into());
    }

    Ok(MermaidDiagram {
        svg,
        width: dimensions.width.max(1.0),
        height: dimensions.height.max(1.0),
    })
}

#[cfg(test)]
mod tests {
    use super::{render_mermaid, MAX_MERMAID_BYTES};

    #[test]
    fn flowcharts_render_as_safe_svg_with_edges_and_labels() {
        let diagram = render_mermaid(
            "flowchart LR\nA[Input] -->|parse & check| B{Ready?}\nB -.-> C[Ship]",
            false,
        )
        .unwrap();
        assert!(diagram.svg.starts_with("<svg"));
        assert!(diagram.svg.contains("Input"));
        assert!(diagram.svg.contains("parse &amp; check"));
        assert!(!diagram.svg.contains("<script"));
        assert!(diagram.width > diagram.height);
    }

    #[test]
    fn sequence_diagrams_follow_the_active_theme() {
        let diagram = render_mermaid(
            "sequenceDiagram\nparticipant U as User\nparticipant A as App\nU->>A: Open\nA-->>U: Ready",
            true,
        )
        .unwrap();
        assert!(diagram.svg.contains("User"));
        assert!(diagram.svg.contains("Ready"));
        assert!(diagram.svg.contains("#1f2020") || diagram.svg.contains("#ddd"));
    }

    #[test]
    fn all_native_mermaid_families_reach_svg_instead_of_raw_fallback() {
        let fixtures = [
            "classDiagram\nclass Animal {\n+String name\n}\nclass Dog\nAnimal <|-- Dog",
            "stateDiagram-v2\n[*] --> Idle\nIdle --> Active : start\nActive --> [*]",
            "erDiagram\nCUSTOMER ||--o{ ORDER : places\nCUSTOMER {\nstring id\n}",
            "pie showData\ntitle Share\n\"Yes\" : 70\n\"No\" : 30",
            "gantt\ntitle Build\ndateFormat YYYY-MM-DD\nsection Work\nShip :a1, 2026-01-01, 2d",
            "timeline\ntitle Releases\n2025 : Alpha\n2026 : Stable",
            "journey\ntitle Onboarding\nsection Start\nOpen app: 5: User",
            "mindmap\nroot((Chro))\n  Sessions\n  Files",
            "gitGraph\ncommit id:\"C0\"\nbranch feature\ncommit id:\"F1\"",
            "xychart-beta\ntitle \"Sales\"\nx-axis Q1, Q2\ny-axis Units\nbar [10, 20]",
            "quadrantChart\ntitle Reach\nx-axis Low --> High\ny-axis Low --> High\nA : [0.2, 0.8]",
            "sankey\nA, B, 10\nA, C, 5",
            "kanban\ntodo[To Do]\n  t1[Spec]\ndone[Done]\n  t2[Ship]",
            "C4Context\nPerson(user, \"User\")\nSystem(app, \"Chro\")\nRel(user, app, \"Uses\")",
            "block-beta\nA --> B\nB --> C",
            "architecture-beta\ngroup api(icon)[API]\nservice web(icon)[Web] in api\nservice db(icon)[DB] in api\nweb:R --> L:db",
            "requirementDiagram\nrequirement req1 {\nid: 1\ntext: Login\n}\nrequirement req2\nreq1 - satisfies -> req2",
            "zenuml\nAlice->Bob: Hello\nBob-->Alice: Reply",
            "packet\n0-3: \"Version\"\n4-7: \"IHL\"",
            "radar-beta\naxis Speed, Quality, Cost\ncurve Alpha {3,4,2}",
            "treemap-beta\nRoot: 100\n  Child: 40",
        ];

        for fixture in fixtures {
            let diagram = render_mermaid(fixture, false)
                .unwrap_or_else(|error| panic!("{}: {error}", fixture.lines().next().unwrap()));
            assert!(diagram.svg.starts_with("<svg"));
            assert!(diagram.width > 0.0 && diagram.height > 0.0);
        }
    }

    #[test]
    fn invalid_mermaid_stays_available_to_the_raw_fallback() {
        assert!(render_mermaid("not-a-diagram\n<script>alert(1)</script>", false).is_err());
    }

    #[test]
    fn oversized_mermaid_is_rejected_before_layout() {
        let oversized = format!("flowchart LR\nA-->B\n{}", "x".repeat(MAX_MERMAID_BYTES));
        let error = render_mermaid(&oversized, false).unwrap_err();
        assert!(error.contains("safe rendering limit"));
    }
}
