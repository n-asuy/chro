//! Asset directory utilities for profile and config storage.

use std::path::PathBuf;

/// Configuration and executor profiles use the same storage rule.
pub fn asset_dir() -> PathBuf {
    let path = settings::agent_config_dir();
    if !path.exists() {
        std::fs::create_dir_all(&path).expect("Failed to create asset directory");
    }
    path
}

pub fn config_path() -> PathBuf {
    asset_dir().join("config.json")
}

pub fn profiles_path() -> PathBuf {
    asset_dir().join("profiles.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The only test in this crate that touches the process environment.
    #[cfg(debug_assertions)]
    #[test]
    fn a_debug_build_takes_its_asset_directory_from_chro_asset_dir() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("profile");
        std::env::set_var("CHRO_ASSET_DIR", &directory);
        let resolved = asset_dir();
        std::env::remove_var("CHRO_ASSET_DIR");
        assert_eq!(resolved, directory);
        assert!(directory.is_dir(), "the directory is created on first use");
    }
}
