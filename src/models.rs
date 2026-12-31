use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use color_eyre::eyre::{Result, WrapErr, eyre};
use serde::{Deserialize, Serialize};

/// Persistent configuration loaded from `config.json`. Unknown fields are
/// ignored, so older configs (which carried `api_keys`/`pricing`) still load.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct AppConfig {
    #[serde(default)]
    pub(crate) theme: Theme,
    #[serde(default)]
    pub(crate) codex_import: CodexImportConfig,
    #[serde(default)]
    pub(crate) claude_import: ClaudeImportConfig,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) claude_oauth_token: Option<String>,
}

/// Color palette selected for the terminal dashboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Theme {
    #[default]
    Carbon,
    Murphy,
    Dracula,
    Nord,
    Gruvbox,
    TokyoNight,
    Paper,
    Arctic,
    #[serde(alias = "solarized")]
    SolarizedLight,
    Transparent,
}

impl Theme {
    pub(crate) const fn next(self) -> Self {
        match self {
            Self::Carbon => Self::Murphy,
            Self::Murphy => Self::Dracula,
            Self::Paper => Self::Arctic,
            Self::Dracula => Self::Nord,
            Self::Nord => Self::Gruvbox,
            Self::Gruvbox => Self::TokyoNight,
            Self::TokyoNight => Self::Paper,
            Self::Arctic => Self::SolarizedLight,
            Self::SolarizedLight => Self::Transparent,
            Self::Transparent => Self::Carbon,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Carbon => "CARBON",
            Self::Murphy => "MURPHY",
            Self::Dracula => "DRACULA",
            Self::Nord => "NORD",
            Self::Gruvbox => "GRUVBOX",
            Self::TokyoNight => "TOKYO NIGHT",
            Self::Paper => "PAPER",
            Self::Arctic => "ARCTIC",
            Self::SolarizedLight => "SOLARIZED LIGHT",
            Self::Transparent => "TRANSPARENT",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CodexImportConfig {
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) sessions_dir: Option<String>,
    /// Ask the installed Codex CLI for current limits instead of relying on logs.
    #[serde(default = "default_true")]
    pub(crate) live_limits: bool,
}

impl Default for CodexImportConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sessions_dir: None,
            live_limits: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ClaudeImportConfig {
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,
}

impl Default for ClaudeImportConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

fn default_true() -> bool {
    true
}

pub(crate) fn default_config_file() -> Result<PathBuf> {
    let base_dir = default_config_base_dir()?;
    fs::create_dir_all(&base_dir)?;
    set_private_directory_permissions(&base_dir)?;
    Ok(base_dir.join("config.json"))
}

fn default_config_base_dir() -> Result<PathBuf> {
    let home = dirs::home_dir()
        .ok_or_else(|| eyre!("cannot determine config directory; use --config-file"))?;
    let preferred = home.join(".config").join("promptpetrol");
    let legacy = dirs::config_dir().map(|dir| dir.join("promptpetrol"));
    Ok(select_config_base_dir(preferred, legacy))
}

fn select_config_base_dir(preferred: PathBuf, legacy: Option<PathBuf>) -> PathBuf {
    if !preferred.join("config.json").exists()
        && let Some(legacy) = legacy
        && legacy.join("config.json").exists()
    {
        return legacy;
    }
    preferred
}

pub(crate) fn load_or_bootstrap_config(path: &Path) -> Result<AppConfig> {
    load_config(path).wrap_err_with(|| format!("failed to load config {}", path.display()))
}

fn load_config(path: &Path) -> Result<AppConfig> {
    match open_regular_file(path) {
        Ok(file) => return read_private_config(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        && !parent.exists()
    {
        fs::create_dir_all(parent)?;
        set_private_directory_permissions(parent)?;
    }
    let seeded = AppConfig::default();
    match write_private_config(path, &serde_json::to_string_pretty(&seeded)?) {
        Ok(()) => Ok(seeded),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            read_private_config(open_regular_file(path)?)
        }
        Err(error) => Err(error.into()),
    }
}

fn write_private_config(path: &Path, contents: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut file = options.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn set_private_directory_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_directory_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

// Reject symlink and FIFO substitutions at the final path component on Unix.
pub(crate) fn open_regular_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    Ok(file)
}

fn read_private_config(file: File) -> Result<AppConfig> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.metadata()?.permissions().mode() & 0o777;
        if mode != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(serde_json::from_reader(file)?)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn default_path_preserves_existing_platform_config() {
        let root = temp_path("config-path");
        let preferred = root.join("preferred");
        let legacy = root.join("legacy");
        assert_eq!(
            select_config_base_dir(preferred.clone(), Some(legacy.clone())),
            preferred
        );
        fs::create_dir_all(&legacy).expect("legacy directory");
        fs::write(legacy.join("config.json"), "{}").expect("legacy config");
        assert_eq!(
            select_config_base_dir(preferred.clone(), Some(legacy.clone())),
            legacy
        );
        fs::create_dir_all(&preferred).expect("preferred directory");
        fs::write(preferred.join("config.json"), "{}").expect("preferred config");
        assert_eq!(
            select_config_base_dir(preferred.clone(), Some(legacy)),
            preferred
        );
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn bootstrap_creates_missing_parent_directories() {
        let root = temp_path("nested-config");
        let path = root.join("nested").join("config.json");

        let config = load_or_bootstrap_config(&path).expect("bootstrap config");

        assert_eq!(config.theme, Theme::Carbon);
        assert!(config.codex_import.enabled);
        assert!(path.is_file());
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn themes_deserialize_by_config_name_and_default_to_carbon() {
        let default: AppConfig = serde_json::from_str("{}").expect("default config");
        assert_eq!(default.theme, Theme::Carbon);

        for (name, expected) in [
            ("carbon", Theme::Carbon),
            ("murphy", Theme::Murphy),
            ("dracula", Theme::Dracula),
            ("nord", Theme::Nord),
            ("gruvbox", Theme::Gruvbox),
            ("tokyo-night", Theme::TokyoNight),
            ("paper", Theme::Paper),
            ("arctic", Theme::Arctic),
            ("solarized-light", Theme::SolarizedLight),
            ("solarized", Theme::SolarizedLight),
            ("transparent", Theme::Transparent),
        ] {
            let config: AppConfig =
                serde_json::from_str(&format!(r#"{{"theme":"{name}"}}"#)).expect("named theme");
            assert_eq!(config.theme, expected);
        }
    }

    #[test]
    fn default_config_serializes_without_unset_optional_fields() {
        let value = serde_json::to_value(AppConfig::default()).expect("serialize default config");

        assert!(value.get("claude_oauth_token").is_none());
        assert!(value["codex_import"].get("sessions_dir").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn config_permissions_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_path("private-config");
        let path = root.join("config.json");
        fs::create_dir_all(&root).expect("create test directory");
        fs::write(&path, "{}").expect("seed config");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("set permissions");

        load_or_bootstrap_config(&path).expect("load config");

        let mode = fs::metadata(&path)
            .expect("config metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[cfg(unix)]
    #[test]
    fn config_symlink_does_not_change_target_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = temp_path("config-symlink");
        let target = root.join("target.json");
        let path = root.join("config.json");
        fs::create_dir_all(&root).expect("create test directory");
        fs::write(&target, "{}").expect("seed target");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).expect("set permissions");
        symlink(&target, &path).expect("create symlink");

        assert!(load_or_bootstrap_config(&path).is_err());
        let mode = fs::metadata(target)
            .expect("target metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
        fs::remove_dir_all(root).expect("remove test directory");
    }

    fn temp_path(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        std::env::temp_dir().join(format!("promptpetrol-{label}-{nonce}"))
    }
}
