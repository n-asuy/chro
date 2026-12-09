use render_gpui::diagram::render_diagram;
use scene::diagram::DiagramTheme;

#[test]
fn native_graph_layout_cases_render_in_both_themes() {
    let fixtures = [
        ("flowchart", "flowchart LR\nA[Input] --> B[Output]", &["Input", "Output"][..]),
        ("class", "classDiagram\nclass Animal\nclass Dog\nAnimal <|-- Dog", &[][..]),
        ("state", "stateDiagram-v2\n[*] --> Idle\nIdle --> Active : start\nActive --> [*]", &[][..]),
        ("sequence", "sequenceDiagram\nAlice->>Bob: Hello\nBob-->>Alice: Reply", &[][..]),
        ("entity relationship", "erDiagram\nCUSTOMER ||--o{ ORDER : places", &[][..]),
        ("requirement", "requirementDiagram\nrequirement login {\nid: 1\ntext: Login\nrisk: low\nverifymethod: test\n}", &[][..]),
        ("architecture", "architecture-beta\nservice web(server)[Web]\nservice db(database)[Database]\nweb:R --> L:db", &[][..]),
        ("authored elk", "---\nconfig:\n  layout: elk\n---\nflowchart LR\nA[Input] --> B[Output]", &["Input", "Output"][..]),
    ];
    for (name, source, labels) in fixtures {
        for (theme_name, theme) in [
            ("light", DiagramTheme::light()),
            ("dark", DiagramTheme::dark()),
        ] {
            let case = format!("{name}/{theme_name}");
            let artifact =
                render_diagram(source, theme).unwrap_or_else(|error| panic!("{case}: {error}"));
            assert!(artifact.svg.starts_with("<svg"), "{case}: SVG document");
            assert!(!artifact.svg.contains("<script"), "{case}: no scripts");
            assert!(artifact.natural_size.width > 0.0, "{case}: positive width");
            assert!(
                artifact.natural_size.height > 0.0,
                "{case}: positive height"
            );
            for label in labels {
                assert!(artifact.svg.contains(label), "{case}: label {label}");
            }
        }
    }
}
