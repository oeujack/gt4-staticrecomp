//! The plan each launcher hands to the game start when the lobby starts (TASK-175 consumes it; nothing here launches
//! the game).

use crate::wire::StartPlayer;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;

/// One other player the game must exchange packets with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartPeer {
    pub slot: u8,
    pub name: String,
    /// The peer's address on the chosen adapter's network, as the host saw it (the source address of its packets).
    pub address: Ipv4Addr,
    pub is_host: bool,
}

/// Everything the game start needs to enter LAN battle on this PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameStartPlan {
    pub lobby_id: u64,
    /// Same value on every PC for one start; lets TASK-175 tag the session.
    pub start_id: u64,
    /// The local address the game's sockets bind to (the chosen adapter's IPv4 address, TASK-175).
    pub local_address: Ipv4Addr,
    pub local_slot: u8,
    pub local_name: String,
    pub is_host: bool,
    /// The host's address (equal to `local_address` on the host).
    pub host_address: Ipv4Addr,
    /// The game's LAN port ([`crate::GAME_LAN_PORT`]); a placeholder until TASK-175 measures the real ports.
    pub game_port: u16,
    /// Every other player, in slot order.
    pub peers: Vec<StartPeer>,
    /// Race settings placeholder agreed in the lobby.
    pub race: BTreeMap<String, String>,
}

impl GameStartPlan {
    /// Builds this PC's plan from the start message's player list. `players[0]` is the host (validated on the wire).
    pub(crate) fn from_players(
        lobby_id: u64,
        start_id: u64,
        local_address: Ipv4Addr,
        local_slot: u8,
        race: BTreeMap<String, String>,
        players: &[StartPlayer],
    ) -> Option<GameStartPlan> {
        let local = players.iter().find(|p| p.slot == local_slot)?;
        let host = players.first()?;
        let mut peers: Vec<StartPeer> = players
            .iter()
            .filter(|p| p.slot != local_slot)
            .map(|p| StartPeer { slot: p.slot, name: p.name.clone(), address: p.address, is_host: p.slot == host.slot })
            .collect();
        peers.sort_by_key(|p| p.slot);
        Some(GameStartPlan {
            lobby_id,
            start_id,
            local_address,
            local_slot,
            local_name: local.name.clone(),
            is_host: local_slot == host.slot,
            host_address: if local_slot == host.slot { local_address } else { host.address },
            game_port: crate::GAME_LAN_PORT,
            peers,
            race,
        })
    }
}
