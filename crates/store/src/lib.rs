//! Persistencia local de Ferro.
//!
//! - `profiles.toml`: perfiles de conexión (nunca incluye la contraseña).
//! - `secrets.toml`: contraseñas ofuscadas en base64 + XOR, con permisos 0600.
//!   Es una medida básica anti-miradas indiscretas, NO cifrado real; el
//!   keyring del sistema queda como mejora posterior.
//! - `history.jsonl`: historial de consultas.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use directories::ProjectDirs;
use ferro_core::{ConnectionConfig, HistoryEntry};
use serde::{Deserialize, Serialize};

const HISTORY_MEMORY: usize = 500;
const HISTORY_COMPACT_AT: usize = 1500;
const OBFUSCATION_KEY: &[u8] = b"dbruster-local-v1";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("error de archivo: {0}")]
    Io(#[from] std::io::Error),
    #[error("error de formato: {0}")]
    Format(#[from] toml::de::Error),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfilesFile {
    #[serde(default)]
    profiles: Vec<ConnectionConfig>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SecretsFile {
    #[serde(default)]
    secrets: HashMap<String, String>,
}

pub struct Store {
    config_dir: PathBuf,
    data_dir: PathBuf,
    profiles: Vec<ConnectionConfig>,
    secrets: HashMap<String, String>,
    history: Vec<HistoryEntry>,
}

impl Store {
    /// Carga la configuración del usuario (directorios estándar del sistema).
    pub fn load() -> Self {
        let dirs = ProjectDirs::from("dev", "dbruster", "dbruster");
        let (config_dir, data_dir) = match dirs {
            Some(d) => (d.config_dir().to_path_buf(), d.data_dir().to_path_buf()),
            None => (
                PathBuf::from(".dbruster/config"),
                PathBuf::from(".dbruster/data"),
            ),
        };
        Self::open(config_dir, data_dir)
    }

    pub fn open(config_dir: impl Into<PathBuf>, data_dir: impl Into<PathBuf>) -> Self {
        let config_dir = config_dir.into();
        let data_dir = data_dir.into();
        let mut store = Self {
            config_dir,
            data_dir,
            profiles: Vec::new(),
            secrets: HashMap::new(),
            history: Vec::new(),
        };
        store.load_profiles();
        store.load_history();
        store
    }

    fn profiles_path(&self) -> PathBuf {
        self.config_dir.join("profiles.toml")
    }

    fn secrets_path(&self) -> PathBuf {
        self.config_dir.join("secrets.toml")
    }

    fn history_path(&self) -> PathBuf {
        self.data_dir.join("history.jsonl")
    }

    fn load_profiles(&mut self) {
        if let Ok(text) = fs::read_to_string(self.profiles_path())
            && let Ok(parsed) = toml::from_str::<ProfilesFile>(&text)
        {
            self.profiles = parsed.profiles;
        }
        if let Ok(text) = fs::read_to_string(self.secrets_path())
            && let Ok(parsed) = toml::from_str::<SecretsFile>(&text)
        {
            self.secrets = parsed.secrets;
        }
        for profile in &mut self.profiles {
            if let Some(stored) = self.secrets.get(&profile.id) {
                profile.password = deobfuscate(stored);
            }
        }
    }

    fn load_history(&mut self) {
        let Ok(text) = fs::read_to_string(self.history_path()) else {
            return;
        };
        let mut entries: Vec<HistoryEntry> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        if entries.len() > HISTORY_MEMORY {
            let start = entries.len() - HISTORY_MEMORY;
            entries.drain(..start);
        }
        self.history = entries;
    }

    pub fn profiles(&self) -> &[ConnectionConfig] {
        &self.profiles
    }

    pub fn profile(&self, id: &str) -> Option<&ConnectionConfig> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Historial de más reciente a más antiguo.
    pub fn history(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.history.iter().rev()
    }

    /// Crea o actualiza un perfil. Si `save_password`, guarda (ofuscada) la
    /// contraseña en `secrets.toml`; si no, la elimina del almacén.
    pub fn upsert_profile(
        &mut self,
        profile: ConnectionConfig,
        save_password: bool,
    ) -> Result<(), StoreError> {
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
            *existing = profile.clone();
        } else {
            self.profiles.push(profile.clone());
        }
        if save_password && !profile.password.is_empty() {
            self.secrets
                .insert(profile.id.clone(), obfuscate(&profile.password));
        } else {
            self.secrets.remove(&profile.id);
        }
        self.persist_profiles()?;
        self.persist_secrets()?;
        Ok(())
    }

    pub fn remove_profile(&mut self, id: &str) -> Result<(), StoreError> {
        self.profiles.retain(|p| p.id != id);
        self.secrets.remove(id);
        self.persist_profiles()?;
        self.persist_secrets()?;
        Ok(())
    }

    fn persist_profiles(&self) -> Result<(), StoreError> {
        fs::create_dir_all(&self.config_dir)?;
        let file = ProfilesFile {
            profiles: self.profiles.clone(),
        };
        let text = toml::to_string_pretty(&file).map_err(|e| {
            StoreError::Io(std::io::Error::other(format!("no se pudo serializar: {e}")))
        })?;
        fs::write(self.profiles_path(), text)?;
        Ok(())
    }

    fn persist_secrets(&self) -> Result<(), StoreError> {
        fs::create_dir_all(&self.config_dir)?;
        let file = SecretsFile {
            secrets: self.secrets.clone(),
        };
        let text = toml::to_string_pretty(&file).map_err(|e| {
            StoreError::Io(std::io::Error::other(format!("no se pudo serializar: {e}")))
        })?;
        let path = self.secrets_path();
        let mut handle = fs::File::create(&path)?;
        handle.write_all(text.as_bytes())?;
        restrict_permissions(&path);
        Ok(())
    }

    pub fn add_history(&mut self, entry: HistoryEntry) {
        self.history.push(entry.clone());
        if let Err(err) = self.append_history(&entry) {
            eprintln!("dbruster: no se pudo guardar el historial: {err}");
        }
        if self.history.len() > HISTORY_COMPACT_AT {
            let keep_from = self.history.len().saturating_sub(HISTORY_MEMORY);
            self.history.drain(..keep_from);
            let _ = self.rewrite_history();
        }
    }

    fn append_history(&self, entry: &HistoryEntry) -> std::io::Result<()> {
        fs::create_dir_all(&self.data_dir)?;
        let Ok(line) = serde_json::to_string(entry) else {
            return Ok(());
        };
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.history_path())?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    fn rewrite_history(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.data_dir)?;
        let mut out = String::new();
        for entry in &self.history {
            if let Ok(line) = serde_json::to_string(entry) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        fs::write(self.history_path(), out)
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        let _ = fs::write(self.history_path(), "");
    }
}

fn obfuscate(password: &str) -> String {
    let bytes: Vec<u8> = password
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ OBFUSCATION_KEY[i % OBFUSCATION_KEY.len()])
        .collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn deobfuscate(stored: &str) -> String {
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(stored) else {
        return String::new();
    };
    let decoded: Vec<u8> = bytes
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ OBFUSCATION_KEY[i % OBFUSCATION_KEY.len()])
        .collect();
    String::from_utf8(decoded).unwrap_or_default()
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use ferro_core::DriverKind;

    #[test]
    fn obfuscation_roundtrip() {
        let secret = "s3cr3t-áé";
        let encoded = obfuscate(secret);
        assert_ne!(encoded, secret);
        assert!(!encoded.contains("s3cr3t"));
        assert_eq!(deobfuscate(&encoded), secret);
    }

    #[test]
    fn profiles_roundtrip_without_plain_password() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let data = dir.path().join("data");
        let mut store = Store::open(&config, &data);
        let mut profile = ConnectionConfig::new("Local PG", DriverKind::Postgres);
        profile.password = "secreta".into();
        store.upsert_profile(profile.clone(), true).unwrap();

        let profiles_text = fs::read_to_string(config.join("profiles.toml")).unwrap();
        assert!(!profiles_text.contains("secreta"));
        assert!(profiles_text.contains("Local PG"));

        let reloaded = Store::open(&config, &data);
        assert_eq!(reloaded.profiles().len(), 1);
        assert_eq!(reloaded.profile(&profile.id).unwrap().password, "secreta");

        let mut reloaded = reloaded;
        reloaded.upsert_profile(profile.clone(), false).unwrap();
        let reloaded = Store::open(&config, &data);
        assert_eq!(reloaded.profile(&profile.id).unwrap().password, "");
    }

    #[test]
    fn history_is_appended_and_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let data = dir.path().join("data");
        let mut store = Store::open(&config, &data);
        for i in 0..3 {
            store.add_history(HistoryEntry {
                ts: i,
                connection: "Local".into(),
                sql: format!("SELECT {i}"),
                ok: true,
                rows: 1,
                elapsed_ms: 5,
            });
        }
        let reloaded = Store::open(&config, &data);
        let entries: Vec<&HistoryEntry> = reloaded.history().collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].sql, "SELECT 2");
    }
}
