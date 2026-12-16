//! On-disk identity and paired-device list.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// This device's long-term Noise keypair and display name.
#[derive(Serialize, Deserialize, Clone)]
pub struct Identity {
    pub private_key: String,
    pub public_key: String,
    pub name: String,
}

impl Identity {
    pub fn private_bytes(&self) -> Vec<u8> {
        hex::decode(&self.private_key).expect("identity private key is valid hex")
    }
}

/// A device we paired with. `id` is its public key in hex.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Peer {
    pub id: String,
    pub name: String,
    /// Last addresses seen over mDNS ("ip:port"), used when discovery is slow.
    #[serde(default)]
    pub last_addrs: Vec<String>,
}

pub fn load_or_create_identity(dir: &Path) -> anyhow::Result<Identity> {
    let path = dir.join("identity.json");
    if let Ok(s) = std::fs::read_to_string(&path) {
        if let Ok(id) = serde_json::from_str::<Identity>(&s) {
            return Ok(id);
        }
    }
    let kp = snow::Builder::new(crate::net::PATTERN_XX.parse()?).generate_keypair()?;
    let name = std::env::var("CPY_NAME")
        .unwrap_or_else(|_| gethostname::gethostname().to_string_lossy().to_string());
    let id = Identity {
        private_key: hex::encode(kp.private),
        public_key: hex::encode(kp.public),
        name,
    };
    std::fs::create_dir_all(dir)?;
    std::fs::write(&path, serde_json::to_string_pretty(&id)?)?;
    Ok(id)
}

pub fn load_peers(dir: &Path) -> Vec<Peer> {
    std::fs::read_to_string(dir.join("peers.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_peers(dir: &Path, peers: &[Peer]) {
    if let Ok(s) = serde_json::to_string_pretty(peers) {
        if let Err(e) = std::fs::write(dir.join("peers.json"), s) {
            eprintln!("cpy: could not save peers: {e}");
        }
    }
}

/// User preferences, kept in settings.json.
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Settings {
    /// Folder where received images and files are saved. None = default (Downloads/cpy).
    #[serde(default)]
    pub received_dir: Option<PathBuf>,
    /// Relay server address, e.g. wss://relay.example.com. None = no relay.
    #[serde(default)]
    pub relay_url: Option<String>,
}

pub fn load_settings(dir: &Path) -> Settings {
    std::fs::read(dir.join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_settings(dir: &Path, s: &Settings) {
    if let Ok(b) = serde_json::to_vec_pretty(s) {
        let _ = std::fs::write(dir.join("settings.json"), b);
    }
}
