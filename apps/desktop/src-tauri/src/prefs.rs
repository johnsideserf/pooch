//! The app's own settings on this computer: theme, the name you go by in
//! each community, community colours, which channels you've read,
//! drafts, and whether hosting is switched on.
//!
//! These are app state, not protocol state: nothing here is ever sent to
//! anyone. The window owns the shape (a JSON object); this side only keeps
//! it safe: `desktop.json` in the data folder, written atomically and
//! owner-only (drafts are private text), capped at [`MAX_BYTES`].

use std::path::{Path, PathBuf};

use pooch_store::files::{Privacy, create_dir_private, read_optional, write_atomic};

use crate::error::UiError;

/// The settings file's name in the data folder.
pub const FILE: &str = "desktop.json";

/// The largest settings file accepted (drafts included).
pub const MAX_BYTES: usize = 1 << 20;

/// Where the settings live.
#[derive(Clone, Debug)]
pub struct Prefs {
    path: PathBuf,
}

impl Prefs {
    /// Settings in `data_dir`.
    pub fn new(data_dir: &Path) -> Prefs {
        Prefs {
            path: data_dir.join(FILE),
        }
    }

    /// The file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The saved settings, or an empty object if there are none (or the
    /// file is damaged: settings are never worth refusing to start over).
    pub fn load(&self) -> serde_json::Value {
        let empty = serde_json::Value::Object(serde_json::Map::new());
        match read_optional(&self.path) {
            Ok(Some(b)) => serde_json::from_slice::<serde_json::Value>(&b)
                .ok()
                .filter(serde_json::Value::is_object)
                .unwrap_or(empty),
            _ => empty,
        }
    }

    /// Saves `value` (an object) in place of what was there.
    pub fn save(&self, value: &serde_json::Value) -> Result<(), UiError> {
        if !value.is_object() {
            return Err(UiError::prefs("save"));
        }
        let bytes = serde_json::to_vec(value).map_err(|_| UiError::prefs("save"))?;
        if bytes.len() > MAX_BYTES {
            return Err(UiError::prefs_too_big());
        }
        if let Some(dir) = self.path.parent() {
            create_dir_private(dir).map_err(|_| UiError::prefs("save"))?;
        }
        write_atomic(&self.path, &bytes, Privacy::OwnerOnly).map_err(|_| UiError::prefs("save"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let p = Prefs::new(&dir.path().join("fresh"));
        assert_eq!(p.load(), serde_json::json!({}));
        let v = serde_json::json!({"theme": "light", "drafts": {"abc": "hi"}});
        assert!(p.save(&v).is_ok());
        assert_eq!(p.load(), v);
    }

    #[test]
    fn damaged_or_wrong_shape_starts_over_and_only_objects_are_saved() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let p = Prefs::new(dir.path());
        assert!(std::fs::write(p.path(), b"{not json").is_ok());
        assert_eq!(p.load(), serde_json::json!({}));
        assert!(std::fs::write(p.path(), b"[1,2]").is_ok());
        assert_eq!(p.load(), serde_json::json!({}));
        assert_eq!(
            p.save(&serde_json::json!([1])).map_err(|e| e.code),
            Err("app.settings".to_string())
        );
    }

    #[test]
    fn too_big_is_refused_in_plain_words() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let p = Prefs::new(dir.path());
        let big = serde_json::json!({ "draft": "x".repeat(MAX_BYTES) });
        let e = p.save(&big).err().map(|e| e.code);
        assert_eq!(e.as_deref(), Some("app.settings_too_big"));
    }

    #[cfg(unix)]
    #[test]
    fn owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let p = Prefs::new(dir.path());
        assert!(
            p.save(&serde_json::json!({"drafts": {"x": "secret"}}))
                .is_ok()
        );
        let mode = std::fs::metadata(p.path())
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0);
        assert_eq!(mode, 0o600);
    }
}
