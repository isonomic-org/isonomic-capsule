// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! This engine's device network settings, and when its network socket may
//! be open.

use registry::Store;
use rusqlite::params;
use tokio::sync::{broadcast, Mutex};

/// The most rendezvous servers kept.
pub const MAX_RENDEZVOUS: usize = 4;
/// The longest server address kept, in bytes.
const MAX_ADDRESS: usize = 260;

/// The settings, as the person set them at this engine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// "Allow connections": whether other devices may connect here. Off
    /// by default; while off this engine accepts no connection.
    pub connections: bool,
    /// The rendezvous servers this engine listens through, in order, as
    /// `https://` addresses the person named. None: the local network
    /// only. Nothing else is ever contacted.
    pub rendezvous: Vec<String>,
    /// Stay awake while on power and connections are on. Never on battery.
    pub stay_awake: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("at most {MAX_RENDEZVOUS} rendezvous servers")]
    TooMany,
    #[error(
        "a rendezvous server is an https:// address with a host name and an optional port, \
         and no path, user or query: {0:?}"
    )]
    Address(String),
    #[error("the rendezvous server {0:?} is listed twice")]
    Twice(String),
    #[error("the registry: {0}")]
    Registry(#[from] rusqlite::Error),
}

/// Whether `label.label...` is a lowercase host name.
fn host_name(host: &str) -> bool {
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// Whether `address` is a server address this engine may be told to use:
/// `https://`, a lowercase host name or a bracketed address, an optional
/// port, an optional trailing `/`, nothing else.
fn check_address(address: &str) -> bool {
    if address.len() > MAX_ADDRESS {
        return false;
    }
    let Some(rest) = address.strip_prefix("https://") else {
        return false;
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let port = if let Some(inner) = rest.strip_prefix('[') {
        let Some((inside, after)) = inner.split_once(']') else {
            return false;
        };
        if inside.is_empty() || !inside.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
            return false;
        }
        match after {
            "" => None,
            _ => match after.strip_prefix(':') {
                Some(port) => Some(port),
                None => return false,
            },
        }
    } else {
        let (host, port) = match rest.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        };
        if !host_name(host) {
            return false;
        }
        port
    };
    port.is_none_or(|p| {
        !p.is_empty()
            && p.bytes().all(|b| b.is_ascii_digit())
            && p.parse::<u16>().is_ok_and(|n| n > 0)
    })
}

impl Settings {
    /// Refuse what this engine would not act on.
    pub fn check(&self) -> Result<(), SettingsError> {
        if self.rendezvous.len() > MAX_RENDEZVOUS {
            return Err(SettingsError::TooMany);
        }
        for (i, address) in self.rendezvous.iter().enumerate() {
            if !check_address(address) {
                return Err(SettingsError::Address(address.clone()));
            }
            if self.rendezvous[..i].contains(address) {
                return Err(SettingsError::Twice(address.clone()));
            }
        }
        Ok(())
    }
}

/// The settings, over the registry.
pub struct SettingsStore {
    store: Store,
    changes: broadcast::Sender<Settings>,
    order: Mutex<()>,
}

impl SettingsStore {
    pub fn new(store: Store) -> Self {
        let (changes, _) = broadcast::channel(16);
        Self {
            store,
            changes,
            order: Mutex::new(()),
        }
    }

    /// Every change from now on, each after it is in the registry.
    pub fn changes(&self) -> broadcast::Receiver<Settings> {
        self.changes.subscribe()
    }

    /// The settings; the defaults where none were saved.
    pub async fn get(&self) -> Result<Settings, SettingsError> {
        let rows: Vec<(String, String)> = self
            .store
            .read(|conn| {
                let mut rows = conn.prepare_cached("SELECT name, value FROM device_settings")?;
                let all = rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                all.collect()
            })
            .await?;
        let mut settings = Settings::default();
        for (name, value) in rows {
            match name.as_str() {
                "connections" => settings.connections = value == "on",
                "stay_awake" => settings.stay_awake = value == "on",
                "rendezvous" => {
                    settings.rendezvous = value
                        .split('\n')
                        .filter(|a| !a.is_empty())
                        .map(str::to_string)
                        .collect()
                }
                // A setting a later build wrote.
                _ => {}
            }
        }
        Ok(settings)
    }

    /// Replace the settings. A person's action at this engine.
    pub async fn set(&self, settings: &Settings) -> Result<(), SettingsError> {
        settings.check()?;
        let _order = self.order.lock().await;
        let flag = |on: bool| if on { "on" } else { "off" };
        let rows = [
            ("connections", flag(settings.connections).to_string()),
            ("stay_awake", flag(settings.stay_awake).to_string()),
            ("rendezvous", settings.rendezvous.join("\n")),
        ];
        self.store
            .write(move |conn| {
                let tx = conn.transaction()?;
                for (name, value) in &rows {
                    tx.prepare_cached(
                        "INSERT INTO device_settings (name, value) VALUES (?1, ?2)
                         ON CONFLICT(name) DO UPDATE SET value = excluded.value",
                    )?
                    .execute(params![name, value])?;
                }
                tx.commit()
            })
            .await?;
        let _ = self.changes.send(settings.clone());
        Ok(())
    }
}

/// What may hold the network socket open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SocketNeed {
    /// "Allow connections" is on.
    pub accepts: bool,
    /// A pairing window is open at this engine.
    pub pairing: bool,
    /// This device drives another host that gave it a role.
    pub controlling: bool,
}

impl SocketNeed {
    /// The need given by `settings`, with nothing pairing or controlling.
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            accepts: settings.connections,
            ..Self::default()
        }
    }

    /// Whether the engine may have a network socket open. With none of the
    /// three, it opens none.
    pub fn open(self) -> bool {
        self.accepts || self.pairing || self.controlling
    }
}
