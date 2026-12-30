//! Persisted UI state (section collapse flags, theme, gauge block style, and
//! process-table sort). Stored as JSON under
//! `$XDG_CONFIG_HOME/amdtop/state.json`, or `~/.config/amdtop/state.json` when
//! `XDG_CONFIG_HOME` is unset or invalid.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::PathBuf;

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct CollapseState {
    pub cpu: bool,
    pub gpu: bool,
    pub npu: bool,
    pub processes: bool,
    /// Persisted theme name (empty => use default). #[serde(default)] keeps old
    /// state files loadable.
    #[serde(default)]
    pub theme: String,
    /// Persisted gauge block-style index.
    #[serde(default)]
    pub block_style: usize,
    /// Persisted process-table sort column index (0 = native GPU order).
    #[serde(default)]
    pub process_sort_key: usize,
    /// Persisted process-table sort direction (true = descending).
    #[serde(default)]
    pub process_sort_desc: bool,
    /// List every user-space process, not just GPU clients.
    #[serde(default)]
    pub all_processes: bool,
    /// Show memory columns instead of engine columns, with their own sort.
    #[serde(default)]
    pub memory_columns: bool,
    #[serde(default)]
    pub memory_sort_key: usize,
    #[serde(default)]
    pub memory_sort_desc: bool,
    /// Use the terminal background instead of the theme's.
    #[serde(default)]
    pub transparent: bool,
}

pub fn state_path() -> Option<PathBuf> {
    let xdg_config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    state_path_from(xdg_config.as_deref(), home.as_deref())
}

fn state_path_from(
    xdg_config: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
) -> Option<PathBuf> {
    if let Some(xdg_config) = xdg_config.filter(|path| path.is_absolute()) {
        return Some(xdg_config.join("amdtop/state.json"));
    }

    home.map(|home| home.join(".config/amdtop/state.json"))
}

impl CollapseState {
    pub fn load_from(path: &std::path::Path) -> io::Result<Self> {
        let json = fs::read(path)?;
        serde_json::from_slice(&json).map_err(io::Error::other)
    }

    pub fn save_to(&self, path: &std::path::Path) -> io::Result<()> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }

        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        // Unique per process so concurrent instances cannot clobber each other.
        let temporary_path = path.with_extension(format!("json.{}.tmp", std::process::id()));
        if let Err(error) =
            fs::write(&temporary_path, json).and_then(|()| fs::rename(&temporary_path, path))
        {
            let _ = fs::remove_file(temporary_path);
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::state_path_from;

    #[test]
    fn state_path_prefers_absolute_xdg_config_home() {
        let path = state_path_from(Some(Path::new("/tmp/xdg")), Some(Path::new("/home/test")));
        assert_eq!(path, Some("/tmp/xdg/amdtop/state.json".into()));
    }

    #[test]
    fn state_path_falls_back_to_home_for_relative_xdg_path() {
        let path = state_path_from(Some(Path::new("relative")), Some(Path::new("/home/test")));
        assert_eq!(path, Some("/home/test/.config/amdtop/state.json".into()));
    }

    #[test]
    fn state_path_requires_xdg_or_home() {
        assert_eq!(state_path_from(None, None), None);
    }

    #[test]
    fn missing_newer_fields_use_defaults() {
        let state: super::CollapseState =
            serde_json::from_str(r#"{"cpu":true,"gpu":false,"npu":true,"processes":false}"#)
                .expect("valid legacy state JSON");

        assert!(state.cpu);
        assert_eq!(state.theme, "");
        assert_eq!(state.block_style, 0);
        assert_eq!(state.process_sort_key, 0);
        assert!(!state.process_sort_desc);
        assert!(!state.transparent);
        assert!(!state.all_processes);
        assert!(!state.memory_columns);
    }

    #[test]
    fn state_json_round_trips() {
        let state = super::CollapseState {
            cpu: true,
            gpu: false,
            npu: true,
            processes: false,
            theme: "onedark".into(),
            block_style: 2,
            process_sort_key: 4,
            process_sort_desc: true,
            all_processes: true,
            memory_columns: true,
            memory_sort_key: 11,
            memory_sort_desc: true,
            transparent: true,
        };

        let json = serde_json::to_string(&state).expect("serialize state");
        let restored = serde_json::from_str(&json).expect("deserialize state");
        assert_eq!(state, restored);
    }

    #[test]
    fn state_file_is_saved_and_loaded_without_a_leftover_temporary_file() {
        let directory =
            std::env::temp_dir().join(format!("amdtop-config-test-{}", std::process::id()));
        let path = directory.join("state.json");
        let state = super::CollapseState {
            cpu: true,
            theme: "onedark".into(),
            ..super::CollapseState::default()
        };

        state.save_to(&path).expect("save state file");
        assert_eq!(
            super::CollapseState::load_from(&path).expect("load state file"),
            state
        );
        let files = std::fs::read_dir(&directory)
            .expect("list test directory")
            .count();
        assert_eq!(files, 1);

        std::fs::remove_dir_all(directory).expect("remove test directory");
    }
}
