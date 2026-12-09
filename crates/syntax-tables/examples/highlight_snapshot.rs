#[path = "../tests/support/mod.rs"]
mod support;

fn main() {
    let snapshot = support::snapshot();
    eprintln!("loaded_tables={:?}", syntax_tables::loaded_tables());
    println!(
        "{}",
        serde_json::to_string(&snapshot).expect("snapshot serializes")
    );
}
