//! Labels shared by session references in prose and prompt drafts.

/// The opening of the session's title; its slug when it has none.
pub fn session_mention_label(title: &str, slug: &str) -> String {
    let title = ui_core::collapse_whitespace(title);
    let title = title.trim();
    if title.is_empty() {
        return slug.to_string();
    }
    if title.chars().count() <= 24 {
        return title.to_string();
    }
    let opening = title.chars().take(24).collect::<String>();
    format!("{}…", opening.trim_end())
}
