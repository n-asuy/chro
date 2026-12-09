//! One real headless query using the production Codex client and parser.
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pages = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        executors::executors::codex::list_model_pages(),
    )
    .await??;
    let mut models = Vec::new();
    for page in &pages {
        models.extend(
            server_contract::model_catalog::parse_codex_page(page.clone())
                .map_err(std::io::Error::other)?
                .0,
        );
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({"pages":pages,"models":models}))?
    );
    Ok(())
}
