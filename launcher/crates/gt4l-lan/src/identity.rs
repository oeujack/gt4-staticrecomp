//! What must be identical between LAN players, and the reasons a join is refused.
//!
//! GT4's LAN battle exchanges controller input records and every console simulates the whole race (input lockstep,
//! TASK-174, High confidence). Any difference in code, data or simulation-affecting settings makes the race desync, so
//! the host compares the full [`BuildIdentity`] of every joining player with its own and refuses on the first difference.
//! Renderer choices (GSdx or CoreGS, resolution, upscaling, aspect ratio, FoV) do not enter the simulation and are not
//! part of the identity.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// The game executable target. v2.00 and Spec II are separate targets (decision 0072) and never play together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GameTarget {
    /// Gran Turismo 4 NTSC-U v2.00 (SCUS-97328).
    #[serde(rename = "gt4-v2.00")]
    Gt4V200,
    /// Gran Turismo 4 Spec II (SCUS-97436 lineage).
    #[serde(rename = "spec2")]
    Spec2,
}

impl GameTarget {
    pub fn label(self) -> &'static str {
        match self {
            GameTarget::Gt4V200 => "Gran Turismo 4 v2.00",
            GameTarget::Spec2 => "Gran Turismo 4 Spec II",
        }
    }
}

/// Everything two players must share before they race together.
///
/// The launcher fills it from what it already knows: the game target, the SHA-256 of the game executable it will start,
/// a SHA-256 that identifies the game data (for example the extracted `CORE.GT4`, or the disc pin the launcher verified),
/// its own version, and every game patch or mod that can change the simulation with its value (`"off"` when off). Keys
/// are the launcher's setting ids (for example `trigger_full_range`); both sides must list the same keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildIdentity {
    pub target: GameTarget,
    /// Lowercase hex SHA-256 of the game executable.
    pub executable_sha256: String,
    /// Lowercase hex SHA-256 that identifies the game data.
    pub game_data_sha256: String,
    /// The launcher version string (`1.3.0`, `1.3.0-rc5`). Must match exactly: the lobby protocol and the start plan
    /// are only tested between identical launchers.
    pub launcher_version: String,
    /// Simulation-affecting settings (game patches and mods) and their values.
    pub simulation: BTreeMap<String, String>,
}

/// The first difference found between the host's identity and a joining player's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Incompatibility {
    GameTarget { host: GameTarget, guest: GameTarget },
    Executable { host: String, guest: String },
    GameData { host: String, guest: String },
    LauncherVersion { host: String, guest: String },
    /// A simulation setting differs, or is present on only one side (`None`).
    SimulationSetting { key: String, host: Option<String>, guest: Option<String> },
}

impl fmt::Display for Incompatibility {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Incompatibility::GameTarget { host, guest } => {
                write!(f, "different game: the host plays {}, you have {}", host.label(), guest.label())
            }
            Incompatibility::Executable { host, guest } => write!(
                f,
                "different game executable (host {}, yours {}); install the same GT4Recomp version",
                short_hash(host),
                short_hash(guest)
            ),
            Incompatibility::GameData { host, guest } => write!(
                f,
                "different game data (host {}, yours {}); use the same disc image",
                short_hash(host),
                short_hash(guest)
            ),
            Incompatibility::LauncherVersion { host, guest } => {
                write!(f, "different launcher version (host {host}, yours {guest})")
            }
            Incompatibility::SimulationSetting { key, host, guest } => write!(
                f,
                "setting \"{key}\" differs (host {}, yours {}); game patches and mods must match",
                host.as_deref().unwrap_or("missing"),
                guest.as_deref().unwrap_or("missing")
            ),
        }
    }
}

fn short_hash(hash: &str) -> &str {
    hash.get(..12).unwrap_or(hash)
}

impl BuildIdentity {
    /// Checks a joining player's identity against this (the host's) identity. Order: target, executable, data, launcher
    /// version, then simulation settings in key order.
    pub fn check_guest(&self, guest: &BuildIdentity) -> Result<(), Incompatibility> {
        if self.target != guest.target {
            return Err(Incompatibility::GameTarget { host: self.target, guest: guest.target });
        }
        if self.executable_sha256 != guest.executable_sha256 {
            return Err(Incompatibility::Executable {
                host: self.executable_sha256.clone(),
                guest: guest.executable_sha256.clone(),
            });
        }
        if self.game_data_sha256 != guest.game_data_sha256 {
            return Err(Incompatibility::GameData {
                host: self.game_data_sha256.clone(),
                guest: guest.game_data_sha256.clone(),
            });
        }
        if self.launcher_version != guest.launcher_version {
            return Err(Incompatibility::LauncherVersion {
                host: self.launcher_version.clone(),
                guest: guest.launcher_version.clone(),
            });
        }
        let keys: std::collections::BTreeSet<&String> = self.simulation.keys().chain(guest.simulation.keys()).collect();
        for key in keys {
            let host = self.simulation.get(key);
            let theirs = guest.simulation.get(key);
            if host != theirs {
                return Err(Incompatibility::SimulationSetting {
                    key: key.clone(),
                    host: host.cloned(),
                    guest: theirs.cloned(),
                });
            }
        }
        Ok(())
    }
}

/// `true` for 64 lowercase hex digits.
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn sample() -> BuildIdentity {
        BuildIdentity {
            target: GameTarget::Gt4V200,
            executable_sha256: "a".repeat(64),
            game_data_sha256: "b".repeat(64),
            launcher_version: "1.3.0".into(),
            simulation: BTreeMap::from([("trigger_full_range".to_string(), "on".to_string())]),
        }
    }

    #[test]
    fn identical_identities_are_compatible() {
        assert_eq!(sample().check_guest(&sample()), Ok(()));
    }

    #[test]
    fn each_field_is_checked_in_order() {
        let host = sample();
        let mut guest = sample();
        guest.target = GameTarget::Spec2;
        guest.executable_sha256 = "c".repeat(64);
        assert!(matches!(host.check_guest(&guest), Err(Incompatibility::GameTarget { .. })));
        guest.target = GameTarget::Gt4V200;
        assert!(matches!(host.check_guest(&guest), Err(Incompatibility::Executable { .. })));
        let mut guest = sample();
        guest.game_data_sha256 = "c".repeat(64);
        assert!(matches!(host.check_guest(&guest), Err(Incompatibility::GameData { .. })));
        let mut guest = sample();
        guest.launcher_version = "1.3.1".into();
        assert!(matches!(host.check_guest(&guest), Err(Incompatibility::LauncherVersion { .. })));
    }

    #[test]
    fn simulation_settings_must_match_both_ways() {
        let host = sample();
        let mut guest = sample();
        guest.simulation.insert("trigger_full_range".into(), "off".into());
        assert_eq!(
            host.check_guest(&guest),
            Err(Incompatibility::SimulationSetting {
                key: "trigger_full_range".into(),
                host: Some("on".into()),
                guest: Some("off".into())
            })
        );
        let mut guest = sample();
        guest.simulation.insert("mod_h_shifter".into(), "on".into());
        let error = host.check_guest(&guest).unwrap_err();
        assert_eq!(
            error,
            Incompatibility::SimulationSetting { key: "mod_h_shifter".into(), host: None, guest: Some("on".into()) }
        );
        assert!(error.to_string().contains("mod_h_shifter"));
        assert!(error.to_string().contains("missing"));
    }

    #[test]
    fn sha256_hex_check() {
        assert!(is_sha256_hex(&"0123456789abcdef".repeat(4)));
        assert!(!is_sha256_hex(&"0123456789ABCDEF".repeat(4)));
        assert!(!is_sha256_hex("abc"));
    }
}
