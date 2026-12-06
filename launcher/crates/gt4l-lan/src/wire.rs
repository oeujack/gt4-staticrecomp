//! The lobby's datagram format, version 1.
//!
//! Every datagram is one UTF-8 JSON object of at most [`MAX_DATAGRAM`] bytes:
//!
//! ```json
//! {"magic":"GT4LAN","version":1,"body":{"type":"discover","nonce":123}}
//! ```
//!
//! `magic` and `version` are frozen for every future version, so a launcher can always tell "not ours" from "ours but
//! another protocol version". Bodies are internally tagged by `type`, unknown fields are refused, and every decoded
//! message passes [`Message::validate`] (lengths, character sets, counts, slots, addresses) before the lobby looks at
//! it. Every packet is untrusted: a malformed one is dropped and never answered.

use crate::identity::{is_sha256_hex, BuildIdentity, Incompatibility};
use crate::MAX_PLAYERS;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::net::Ipv4Addr;

pub const MAGIC: &str = "GT4LAN";
/// Bumped on any incompatible change of a body. Launchers only talk to the same version.
pub const PROTOCOL_VERSION: u16 = 1;
/// Largest datagram sent or accepted, in bytes. The field limits below keep the largest legal message under it (checked
/// by `largest_messages_fit`).
pub const MAX_DATAGRAM: usize = 4096;

pub const MAX_PLAYER_NAME_CHARS: usize = 24;
pub const MAX_LOBBY_NAME_CHARS: usize = 32;
pub const MAX_LAUNCHER_VERSION_LEN: usize = 32;
pub const MAX_SIMULATION_ENTRIES: usize = 32;
pub const MAX_SIMULATION_KEY_LEN: usize = 40;
pub const MAX_SIMULATION_VALUE_LEN: usize = 32;
pub const MAX_RACE_ENTRIES: usize = 8;
pub const MAX_RACE_KEY_LEN: usize = 32;
pub const MAX_RACE_VALUE_LEN: usize = 48;

/// Lobby phase as announced to browsers and members.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LobbyPhase {
    /// Accepting players.
    Open,
    /// Every slot is taken.
    Full,
    /// The host sent the start message and waits for every member's acknowledgement.
    Starting,
    /// Everyone acknowledged; the game is starting. No more joins.
    Started,
}

/// What a browser learns about a lobby from an announcement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LobbySummary {
    pub lobby_id: u64,
    pub name: String,
    pub host_name: String,
    /// The host's identity, so a browser can mark an incompatible lobby before trying to join. The host still checks
    /// the joining player's identity itself.
    pub identity: BuildIdentity,
    /// Race settings placeholder (track, laps, ...): free key/value pairs until TASK-177 defines them.
    pub race: BTreeMap<String, String>,
    pub players: u8,
    pub max_players: u8,
    pub phase: LobbyPhase,
}

/// One member as seen in the lobby state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerInfo {
    /// 0 is always the host.
    pub slot: u8,
    pub name: String,
    pub ready: bool,
}

/// One member in the start message, with the address the game must use to reach it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartPlayer {
    pub slot: u8,
    pub name: String,
    pub address: Ipv4Addr,
}

/// Why the host refused a join.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RefusalReason {
    /// The builds differ; the detail names the first difference.
    Incompatible { detail: Incompatibility },
    LobbyFull,
    NameTaken,
    AlreadyStarted,
    /// The request named another lobby id (the host restarted its lobby, or the browser list is stale).
    WrongLobby,
}

impl fmt::Display for RefusalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RefusalReason::Incompatible { detail } => write!(f, "{detail}"),
            RefusalReason::LobbyFull => write!(f, "the lobby is full"),
            RefusalReason::NameTaken => write!(f, "another player in the lobby already uses this name"),
            RefusalReason::AlreadyStarted => write!(f, "the race has already started"),
            RefusalReason::WrongLobby => write!(f, "this lobby no longer exists; refresh the list"),
        }
    }
}

/// Why the host removed a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalReason {
    /// No packet from the member within the timeout.
    TimedOut,
}

/// Every message body. Direction: B = browser, C = client (member), H = host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Message {
    /// B -> H (broadcast or direct): "who hosts a lobby here?"
    Discover { nonce: u64 },
    /// H -> B: the answer to `discover`, echoing its nonce.
    Announce { nonce: u64, lobby: LobbySummary },
    /// C -> H: join with a name and the full identity. `nonce` identifies this attempt (retries reuse it).
    JoinRequest { lobby_id: u64, nonce: u64, player_name: String, identity: BuildIdentity },
    /// H -> C: accepted into `slot`; `token` authenticates the member's later packets.
    JoinAccepted { lobby_id: u64, nonce: u64, slot: u8, token: u64 },
    /// H -> C: refused, with the reason.
    JoinRefused { lobby_id: u64, nonce: u64, reason: RefusalReason },
    /// C -> H: still here (sent every heartbeat interval).
    Heartbeat { lobby_id: u64, slot: u8, token: u64 },
    /// C -> H: ready flag.
    SetReady { lobby_id: u64, slot: u8, token: u64, ready: bool },
    /// C -> H: leaving the lobby.
    Leave { lobby_id: u64, slot: u8, token: u64 },
    /// H -> C: the full lobby state, sent on every change and every heartbeat interval. `revision` grows on each change.
    LobbyState {
        lobby_id: u64,
        revision: u32,
        phase: LobbyPhase,
        max_players: u8,
        race: BTreeMap<String, String>,
        players: Vec<PlayerInfo>,
    },
    /// H -> C: the host removed this member.
    Removed { lobby_id: u64, reason: RemovalReason },
    /// H -> C: the host closed the lobby (host migration is not supported: host leaves = lobby closes).
    Closed { lobby_id: u64 },
    /// H -> C: start the game. Resent until acknowledged.
    Start {
        lobby_id: u64,
        start_id: u64,
        race: BTreeMap<String, String>,
        players: Vec<StartPlayer>,
    },
    /// C -> H: start received.
    StartAck { lobby_id: u64, slot: u8, token: u64, start_id: u64 },
    /// H -> anyone whose packet carried another protocol version. Only its envelope `version` is meaningful.
    ProtocolMismatch,
}

#[derive(Serialize)]
struct EnvelopeOut<'a> {
    magic: &'static str,
    version: u16,
    body: &'a Message,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvelopeIn {
    magic: String,
    version: u16,
    body: Message,
}

/// The frozen part of every envelope, read first so another version is recognised whatever its body looks like.
#[derive(Deserialize)]
struct Header {
    magic: String,
    version: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    TooLarge(usize),
    /// Not JSON, not our envelope, or a body that does not parse.
    Malformed,
    /// Our envelope, another protocol version.
    Version(u16),
    /// Parsed, but a field breaks a limit.
    Invalid(&'static str),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::TooLarge(size) => write!(f, "datagram of {size} bytes exceeds {MAX_DATAGRAM}"),
            WireError::Malformed => write!(f, "malformed datagram"),
            WireError::Version(v) => write!(f, "protocol version {v} (this launcher speaks {PROTOCOL_VERSION})"),
            WireError::Invalid(why) => write!(f, "invalid message: {why}"),
        }
    }
}

impl std::error::Error for WireError {}

/// Encodes a message. Fails with `TooLarge` or `Invalid` instead of sending something a peer would drop.
pub fn encode(message: &Message) -> Result<Vec<u8>, WireError> {
    message.validate()?;
    encode_unchecked(message, PROTOCOL_VERSION)
}

fn encode_unchecked(message: &Message, version: u16) -> Result<Vec<u8>, WireError> {
    let bytes = serde_json::to_vec(&EnvelopeOut { magic: MAGIC, version, body: message })
        .map_err(|_| WireError::Malformed)?;
    if bytes.len() > MAX_DATAGRAM {
        return Err(WireError::TooLarge(bytes.len()));
    }
    Ok(bytes)
}

/// Decodes and validates one datagram.
pub fn decode(bytes: &[u8]) -> Result<Message, WireError> {
    if bytes.len() > MAX_DATAGRAM {
        return Err(WireError::TooLarge(bytes.len()));
    }
    let header: Header = serde_json::from_slice(bytes).map_err(|_| WireError::Malformed)?;
    if header.magic != MAGIC {
        return Err(WireError::Malformed);
    }
    if header.version != PROTOCOL_VERSION {
        return Err(WireError::Version(header.version));
    }
    let envelope: EnvelopeIn = serde_json::from_slice(bytes).map_err(|_| WireError::Malformed)?;
    debug_assert_eq!((envelope.magic.as_str(), envelope.version), (MAGIC, PROTOCOL_VERSION));
    envelope.body.validate()?;
    Ok(envelope.body)
}

fn check_display_name(name: &str, max_chars: usize, what: &'static str) -> Result<(), WireError> {
    let chars = name.chars().count();
    if chars == 0 || chars > max_chars || name.trim() != name || name.chars().any(char::is_control) {
        return Err(WireError::Invalid(what));
    }
    Ok(())
}

fn is_key_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-')
}

fn is_value_char(c: u8) -> bool {
    (0x20..0x7F).contains(&c) && c != b'"' && c != b'\\'
}

fn check_map(
    map: &BTreeMap<String, String>,
    max_entries: usize,
    max_key: usize,
    max_value: usize,
    what: &'static str,
) -> Result<(), WireError> {
    if map.len() > max_entries {
        return Err(WireError::Invalid(what));
    }
    for (key, value) in map {
        let key_ok = !key.is_empty() && key.len() <= max_key && key.bytes().all(is_key_char);
        let value_ok = value.len() <= max_value && value.bytes().all(is_value_char);
        if !key_ok || !value_ok {
            return Err(WireError::Invalid(what));
        }
    }
    Ok(())
}

/// Validates an identity the way the wire does (also usable by the launcher before hosting or joining).
pub fn validate_identity(identity: &BuildIdentity) -> Result<(), WireError> {
    if !is_sha256_hex(&identity.executable_sha256) || !is_sha256_hex(&identity.game_data_sha256) {
        return Err(WireError::Invalid("identity hash"));
    }
    let version = &identity.launcher_version;
    if version.is_empty()
        || version.len() > MAX_LAUNCHER_VERSION_LEN
        || !version.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
    {
        return Err(WireError::Invalid("launcher version"));
    }
    check_map(
        &identity.simulation,
        MAX_SIMULATION_ENTRIES,
        MAX_SIMULATION_KEY_LEN,
        MAX_SIMULATION_VALUE_LEN,
        "simulation settings",
    )
}

/// Validates race settings (the placeholder map).
pub fn validate_race(race: &BTreeMap<String, String>) -> Result<(), WireError> {
    check_map(race, MAX_RACE_ENTRIES, MAX_RACE_KEY_LEN, MAX_RACE_VALUE_LEN, "race settings")
}

pub fn validate_player_name(name: &str) -> Result<(), WireError> {
    check_display_name(name, MAX_PLAYER_NAME_CHARS, "player name")
}

pub fn validate_lobby_name(name: &str) -> Result<(), WireError> {
    check_display_name(name, MAX_LOBBY_NAME_CHARS, "lobby name")
}

fn check_max_players(max_players: u8) -> Result<(), WireError> {
    if (2..=MAX_PLAYERS).contains(&max_players) {
        Ok(())
    } else {
        Err(WireError::Invalid("max players"))
    }
}

fn check_slot(slot: u8) -> Result<(), WireError> {
    if slot < MAX_PLAYERS {
        Ok(())
    } else {
        Err(WireError::Invalid("slot"))
    }
}

/// An address a game peer can be reached at: unicast, not unspecified, broadcast or multicast.
pub fn is_peer_address(address: Ipv4Addr) -> bool {
    !(address.is_unspecified() || address.is_broadcast() || address.is_multicast())
}

impl Message {
    /// Checks every limit of the message.
    pub fn validate(&self) -> Result<(), WireError> {
        match self {
            Message::Discover { .. } | Message::ProtocolMismatch => Ok(()),
            Message::Announce { lobby, .. } => {
                validate_lobby_name(&lobby.name)?;
                validate_player_name(&lobby.host_name)?;
                validate_identity(&lobby.identity)?;
                validate_race(&lobby.race)?;
                check_max_players(lobby.max_players)?;
                if lobby.players == 0 || lobby.players > lobby.max_players {
                    return Err(WireError::Invalid("player count"));
                }
                Ok(())
            }
            Message::JoinRequest { player_name, identity, .. } => {
                validate_player_name(player_name)?;
                validate_identity(identity)
            }
            Message::JoinAccepted { slot, .. } => {
                // A member never gets the host's slot.
                check_slot(*slot)?;
                if *slot == 0 {
                    return Err(WireError::Invalid("slot"));
                }
                Ok(())
            }
            Message::JoinRefused { .. } | Message::Removed { .. } | Message::Closed { .. } => Ok(()),
            Message::Heartbeat { slot, .. }
            | Message::SetReady { slot, .. }
            | Message::Leave { slot, .. }
            | Message::StartAck { slot, .. } => check_slot(*slot),
            Message::LobbyState { max_players, race, players, .. } => {
                check_max_players(*max_players)?;
                validate_race(race)?;
                if players.is_empty() || players.len() > *max_players as usize || players[0].slot != 0 {
                    return Err(WireError::Invalid("players"));
                }
                let mut seen = [false; MAX_PLAYERS as usize];
                for player in players {
                    check_slot(player.slot)?;
                    validate_player_name(&player.name)?;
                    if std::mem::replace(&mut seen[player.slot as usize], true) {
                        return Err(WireError::Invalid("duplicate slot"));
                    }
                }
                Ok(())
            }
            Message::Start { race, players, .. } => {
                validate_race(race)?;
                if players.len() < 2 || players.len() > MAX_PLAYERS as usize || players[0].slot != 0 {
                    return Err(WireError::Invalid("players"));
                }
                let mut seen = [false; MAX_PLAYERS as usize];
                for player in players {
                    check_slot(player.slot)?;
                    validate_player_name(&player.name)?;
                    if !is_peer_address(player.address) {
                        return Err(WireError::Invalid("player address"));
                    }
                    if std::mem::replace(&mut seen[player.slot as usize], true) {
                        return Err(WireError::Invalid("duplicate slot"));
                    }
                }
                Ok(())
            }
        }
    }
}

/// The reply to a packet that carried another protocol version: our envelope, our version.
pub fn encode_protocol_mismatch() -> Vec<u8> {
    encode_unchecked(&Message::ProtocolMismatch, PROTOCOL_VERSION).expect("tiny message")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::GameTarget;

    fn identity_worst_case() -> BuildIdentity {
        BuildIdentity {
            target: GameTarget::Spec2,
            executable_sha256: "f".repeat(64),
            game_data_sha256: "e".repeat(64),
            launcher_version: "9".repeat(MAX_LAUNCHER_VERSION_LEN),
            simulation: (0..MAX_SIMULATION_ENTRIES)
                .map(|i| (format!("{i:0>width$}", width = MAX_SIMULATION_KEY_LEN), "v".repeat(MAX_SIMULATION_VALUE_LEN)))
                .collect(),
        }
    }

    fn race_worst_case() -> BTreeMap<String, String> {
        (0..MAX_RACE_ENTRIES)
            .map(|i| (format!("{i:0>width$}", width = MAX_RACE_KEY_LEN), "r".repeat(MAX_RACE_VALUE_LEN)))
            .collect()
    }

    /// Four-byte characters: the widest UTF-8 a name can hold.
    fn name_worst_case(chars: usize) -> String {
        "\u{1F3CE}".repeat(chars)
    }

    #[test]
    fn largest_messages_fit() {
        let announce = Message::Announce {
            nonce: u64::MAX,
            lobby: LobbySummary {
                lobby_id: u64::MAX,
                name: name_worst_case(MAX_LOBBY_NAME_CHARS),
                host_name: name_worst_case(MAX_PLAYER_NAME_CHARS),
                identity: identity_worst_case(),
                race: race_worst_case(),
                players: 6,
                max_players: 6,
                phase: LobbyPhase::Starting,
            },
        };
        let size = encode(&announce).expect("worst-case announce fits").len();
        assert!(size <= MAX_DATAGRAM, "{size}");
        let state = Message::LobbyState {
            lobby_id: u64::MAX,
            revision: u32::MAX,
            phase: LobbyPhase::Starting,
            max_players: 6,
            race: race_worst_case(),
            players: (0..6)
                .map(|slot| PlayerInfo { slot, name: name_worst_case(MAX_PLAYER_NAME_CHARS), ready: true })
                .collect(),
        };
        encode(&state).expect("worst-case state fits");
        let start = Message::Start {
            lobby_id: u64::MAX,
            start_id: u64::MAX,
            race: race_worst_case(),
            players: (0..6)
                .map(|slot| StartPlayer {
                    slot,
                    name: name_worst_case(MAX_PLAYER_NAME_CHARS),
                    address: Ipv4Addr::new(255, 255, 255, 254),
                })
                .collect(),
        };
        encode(&start).expect("worst-case start fits");
        let join = Message::JoinRequest {
            lobby_id: u64::MAX,
            nonce: u64::MAX,
            player_name: name_worst_case(MAX_PLAYER_NAME_CHARS),
            identity: identity_worst_case(),
        };
        encode(&join).expect("worst-case join fits");
    }

    #[test]
    fn round_trip_and_exact_format() {
        let bytes = encode(&Message::Discover { nonce: 7 }).unwrap();
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), r#"{"magic":"GT4LAN","version":1,"body":{"type":"discover","nonce":7}}"#);
        assert_eq!(decode(&bytes), Ok(Message::Discover { nonce: 7 }));
        let refused = Message::JoinRefused {
            lobby_id: 1,
            nonce: 2,
            reason: RefusalReason::Incompatible {
                detail: Incompatibility::Executable { host: "a".repeat(64), guest: "b".repeat(64) },
            },
        };
        assert_eq!(decode(&encode(&refused).unwrap()), Ok(refused));
    }

    #[test]
    fn hostile_input_is_refused() {
        assert_eq!(decode(b"not json"), Err(WireError::Malformed));
        assert_eq!(decode(br#"{"magic":"OTHER","version":1,"body":{"type":"discover","nonce":1}}"#), Err(WireError::Malformed));
        assert_eq!(decode(br#"{"magic":"GT4LAN","version":2,"body":{"anything":true}}"#), Err(WireError::Version(2)));
        assert_eq!(
            decode(br#"{"magic":"GT4LAN","version":1,"body":{"type":"discover","nonce":1,"extra":1}}"#),
            Err(WireError::Malformed)
        );
        assert_eq!(decode(br#"{"magic":"GT4LAN","version":1,"body":{"type":"self_destruct"}}"#), Err(WireError::Malformed));
        assert_eq!(decode(br#"{"magic":"GT4LAN","version":1,"body":{"type":"discover","nonce":-1}}"#), Err(WireError::Malformed));
        let mut big = br#"{"magic":"GT4LAN","version":1,"body":{"type":"discover","nonce":1}}"#.to_vec();
        big.resize(MAX_DATAGRAM + 1, b' ');
        assert_eq!(decode(&big), Err(WireError::TooLarge(MAX_DATAGRAM + 1)));
        assert_eq!(
            decode(br#"{"magic":"GT4LAN","version":1,"body":{"type":"heartbeat","lobby_id":1,"slot":6,"token":1}}"#),
            Err(WireError::Invalid("slot"))
        );
        assert_eq!(
            decode(br#"{"magic":"GT4LAN","version":1,"body":{"type":"join_accepted","lobby_id":1,"nonce":1,"slot":0,"token":1}}"#),
            Err(WireError::Invalid("slot"))
        );
    }

    #[test]
    fn field_limits() {
        assert!(validate_player_name("Jackson").is_ok());
        assert!(validate_player_name("").is_err());
        assert!(validate_player_name(" padded").is_err());
        assert!(validate_player_name("bell\u{7}").is_err());
        assert!(validate_player_name(&"x".repeat(MAX_PLAYER_NAME_CHARS + 1)).is_err());
        let mut identity = identity_worst_case();
        assert!(validate_identity(&identity).is_ok());
        identity.simulation.insert("bad key".into(), "on".into());
        assert!(validate_identity(&identity).is_err());
        let mut race = BTreeMap::new();
        race.insert("track".to_string(), "say \"hi\"".to_string());
        assert!(validate_race(&race).is_err());
        let start = Message::Start {
            lobby_id: 1,
            start_id: 1,
            race: BTreeMap::new(),
            players: vec![
                StartPlayer { slot: 0, name: "A".into(), address: Ipv4Addr::new(26, 1, 2, 3) },
                StartPlayer { slot: 1, name: "B".into(), address: Ipv4Addr::BROADCAST },
            ],
        };
        assert_eq!(start.validate(), Err(WireError::Invalid("player address")));
    }

    #[test]
    fn mismatch_reply_is_recognised_by_another_version() {
        let reply = encode_protocol_mismatch();
        let text = std::str::from_utf8(&reply).unwrap();
        assert!(text.starts_with(r#"{"magic":"GT4LAN","version":1,"#));
    }
}
