//! Configuration: `config.toml` plus `SCRIPTORIUM__<SECTION>__<KEY>` environment overrides.
//!
//! The file is read with the `config` crate (TOML source, then the environment), deserialized
//! into [`Config`] and validated through `aster_forge_config::load_config`: every section checks
//! its own rules, `[database]` with `aster_forge_db`'s and `[logging]` with
//! `aster_forge_logging`'s. When the file does not exist it is created from
//! `config.example.toml`, so a first start leaves an editable, commented file behind.

use std::path::{Path, PathBuf};
use std::time::Duration;

use aster_forge_config::{ConfigCoreError, ValidatableConfig};
use serde::{Deserialize, Serialize};

use crate::model::compiler::CompilerConfig;
use crate::model::toolchain::latex::TECTONIC;

/// Default location of the configuration file, relative to the working directory.
pub const DEFAULT_CONFIG_PATH: &str = "config.toml";
/// Environment variable that points at another configuration file.
pub const CONFIG_PATH_VAR: &str = "SCRIPTORIUM_CONFIG";
/// Prefix of override variables: `SCRIPTORIUM__SERVER__PORT=9000`.
pub const ENV_PREFIX: &str = "SCRIPTORIUM";
/// The commented template written on first start.
pub const EXAMPLE: &str = include_str!("../config.example.toml");

/// The whole configuration.
#[derive(Debug, Clone, Default, Deserialize, Serialize, aster_forge_config::ValidateConfig)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// `[server]`
    pub server: ServerConfig,
    /// `[storage]`
    pub storage: StorageConfig,
    /// `[database]`: URL (SQLite, PostgreSQL or MySQL), pool size, retries.
    pub database: aster_forge_db::DatabaseConfigInput,
    /// `[compiler]`
    pub compiler: CompilerSection,
    /// `[auth]`
    pub auth: AuthConfig,
    /// `[logging]`
    pub logging: aster_forge_logging::LoggingConfig,
}

/// `[server]`: where the HTTP server listens.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    /// Bind address.
    pub host: String,
    /// Bind port.
    pub port: u16,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 8080,
        }
    }
}

/// `[storage]`: the data directory.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    /// Holds build artifacts, and the SQLite file when no database URL is set.
    pub data_dir: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
        }
    }
}

/// `[compiler]`: the Tectonic child process.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompilerSection {
    /// Path to the `tectonic` binary; empty means a `PATH` lookup.
    pub tectonic: String,
    /// Time limit of one build in seconds.
    pub timeout_secs: u64,
    /// Never download TeX resources.
    pub only_cached: bool,
}

impl Default for CompilerSection {
    fn default() -> Self {
        Self {
            tectonic: String::new(),
            timeout_secs: 120,
            only_cached: false,
        }
    }
}

/// `[auth]`: password hashing.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthConfig {
    /// Argon2id jobs that may run at once.
    pub password_hash_max_concurrency: usize,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            password_hash_max_concurrency: aster_forge_auth::DEFAULT_PASSWORD_HASH_MAX_CONCURRENCY,
        }
    }
}

fn invalid(message: impl Into<String>) -> ConfigCoreError {
    ConfigCoreError::invalid_value(message)
}

impl ValidatableConfig for ServerConfig {
    fn validate(&self) -> aster_forge_config::Result<()> {
        if self.host.trim().is_empty() {
            return Err(invalid("server.host is empty"));
        }
        if self.port == 0 {
            return Err(invalid("server.port must be between 1 and 65535"));
        }
        Ok(())
    }
}

impl ValidatableConfig for StorageConfig {
    fn validate(&self) -> aster_forge_config::Result<()> {
        if self.data_dir.as_os_str().is_empty() {
            return Err(invalid("storage.data_dir is empty"));
        }
        Ok(())
    }
}

impl ValidatableConfig for CompilerSection {
    fn validate(&self) -> aster_forge_config::Result<()> {
        if !(1..=3600).contains(&self.timeout_secs) {
            return Err(invalid("compiler.timeout_secs must be between 1 and 3600"));
        }
        Ok(())
    }
}

impl ValidatableConfig for AuthConfig {
    fn validate(&self) -> aster_forge_config::Result<()> {
        if self.password_hash_max_concurrency == 0 {
            return Err(invalid(
                "auth.password_hash_max_concurrency must be at least 1",
            ));
        }
        Ok(())
    }
}

impl ValidatableConfig for Config {
    fn validate(&self) -> aster_forge_config::Result<()> {
        Ok(())
    }
}

impl Config {
    /// The database to connect to: `[database]`, or SQLite inside the data directory.
    ///
    /// # Errors
    ///
    /// Returns the database crate's message for an unusable URL.
    pub fn database(&self) -> Result<aster_forge_db::DatabaseConfig, String> {
        let default_url = format!(
            "sqlite://{}?mode=rwc",
            self.storage.data_dir.join("scriptorium.db").display()
        );
        self.database
            .clone()
            .resolve(default_url)
            .map_err(|e| format!("database: {e}"))
    }

    /// Root directory of the content-addressed store of file contents.
    #[must_use]
    pub fn objects_root(&self) -> PathBuf {
        self.storage.data_dir.join("objects")
    }

    /// Root directory of the live editing rooms' saved CRDT state.
    #[must_use]
    pub fn live_root(&self) -> PathBuf {
        self.storage.data_dir.join("live")
    }

    /// Root directory of stored build artifacts.
    #[must_use]
    pub fn artifact_root(&self) -> PathBuf {
        self.storage.data_dir.join("artifacts")
    }

    /// Settings of the build executor.
    #[must_use]
    pub fn compiler(&self) -> CompilerConfig {
        let tectonic = if self.compiler.tectonic.trim().is_empty() {
            find_in_path(TECTONIC)
        } else {
            PathBuf::from(&self.compiler.tectonic)
        };
        let mut config = CompilerConfig::new(Duration::from_secs(self.compiler.timeout_secs));
        config.programs.insert(TECTONIC.to_owned(), tectonic);
        config.offline = self.compiler.only_cached;
        config
    }

    /// Makes relative paths relative to the configuration file's directory.
    fn anchor_paths(&mut self, base: &Path) {
        if self.storage.data_dir.is_relative() {
            self.storage.data_dir = base.join(&self.storage.data_dir);
        }
        let tectonic = Path::new(&self.compiler.tectonic);
        if !self.compiler.tectonic.trim().is_empty()
            && tectonic.is_relative()
            && tectonic.components().count() > 1
        {
            self.compiler.tectonic = base.join(tectonic).display().to_string();
        }
    }
}

fn find_in_path(program: &str) -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(program))
                .find(|candidate| candidate.is_file())
        })
        .unwrap_or_else(|| PathBuf::from(program))
}

/// A loaded configuration and where it came from.
#[derive(Debug)]
pub struct Loaded {
    /// The validated configuration, with paths anchored.
    pub config: Config,
    /// The file that was read.
    pub path: PathBuf,
    /// Whether the file was created from the template during this load.
    pub created: bool,
}

/// The configuration file to use: `SCRIPTORIUM_CONFIG`, or `config.toml` in the working directory.
#[must_use]
pub fn default_path() -> PathBuf {
    std::env::var_os(CONFIG_PATH_VAR)
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH), PathBuf::from)
}

/// Reads `path` (creating it from the template when missing), applies environment overrides
/// and validates the result.
///
/// # Errors
///
/// Returns a readable message for an unreadable file, bad TOML, an unknown key or a value that
/// fails a section's rules.
pub fn load(path: &Path) -> Result<Loaded, String> {
    let created = if path.exists() {
        false
    } else {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        std::fs::write(path, EXAMPLE)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        true
    };
    let mut config = load_with(path, std::env::vars())?;
    let base = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    config.anchor_paths(&base);
    Ok(Loaded {
        config,
        path: path.to_path_buf(),
        created,
    })
}

/// [`load`] with an explicit environment, for tests.
fn load_with(
    path: &Path,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<Config, String> {
    let overrides: config::Map<String, String> = env
        .into_iter()
        .filter(|(k, _)| k.starts_with(&format!("{ENV_PREFIX}__")))
        .collect();
    aster_forge_config::load_config(|| {
        config::Config::builder()
            .add_source(config::File::from(path).format(config::FileFormat::Toml))
            .add_source(
                config::Environment::with_prefix(ENV_PREFIX)
                    .separator("__")
                    .try_parsing(true)
                    .source(Some(overrides)),
            )
            .build()?
            .try_deserialize::<Config>()
    })
    .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("config.toml");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn the_template_is_the_default_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let config = load_with(&write(dir.path(), EXAMPLE), []).unwrap();
        assert_eq!(config.server.port, 8080);
        assert_eq!(config.compiler.timeout_secs, 120);
        assert!(
            config.database.url.is_none(),
            "SQLite in the data directory by default"
        );
        assert_eq!(
            config.database().unwrap().url.as_url(),
            Some("sqlite://data/scriptorium.db?mode=rwc")
        );
    }

    #[test]
    fn environment_overrides_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), EXAMPLE);
        let config = load_with(
            &path,
            [
                ("SCRIPTORIUM__SERVER__PORT".to_owned(), "9000".to_owned()),
                (
                    "SCRIPTORIUM__DATABASE__URL".to_owned(),
                    "sqlite://elsewhere.db?mode=rwc".to_owned(),
                ),
                ("UNRELATED".to_owned(), "x".to_owned()),
            ],
        )
        .unwrap();
        assert_eq!(config.server.port, 9000);
        assert_eq!(
            config.database().unwrap().url.as_url(),
            Some("sqlite://elsewhere.db?mode=rwc")
        );
    }

    #[cfg(not(feature = "postgres"))]
    #[test]
    fn a_backend_that_is_not_compiled_in_is_named_at_load() {
        let dir = tempfile::tempdir().unwrap();
        let error = load_with(
            &write(
                dir.path(),
                "[database]\nurl = \"postgres://u:p@db/scriptorium\"\n",
            ),
            [],
        )
        .unwrap_err();
        assert!(error.contains("postgres"), "{error}");
    }

    #[test]
    fn bad_values_and_unknown_keys_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        for body in [
            "[compiler]\ntimeout_secs = 0\n",
            "[database]\npool_size = 0\n",
            "[server]\nprot = 1\n",
            "[logging]\nlevel = \"loud\"\n",
        ] {
            assert!(load_with(&write(dir.path(), body), []).is_err(), "{body}");
        }
    }

    #[test]
    fn first_load_writes_the_template_and_anchors_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conf").join("config.toml");
        let loaded = load(&path).unwrap();
        assert!(loaded.created);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), EXAMPLE);
        assert_eq!(
            loaded.config.storage.data_dir,
            dir.path().join("conf").join("data")
        );
        assert!(!load(&path).unwrap().created);
    }
}
