//! The process's on-device speech engine, which the host's media adapter
//! and the edge window share.
use speech_to_text::Dictation;
use std::sync::{Arc, OnceLock};

pub fn engine() -> Arc<Dictation> {
    static ENGINE: OnceLock<Arc<Dictation>> = OnceLock::new();
    Arc::clone(ENGINE.get_or_init(|| {
        let root = model_root(
            &settings::app_data_dir(),
            &settings::server_database_path(),
            settings::isolated_server_config_path().is_some(),
        );
        Arc::new(Dictation::new(
            &root,
            std::env::current_exe().unwrap_or_default(),
            crate::updater::native_pack_config(&speech_to_text::model::engine_directory(&root))
                .expect("the compiled native pack trust is valid"),
        ))
    }))
}

/// Normal launches reuse the shared model; explicit profiles stay isolated.
fn model_root(
    app_data: &std::path::Path,
    database: &std::path::Path,
    isolated: bool,
) -> std::path::PathBuf {
    if isolated {
        app_data.to_path_buf()
    } else {
        database.parent().unwrap_or(app_data).to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_placement_shares_normal_data_but_keeps_isolated_profiles_separate() {
        use std::path::Path;
        let app = Path::new("/profile");
        let db = Path::new("/shared/chro/db.sqlite");
        assert_eq!(model_root(app, db, false), Path::new("/shared/chro"));
        assert_eq!(model_root(app, db, true), app);
    }
}
