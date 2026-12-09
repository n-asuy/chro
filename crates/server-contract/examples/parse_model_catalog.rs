//! Decode a captured model/list response without starting the desktop app.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("expected model/list response path")?;
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let (models, cursor) =
        server_contract::model_catalog::parse_codex_page(raw.get("result").cloned().unwrap_or(raw))
            .map_err(std::io::Error::other)?;
    if cursor.is_some() {
        return Err("capture contains another page".into());
    }
    println!("{}", serde_json::to_string_pretty(&models)?);
    Ok(())
}
