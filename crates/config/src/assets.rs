//! Asset directory utilities for profile and config storage.

use std::path::PathBuf;

use directories::ProjectDirs;

/// A debug build's directory follows `CHRO_ASSET_DIR` (see
/// [`executors::profile::debug_asset_dir`], where that rule lives so the
/// executor profiles resolve the same way); a release build always uses the
/// per-user data directory.
pub fn asset_dir() -> PathBuf {
    let path = if cfg!(debug_assertions) {
        executors::profile::debug_asset_dir()
    } else {
        release_asset_dir()
    };

    if !path.exists() {
        std::fs::create_dir_all(&path).expect("Failed to create asset directory");
    }

    path
}

fn release_asset_dir() -> PathBuf {
    ProjectDirs::from("com", "chro-ai", "chro")
        .expect("OS didn't give us a home directory")
        .data_dir()
        .to_path_buf()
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

    #[test]
    fn the_release_directory_is_the_per_user_data_directory() {
        let data = ProjectDirs::from("com", "chro-ai", "chro")
            .unwrap()
            .data_dir()
            .to_path_buf();
        assert_eq!(release_asset_dir(), data);
    }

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
