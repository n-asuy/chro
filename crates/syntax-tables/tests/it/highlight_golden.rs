use super::support;

use std::io::Read as _;

pub(super) fn lazy_concurrent_loading_preserves_every_highlight_golden() {
    syntax_tables::ensure_linked();
    assert_eq!(syntax_tables::loaded_tables(), (0, 0));
    let mut highlighter = arborium::Highlighter::new();
    assert_eq!(syntax_tables::loaded_tables(), (0, 0));
    let lean = support::inputs()
        .into_iter()
        .find(|row| row["language"] == "lean")
        .expect("large grammar fixture");
    let source = lean["source"].as_str().expect("sample source");
    let outputs = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    arborium::Highlighter::new()
                        .highlight("lean", source)
                        .unwrap()
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(outputs.iter().all(|output| output == &outputs[0]));
    assert_eq!(highlighter.highlight("lean", source).unwrap(), outputs[0]);
    #[cfg(feature = "compressed")]
    assert_eq!(syntax_tables::loaded_tables().0, 1);

    let mut expected = String::new();
    flate2::read::ZlibDecoder::new(&include_bytes!("../highlight-golden.json.zlib")[..])
        .read_to_string(&mut expected)
        .expect("decode frozen original highlight output");
    let expected: serde_json::Value = serde_json::from_str(&expected).unwrap();
    let actual = support::snapshot();
    for kind in ["native", "application"] {
        let before = expected[kind].as_array().unwrap();
        let after = actual[kind].as_array().unwrap();
        assert_eq!(before.len(), after.len());
        for (before, after) in before.iter().zip(after) {
            assert_eq!(
                after, before,
                "{kind} language {}: actual vs expected",
                before["language"]
            );
        }
    }
    #[cfg(feature = "compressed")]
    assert_eq!(syntax_tables::loaded_tables().0, 110);
}
