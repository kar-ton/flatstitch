//! `config.json` shared with v1.1.0 (TZ K-1, K-2): unknown keys survive a
//! save, a missing or broken file yields defaults.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// Linux: `$XDG_CONFIG_HOME/flatstitch/config.json` (default `~/.config`);
/// Windows: `%APPDATA%\flatstitch\config.json`.
pub fn config_path() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA")
            .map(|d| PathBuf::from(d).join("flatstitch").join("config.json"));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("flatstitch").join("config.json"))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub values: Map<String, Value>,
}

impl Config {
    /// Read `path`; anything unreadable or not a JSON object gives an
    /// empty config.
    pub fn load(path: &Path) -> Config {
        let values = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();
        Config { values }
    }

    /// Load from the default location.
    pub fn load_default() -> Config {
        config_path().map(|p| Config::load(&p)).unwrap_or_default()
    }

    /// Write to `path`, creating its folder; write errors are returned
    /// for the caller to ignore or report.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string(&Value::Object(self.values.clone()))
            .map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }

    pub fn save_default(&self) -> std::io::Result<()> {
        match config_path() {
            Some(p) => self.save(&p),
            None => Ok(()),
        }
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(Value::as_str)
    }

    pub fn lang(&self) -> Option<&str> {
        self.str("lang")
    }

    pub fn set(&mut self, key: &str, v: impl Into<Value>) {
        self.values.insert(key.to_string(), v.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_keys_survive_and_broken_file_is_empty() {
        let dir = std::env::temp_dir().join(format!("fs-cfg-{}", std::process::id()));
        let p = dir.join("sub").join("config.json");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, r#"{"lang":"uk","gui":"qt","future":{"x":1}}"#).unwrap();
        let mut c = Config::load(&p);
        assert_eq!(c.lang(), Some("uk"));
        c.set("lang", "de");
        c.save(&p).unwrap();
        let back = Config::load(&p);
        assert_eq!(back.lang(), Some("de"));
        assert_eq!(back.str("gui"), Some("qt"));
        assert!(back.values.contains_key("future"));
        std::fs::write(&p, "{not json").unwrap();
        assert_eq!(Config::load(&p), Config::default());
        std::fs::write(&p, "[1,2]").unwrap();
        assert_eq!(Config::load(&p), Config::default());
        std::fs::remove_dir_all(&dir).ok();
    }
}
