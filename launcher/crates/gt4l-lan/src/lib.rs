//! LAN lobby for GT4Recomp launchers (TASK-176). No UI here (TASK-177 builds the page) and no game launch (TASK-175
//! consumes [`GameStartPlan`]).
//!
//! Launchers on the same (virtual) LAN, typically a Radmin VPN network where every PC has a `26.x.y.z` address, find
//! each other, check that they run the same game build, gather up to six players and agree on the moment to start.
//! GT4's LAN battle is input lockstep (TASK-174, High confidence), so every player must run bit-identical code, data
//! and simulation settings; the lobby refuses a join on any difference.
//!
//! Pieces:
//! - [`adapter`]: the host's IPv4 adapters, Radmin VPN detection and the stored adapter choice.
//! - [`identity`]: what must match between players ([`BuildIdentity`]) and the refusal reasons.
//! - [`wire`]: the versioned, size-limited JSON datagram format; every packet is untrusted and validated.
//! - [`lobby`]: [`LobbyHost`], [`LobbyClient`] and [`LobbyBrowser`], each a non-blocking UDP endpoint driven by `poll`.
//! - [`start`]: the [`GameStartPlan`] handed to the game start (TASK-175).
//!
//! The protocol and its limits are documented in `docs/LAN-LOBBY.md`. No internet service, no NAT traversal: peers
//! must reach each other directly (same LAN or the same Radmin VPN network).

pub mod adapter;
pub mod identity;
pub mod lobby;
pub mod start;
pub mod wire;

mod random;

pub use adapter::{Adapter, AdapterChoice, AdapterKind, RadminMatch};
pub use identity::{BuildIdentity, GameTarget, Incompatibility};
pub use lobby::{
    BrowserEvent, ClientEvent, CloseReason, FoundLobby, HostEvent, LeaveReason, LobbyBrowser, LobbyClient, LobbyConfig,
    LobbyHost, LobbyView, StartError,
};
pub use start::{GameStartPlan, StartPeer};
pub use wire::{LobbyPhase, LobbySummary, PlayerInfo, RefusalReason};

/// The launcher lobby's UDP port by default. Distinct from the game's own port (10030, `PDICOMM::Host`, TASK-174) and
/// configurable through [`LobbyConfig::port`].
pub const DEFAULT_LOBBY_PORT: u16 = 10040;

/// The game's LAN port constant (`PDICOMM::Host` constructor `0x00500DD8` stores 10030; Confirmed constant, Hypothesis that
/// it is the port on the wire). Carried in [`GameStartPlan::game_port`] for TASK-175; the lobby never uses it.
pub const GAME_LAN_PORT: u16 = 10030;

/// Most players in one LAN battle, host included (retail GT4 supports 6 consoles; TASK-174, High confidence).
pub const MAX_PLAYERS: u8 = 6;
