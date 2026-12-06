//! Lobby endpoints: [`LobbyHost`] (one per hosted lobby), [`LobbyClient`] (a member of someone's lobby) and
//! [`LobbyBrowser`] (finds lobbies). Each owns a non-blocking UDP socket and is driven by `poll`, which reads every
//! pending datagram, runs the timers and returns events. The caller (TASK-177's UI thread or a worker) calls `poll`
//! often, for example every 50 ms; nothing here spawns threads.
//!
//! Reliability over UDP comes from repetition, not acknowledgements on every packet:
//! - the host sends the whole lobby state on every change and every heartbeat interval;
//! - a member sends a heartbeat every interval and resends its ready flag until the host's state shows it;
//! - join requests are resent until answered (same nonce, so the host recognises a retry);
//! - the start message is resent until every member acknowledges it, or the start fails after `start_timeout`.
//!
//! A host forgets a member after `timeout` without a packet from it; a member gives up on a host after `timeout` without
//! a lobby state. The host leaving closes the lobby (no host migration).

use crate::adapter::{Adapter, AdapterKind};
use crate::identity::{BuildIdentity, Incompatibility};
use crate::random::random_u64;
use crate::start::GameStartPlan;
use crate::wire::{
    self, decode, encode, LobbyPhase, LobbySummary, Message, PlayerInfo, RefusalReason, RemovalReason, StartPlayer,
    WireError, MAX_DATAGRAM,
};
use crate::{DEFAULT_LOBBY_PORT, MAX_PLAYERS};
use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

/// Ports and timers. The defaults suit a Radmin VPN network over the internet (20-80 ms round trips).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyConfig {
    /// The host's UDP port; browsers probe it. Default [`DEFAULT_LOBBY_PORT`].
    pub port: u16,
    /// Interval of heartbeats, state refreshes, discovery probes and retries.
    pub heartbeat: Duration,
    /// Silence after which a member or the host is considered gone.
    pub timeout: Duration,
    /// How long the host waits for every member to acknowledge the start.
    pub start_timeout: Duration,
    /// A browser drops a lobby it has not heard from for this long.
    pub discovery_expiry: Duration,
}

impl Default for LobbyConfig {
    fn default() -> Self {
        LobbyConfig {
            port: DEFAULT_LOBBY_PORT,
            heartbeat: Duration::from_millis(1000),
            timeout: Duration::from_millis(6000),
            start_timeout: Duration::from_millis(5000),
            discovery_expiry: Duration::from_millis(5000),
        }
    }
}

/// Most datagrams read in one `poll`, so a flood cannot hold the caller forever.
const MAX_DATAGRAMS_PER_POLL: usize = 256;
/// Windows reports a datagram larger than the buffer as WSAEMSGSIZE.
const WSAEMSGSIZE: i32 = 10040;

fn invalid_input(error: WireError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error.to_string())
}

/// One non-blocking UDP socket with the lobby's send and receive rules.
struct Endpoint {
    socket: UdpSocket,
}

impl Endpoint {
    fn bind(address: SocketAddrV4, broadcast: bool) -> io::Result<Endpoint> {
        let socket = UdpSocket::bind(address)?;
        socket.set_nonblocking(true)?;
        if broadcast {
            socket.set_broadcast(true)?;
        }
        Ok(Endpoint { socket })
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Best-effort send: UDP may drop anything, and the protocol repeats what matters.
    fn send(&self, to: SocketAddr, message: &Message) {
        if let Ok(bytes) = encode(message) {
            let _ = self.socket.send_to(&bytes, to);
        }
    }

    fn send_raw(&self, to: SocketAddr, bytes: &[u8]) {
        let _ = self.socket.send_to(bytes, to);
    }

    /// Every pending datagram from an IPv4 source, decoded.
    fn receive(&self) -> Vec<(SocketAddrV4, Result<Message, WireError>)> {
        let mut received = Vec::new();
        let mut buffer = vec![0u8; MAX_DATAGRAM + 1];
        while received.len() < MAX_DATAGRAMS_PER_POLL {
            match self.socket.recv_from(&mut buffer) {
                Ok((size, SocketAddr::V4(from))) => {
                    let decoded =
                        if size > MAX_DATAGRAM { Err(WireError::TooLarge(size)) } else { decode(&buffer[..size]) };
                    received.push((from, decoded));
                }
                Ok((_, SocketAddr::V6(_))) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                // Windows reports an earlier send's ICMP "port unreachable" on the next receive; not an error here.
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
                Err(error) if error.raw_os_error() == Some(WSAEMSGSIZE) => {}
                Err(_) => break,
            }
        }
        received
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Host

/// Why a member left the lobby.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaveReason {
    /// The member said so.
    Left,
    /// No packet within the timeout.
    TimedOut,
    /// The same address joined again with a new attempt (the launcher restarted).
    Rejoined,
}

/// What happened on the host since the last `poll`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    PlayerJoined { slot: u8, name: String, address: SocketAddrV4 },
    JoinRefused { address: SocketAddrV4, player_name: String, reason: RefusalReason },
    PlayerLeft { slot: u8, name: String, reason: LeaveReason },
    ReadyChanged { slot: u8, ready: bool },
    /// Every member acknowledged the start: this is the host's own plan.
    Started(GameStartPlan),
    /// Some members did not acknowledge in time, or a member left while starting; the lobby is open again.
    StartFailed { missing_slots: Vec<u8> },
    /// A packet from another protocol version arrived (and was answered with ours).
    ProtocolMismatch { address: SocketAddrV4, version: u16 },
}

/// Why `start` cannot start now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    NotOpen,
    NotEnoughPlayers,
    /// These slots are not ready (0 = the host).
    NotReady { slots: Vec<u8> },
}

struct Member {
    slot: u8,
    name: String,
    address: SocketAddrV4,
    token: u64,
    join_nonce: u64,
    ready: bool,
    last_seen: Instant,
    start_acked: bool,
}

enum HostPhase {
    Open,
    Starting { start_id: u64, since: Instant, players: Vec<StartPlayer> },
    Started,
    Closed,
}

/// A hosted lobby. Slot 0 is the host; members take the lowest free slot.
pub struct LobbyHost {
    endpoint: Endpoint,
    config: LobbyConfig,
    adapter: Adapter,
    lobby_id: u64,
    name: String,
    host_name: String,
    identity: BuildIdentity,
    race: BTreeMap<String, String>,
    max_players: u8,
    host_ready: bool,
    members: Vec<Member>,
    phase: HostPhase,
    revision: u32,
    state_dirty: bool,
    last_state_sent: Instant,
    last_start_sent: Instant,
}

impl LobbyHost {
    /// Opens a lobby on `adapter`. The socket listens on every local address at `config.port` (so the adapter's
    /// subnet broadcast reaches it on every OS) and accepts packets only from the adapter's subnet.
    pub fn open(
        config: LobbyConfig,
        adapter: &Adapter,
        lobby_name: &str,
        host_name: &str,
        identity: BuildIdentity,
        max_players: u8,
        race: BTreeMap<String, String>,
    ) -> io::Result<LobbyHost> {
        wire::validate_lobby_name(lobby_name).map_err(invalid_input)?;
        wire::validate_player_name(host_name).map_err(invalid_input)?;
        wire::validate_identity(&identity).map_err(invalid_input)?;
        wire::validate_race(&race).map_err(invalid_input)?;
        if !(2..=MAX_PLAYERS).contains(&max_players) {
            return Err(invalid_input(WireError::Invalid("max players")));
        }
        let endpoint = Endpoint::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, config.port), false)?;
        let now = Instant::now();
        Ok(LobbyHost {
            endpoint,
            config,
            adapter: adapter.clone(),
            lobby_id: random_u64(),
            name: lobby_name.to_string(),
            host_name: host_name.to_string(),
            identity,
            race,
            max_players,
            host_ready: false,
            members: Vec::new(),
            phase: HostPhase::Open,
            revision: 1,
            state_dirty: false,
            last_state_sent: now,
            last_start_sent: now,
        })
    }

    pub fn lobby_id(&self) -> u64 {
        self.lobby_id
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    pub fn phase(&self) -> LobbyPhase {
        match self.phase {
            HostPhase::Open if self.members.len() + 1 >= self.max_players as usize => LobbyPhase::Full,
            HostPhase::Open => LobbyPhase::Open,
            HostPhase::Starting { .. } => LobbyPhase::Starting,
            HostPhase::Started | HostPhase::Closed => LobbyPhase::Started,
        }
    }

    /// The players, host first, then members in slot order.
    pub fn players(&self) -> Vec<PlayerInfo> {
        let mut players = vec![PlayerInfo { slot: 0, name: self.host_name.clone(), ready: self.host_ready }];
        let mut members: Vec<&Member> = self.members.iter().collect();
        members.sort_by_key(|m| m.slot);
        players.extend(members.into_iter().map(|m| PlayerInfo { slot: m.slot, name: m.name.clone(), ready: m.ready }));
        players
    }

    pub fn set_ready(&mut self, ready: bool) {
        if self.host_ready != ready {
            self.host_ready = ready;
            self.mark_changed();
        }
    }

    /// Replaces the race settings placeholder (only while open).
    pub fn set_race(&mut self, race: BTreeMap<String, String>) -> io::Result<()> {
        wire::validate_race(&race).map_err(invalid_input)?;
        if matches!(self.phase, HostPhase::Open) && self.race != race {
            self.race = race;
            self.mark_changed();
        }
        Ok(())
    }

    fn mark_changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.state_dirty = true;
    }

    fn summary(&self) -> LobbySummary {
        LobbySummary {
            lobby_id: self.lobby_id,
            name: self.name.clone(),
            host_name: self.host_name.clone(),
            identity: self.identity.clone(),
            race: self.race.clone(),
            players: (self.members.len() + 1) as u8,
            max_players: self.max_players,
            phase: self.phase(),
        }
    }

    fn state_message(&self) -> Message {
        Message::LobbyState {
            lobby_id: self.lobby_id,
            revision: self.revision,
            phase: self.phase(),
            max_players: self.max_players,
            race: self.race.clone(),
            players: self.players(),
        }
    }

    /// Starts the race when at least two players are in and every one (host included) is ready. The host resends the
    /// start until every member acknowledges; `poll` then returns [`HostEvent::Started`].
    pub fn start(&mut self) -> Result<(), StartError> {
        if !matches!(self.phase, HostPhase::Open) {
            return Err(StartError::NotOpen);
        }
        if self.members.is_empty() {
            return Err(StartError::NotEnoughPlayers);
        }
        let not_ready: Vec<u8> = self.players().iter().filter(|p| !p.ready).map(|p| p.slot).collect();
        if !not_ready.is_empty() {
            return Err(StartError::NotReady { slots: not_ready });
        }
        let mut players = vec![StartPlayer { slot: 0, name: self.host_name.clone(), address: self.adapter.address }];
        let mut members: Vec<&Member> = self.members.iter().collect();
        members.sort_by_key(|m| m.slot);
        players.extend(members.iter().map(|m| StartPlayer { slot: m.slot, name: m.name.clone(), address: *m.address.ip() }));
        let now = Instant::now();
        for member in &mut self.members {
            member.start_acked = false;
        }
        self.phase = HostPhase::Starting { start_id: random_u64(), since: now, players };
        self.mark_changed();
        self.send_start_to_unacked(now);
        Ok(())
    }

    fn send_start_to_unacked(&mut self, now: Instant) {
        if let HostPhase::Starting { start_id, players, .. } = &self.phase {
            let message =
                Message::Start { lobby_id: self.lobby_id, start_id: *start_id, race: self.race.clone(), players: players.clone() };
            for member in self.members.iter().filter(|m| !m.start_acked) {
                self.endpoint.send(SocketAddr::V4(member.address), &message);
            }
        }
        self.last_start_sent = now;
    }

    /// Closes the lobby and tells every member. Also done on drop.
    pub fn close(&mut self) {
        if matches!(self.phase, HostPhase::Closed) {
            return;
        }
        let message = Message::Closed { lobby_id: self.lobby_id };
        for member in &self.members {
            self.endpoint.send(SocketAddr::V4(member.address), &message);
        }
        self.members.clear();
        self.phase = HostPhase::Closed;
    }

    /// Accepts packets from the adapter's subnet only (a loopback adapter accepts loopback sources).
    fn accepts_source(&self, source: Ipv4Addr) -> bool {
        if self.adapter.kind == AdapterKind::Loopback {
            source.is_loopback()
        } else {
            self.adapter.same_subnet(source)
        }
    }

    pub fn poll(&mut self) -> Vec<HostEvent> {
        let now = Instant::now();
        let mut events = Vec::new();
        if matches!(self.phase, HostPhase::Closed) {
            return events;
        }
        for (source, decoded) in self.endpoint.receive() {
            if !self.accepts_source(*source.ip()) {
                continue;
            }
            match decoded {
                Ok(message) => self.handle(now, source, message, &mut events),
                Err(WireError::Version(version)) => {
                    self.endpoint.send_raw(SocketAddr::V4(source), &wire::encode_protocol_mismatch());
                    events.push(HostEvent::ProtocolMismatch { address: source, version });
                }
                Err(_) => {}
            }
        }
        self.run_timers(now, &mut events);
        events
    }

    fn member_index(&self, slot: u8, token: u64, source: SocketAddrV4) -> Option<usize> {
        self.members.iter().position(|m| m.slot == slot && m.token == token && m.address == source)
    }

    fn handle(&mut self, now: Instant, source: SocketAddrV4, message: Message, events: &mut Vec<HostEvent>) {
        let reply_to = SocketAddr::V4(source);
        match message {
            Message::Discover { nonce } => {
                self.endpoint.send(reply_to, &Message::Announce { nonce, lobby: self.summary() });
            }
            Message::JoinRequest { lobby_id, nonce, player_name, identity } => {
                self.handle_join(now, source, lobby_id, nonce, player_name, identity, events);
            }
            Message::Heartbeat { lobby_id, slot, token } if lobby_id == self.lobby_id => {
                if let Some(index) = self.member_index(slot, token, source) {
                    self.members[index].last_seen = now;
                }
            }
            Message::SetReady { lobby_id, slot, token, ready } if lobby_id == self.lobby_id => {
                if let Some(index) = self.member_index(slot, token, source) {
                    self.members[index].last_seen = now;
                    if matches!(self.phase, HostPhase::Open) && self.members[index].ready != ready {
                        self.members[index].ready = ready;
                        self.mark_changed();
                        events.push(HostEvent::ReadyChanged { slot, ready });
                    }
                }
            }
            Message::Leave { lobby_id, slot, token } if lobby_id == self.lobby_id => {
                if let Some(index) = self.member_index(slot, token, source) {
                    self.remove_member(index, LeaveReason::Left, events);
                }
            }
            Message::StartAck { lobby_id, slot, token, start_id } if lobby_id == self.lobby_id => {
                if let Some(index) = self.member_index(slot, token, source) {
                    self.members[index].last_seen = now;
                    if matches!(&self.phase, HostPhase::Starting { start_id: current, .. } if *current == start_id) {
                        self.members[index].start_acked = true;
                    }
                }
            }
            // Anything else is not addressed to a host.
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_join(
        &mut self,
        now: Instant,
        source: SocketAddrV4,
        lobby_id: u64,
        nonce: u64,
        player_name: String,
        identity: BuildIdentity,
        events: &mut Vec<HostEvent>,
    ) {
        // A retry of an accepted attempt: answer the same again.
        if let Some(member) = self.members.iter_mut().find(|m| m.address == source && m.join_nonce == nonce) {
            member.last_seen = now;
            let accepted = Message::JoinAccepted { lobby_id: self.lobby_id, nonce, slot: member.slot, token: member.token };
            self.endpoint.send(SocketAddr::V4(source), &accepted);
            return;
        }
        let refusal = if lobby_id != self.lobby_id {
            Some(RefusalReason::WrongLobby)
        } else if !matches!(self.phase, HostPhase::Open) {
            Some(RefusalReason::AlreadyStarted)
        } else if let Err(detail) = self.identity.check_guest(&identity) {
            Some(RefusalReason::Incompatible { detail })
        } else {
            None
        };
        if refusal.is_none() {
            // The same address with a new attempt: its launcher restarted. Drop the old seat first.
            if let Some(index) = self.members.iter().position(|m| m.address == source) {
                self.remove_member(index, LeaveReason::Rejoined, events);
            }
        }
        let name_taken = player_name.eq_ignore_ascii_case(&self.host_name)
            || self.members.iter().any(|m| m.name.eq_ignore_ascii_case(&player_name));
        let refusal = refusal.or(if self.members.len() + 1 >= self.max_players as usize {
            Some(RefusalReason::LobbyFull)
        } else if name_taken {
            Some(RefusalReason::NameTaken)
        } else {
            None
        });
        if let Some(reason) = refusal {
            let refused = Message::JoinRefused { lobby_id: self.lobby_id, nonce, reason: reason.clone() };
            self.endpoint.send(SocketAddr::V4(source), &refused);
            events.push(HostEvent::JoinRefused { address: source, player_name, reason });
            return;
        }
        let slot = (1..self.max_players).find(|s| self.members.iter().all(|m| m.slot != *s)).expect("a free slot");
        let token = random_u64();
        self.members.push(Member {
            slot,
            name: player_name.clone(),
            address: source,
            token,
            join_nonce: nonce,
            ready: false,
            last_seen: now,
            start_acked: false,
        });
        self.endpoint.send(SocketAddr::V4(source), &Message::JoinAccepted { lobby_id: self.lobby_id, nonce, slot, token });
        self.mark_changed();
        events.push(HostEvent::PlayerJoined { slot, name: player_name, address: source });
    }

    fn remove_member(&mut self, index: usize, reason: LeaveReason, events: &mut Vec<HostEvent>) {
        let member = self.members.remove(index);
        if reason == LeaveReason::TimedOut {
            let removed = Message::Removed { lobby_id: self.lobby_id, reason: RemovalReason::TimedOut };
            self.endpoint.send(SocketAddr::V4(member.address), &removed);
        }
        self.mark_changed();
        events.push(HostEvent::PlayerLeft { slot: member.slot, name: member.name, reason });
        if matches!(self.phase, HostPhase::Starting { .. }) {
            self.phase = HostPhase::Open;
            events.push(HostEvent::StartFailed { missing_slots: vec![member.slot] });
        }
    }

    fn run_timers(&mut self, now: Instant, events: &mut Vec<HostEvent>) {
        // Members that went silent. During Started nobody polls the lobby any more, so nobody times out.
        if !matches!(self.phase, HostPhase::Started) {
            while let Some(index) =
                self.members.iter().position(|m| now.saturating_duration_since(m.last_seen) > self.config.timeout)
            {
                self.remove_member(index, LeaveReason::TimedOut, events);
            }
        }
        if let HostPhase::Starting { start_id, since, players } = &self.phase {
            if self.members.iter().all(|m| m.start_acked) {
                let plan = GameStartPlan::from_players(
                    self.lobby_id,
                    *start_id,
                    self.adapter.address,
                    0,
                    self.race.clone(),
                    players,
                )
                .expect("the host is in its own start list");
                self.phase = HostPhase::Started;
                self.mark_changed();
                events.push(HostEvent::Started(plan));
            } else if now.saturating_duration_since(*since) > self.config.start_timeout {
                let missing_slots = self.members.iter().filter(|m| !m.start_acked).map(|m| m.slot).collect();
                self.phase = HostPhase::Open;
                self.mark_changed();
                events.push(HostEvent::StartFailed { missing_slots });
            } else if now.saturating_duration_since(self.last_start_sent) >= self.config.heartbeat {
                self.send_start_to_unacked(now);
            }
        }
        if self.state_dirty || now.saturating_duration_since(self.last_state_sent) >= self.config.heartbeat {
            let state = self.state_message();
            for member in &self.members {
                self.endpoint.send(SocketAddr::V4(member.address), &state);
            }
            self.state_dirty = false;
            self.last_state_sent = now;
        }
    }
}

impl Drop for LobbyHost {
    fn drop(&mut self) {
        if !matches!(self.phase, HostPhase::Started) {
            self.close();
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Client

/// The lobby as a member sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyView {
    pub revision: u32,
    pub phase: LobbyPhase,
    pub max_players: u8,
    pub race: BTreeMap<String, String>,
    pub players: Vec<PlayerInfo>,
    pub local_slot: u8,
}

/// Why a client is no longer in the lobby.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// The host refused the join.
    Refused(RefusalReason),
    /// The host speaks another protocol version (update one of the launchers).
    ProtocolMismatch { host_version: u16 },
    /// No answer to the join within the timeout.
    HostUnreachable,
    /// No lobby state within the timeout after joining.
    HostTimedOut,
    HostClosed,
    /// The host removed this player (it stopped hearing from us).
    RemovedByHost,
    /// We left.
    Left,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientEvent {
    Joined { slot: u8 },
    StateChanged(LobbyView),
    Started(GameStartPlan),
    Closed(CloseReason),
}

enum ClientPhase {
    Joining { nonce: u64, since: Instant },
    Member { slot: u8, token: u64 },
    Started { slot: u8, token: u64 },
    Closed,
}

/// A member of someone else's lobby.
pub struct LobbyClient {
    endpoint: Endpoint,
    config: LobbyConfig,
    local_address: Ipv4Addr,
    host: SocketAddrV4,
    lobby_id: u64,
    player_name: String,
    identity: BuildIdentity,
    phase: ClientPhase,
    desired_ready: bool,
    view: Option<LobbyView>,
    last_sent: Instant,
    last_host_seen: Instant,
}

impl LobbyClient {
    /// Asks the host at `host` to join lobby `lobby_id` (from a [`FoundLobby`]). The socket binds to the adapter's
    /// address on an ephemeral port; `poll` reports the answer.
    pub fn join(
        config: LobbyConfig,
        adapter: &Adapter,
        host: SocketAddrV4,
        lobby_id: u64,
        player_name: &str,
        identity: BuildIdentity,
    ) -> io::Result<LobbyClient> {
        wire::validate_player_name(player_name).map_err(invalid_input)?;
        wire::validate_identity(&identity).map_err(invalid_input)?;
        let endpoint = Endpoint::bind(SocketAddrV4::new(adapter.address, 0), false)?;
        let now = Instant::now();
        let client = LobbyClient {
            endpoint,
            config,
            local_address: adapter.address,
            host,
            lobby_id,
            player_name: player_name.to_string(),
            identity,
            phase: ClientPhase::Joining { nonce: random_u64(), since: now },
            desired_ready: false,
            view: None,
            last_sent: now,
            last_host_seen: now,
        };
        client.send_join();
        Ok(client)
    }

    /// Joins a lobby a [`LobbyBrowser`] found.
    pub fn join_found(
        config: LobbyConfig,
        adapter: &Adapter,
        lobby: &FoundLobby,
        player_name: &str,
        identity: BuildIdentity,
    ) -> io::Result<LobbyClient> {
        LobbyClient::join(config, adapter, lobby.address, lobby.summary.lobby_id, player_name, identity)
    }

    pub fn view(&self) -> Option<&LobbyView> {
        self.view.as_ref()
    }

    pub fn slot(&self) -> Option<u8> {
        match self.phase {
            ClientPhase::Member { slot, .. } | ClientPhase::Started { slot, .. } => Some(slot),
            _ => None,
        }
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.phase, ClientPhase::Closed)
    }

    fn send_join(&self) {
        if let ClientPhase::Joining { nonce, .. } = self.phase {
            let request = Message::JoinRequest {
                lobby_id: self.lobby_id,
                nonce,
                player_name: self.player_name.clone(),
                identity: self.identity.clone(),
            };
            self.endpoint.send(SocketAddr::V4(self.host), &request);
        }
    }

    /// Sets this player's ready flag; it is resent until the host's state shows it.
    pub fn set_ready(&mut self, ready: bool) {
        self.desired_ready = ready;
        self.send_ready();
    }

    fn send_ready(&self) {
        if let ClientPhase::Member { slot, token } = self.phase {
            let message = Message::SetReady { lobby_id: self.lobby_id, slot, token, ready: self.desired_ready };
            self.endpoint.send(SocketAddr::V4(self.host), &message);
        }
    }

    /// Leaves the lobby. Also done on drop.
    pub fn leave(&mut self) -> Option<ClientEvent> {
        if let ClientPhase::Member { slot, token } = self.phase {
            self.endpoint.send(SocketAddr::V4(self.host), &Message::Leave { lobby_id: self.lobby_id, slot, token });
        }
        if matches!(self.phase, ClientPhase::Closed) {
            return None;
        }
        self.phase = ClientPhase::Closed;
        Some(ClientEvent::Closed(CloseReason::Left))
    }

    pub fn poll(&mut self) -> Vec<ClientEvent> {
        let now = Instant::now();
        let mut events = Vec::new();
        if matches!(self.phase, ClientPhase::Closed) {
            return events;
        }
        for (source, decoded) in self.endpoint.receive() {
            // Only the host talks to a client.
            if source != self.host {
                continue;
            }
            match decoded {
                Ok(message) => self.handle(now, message, &mut events),
                Err(WireError::Version(host_version)) => {
                    self.close(CloseReason::ProtocolMismatch { host_version }, &mut events);
                }
                Err(_) => {}
            }
            if matches!(self.phase, ClientPhase::Closed) {
                return events;
            }
        }
        self.run_timers(now, &mut events);
        events
    }

    fn close(&mut self, reason: CloseReason, events: &mut Vec<ClientEvent>) {
        self.phase = ClientPhase::Closed;
        events.push(ClientEvent::Closed(reason));
    }

    fn handle(&mut self, now: Instant, message: Message, events: &mut Vec<ClientEvent>) {
        match (&self.phase, message) {
            (ClientPhase::Joining { nonce, .. }, Message::JoinAccepted { lobby_id, nonce: answered, slot, token })
                if *nonce == answered && lobby_id == self.lobby_id =>
            {
                self.phase = ClientPhase::Member { slot, token };
                self.last_host_seen = now;
                events.push(ClientEvent::Joined { slot });
            }
            (ClientPhase::Joining { nonce, .. }, Message::JoinRefused { nonce: answered, reason, .. }) if *nonce == answered => {
                self.close(CloseReason::Refused(reason), events);
            }
            (ClientPhase::Member { slot, .. }, Message::LobbyState { lobby_id, revision, phase, max_players, race, players })
                if lobby_id == self.lobby_id =>
            {
                let slot = *slot;
                self.last_host_seen = now;
                let Some(me) = players.iter().find(|p| p.slot == slot) else {
                    self.close(CloseReason::RemovedByHost, events);
                    return;
                };
                if me.ready != self.desired_ready {
                    self.send_ready();
                }
                if self.view.as_ref().map(|v| v.revision) != Some(revision) {
                    let view = LobbyView { revision, phase, max_players, race, players, local_slot: slot };
                    self.view = Some(view.clone());
                    events.push(ClientEvent::StateChanged(view));
                }
            }
            (ClientPhase::Member { slot, token } | ClientPhase::Started { slot, token }, Message::Start { lobby_id, start_id, race, players })
                if lobby_id == self.lobby_id =>
            {
                let (slot, token) = (*slot, *token);
                self.last_host_seen = now;
                self.endpoint.send(SocketAddr::V4(self.host), &Message::StartAck { lobby_id, slot, token, start_id });
                if matches!(self.phase, ClientPhase::Member { .. }) {
                    match GameStartPlan::from_players(lobby_id, start_id, self.local_address, slot, race, &players) {
                        Some(plan) => {
                            self.phase = ClientPhase::Started { slot, token };
                            events.push(ClientEvent::Started(plan));
                        }
                        // A start list without us: we are not part of this race.
                        None => self.close(CloseReason::RemovedByHost, events),
                    }
                }
            }
            (ClientPhase::Member { .. } | ClientPhase::Started { .. }, Message::Removed { lobby_id, .. })
                if lobby_id == self.lobby_id =>
            {
                self.close(CloseReason::RemovedByHost, events);
            }
            (ClientPhase::Joining { .. } | ClientPhase::Member { .. }, Message::Closed { lobby_id }) if lobby_id == self.lobby_id => {
                self.close(CloseReason::HostClosed, events);
            }
            _ => {}
        }
    }

    fn run_timers(&mut self, now: Instant, events: &mut Vec<ClientEvent>) {
        let resend_due = now.saturating_duration_since(self.last_sent) >= self.config.heartbeat;
        match self.phase {
            ClientPhase::Joining { since, .. } => {
                if now.saturating_duration_since(since) > self.config.timeout {
                    self.close(CloseReason::HostUnreachable, events);
                } else if resend_due {
                    self.send_join();
                    self.last_sent = now;
                }
            }
            ClientPhase::Member { slot, token } => {
                if now.saturating_duration_since(self.last_host_seen) > self.config.timeout {
                    self.close(CloseReason::HostTimedOut, events);
                } else if resend_due {
                    let heartbeat = Message::Heartbeat { lobby_id: self.lobby_id, slot, token };
                    self.endpoint.send(SocketAddr::V4(self.host), &heartbeat);
                    self.last_sent = now;
                }
            }
            // After the start the game owns the network; the lobby only re-acknowledges repeated starts.
            ClientPhase::Started { .. } | ClientPhase::Closed => {}
        }
    }
}

impl Drop for LobbyClient {
    fn drop(&mut self) {
        let _ = self.leave();
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Browser

/// A lobby the browser heard from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundLobby {
    /// The host's lobby endpoint (address and port the announcement came from).
    pub address: SocketAddrV4,
    pub summary: LobbySummary,
    /// Whether this launcher could join, judged from the host's announced identity.
    pub compatibility: Result<(), Incompatibility>,
    pub last_seen: Instant,
}

/// Events are rare (a few per second at most), so the large `Found` variant is not boxed.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserEvent {
    /// A new lobby, or a known one whose summary changed.
    Found(FoundLobby),
    /// Not heard from within `discovery_expiry`.
    Lost(SocketAddrV4),
    /// A host at this address speaks another protocol version.
    ProtocolMismatch { address: SocketAddrV4, version: u16 },
}

/// Nonces of the last few probe rounds still accepted in announcements.
const RECENT_NONCES: usize = 4;

/// Finds lobbies by broadcast on the adapter's subnet and by direct addresses the player typed.
pub struct LobbyBrowser {
    endpoint: Endpoint,
    config: LobbyConfig,
    identity: BuildIdentity,
    broadcast_target: Option<SocketAddrV4>,
    direct_targets: Vec<SocketAddrV4>,
    recent_nonces: Vec<u64>,
    found: BTreeMap<SocketAddrV4, FoundLobby>,
    last_probe: Option<Instant>,
}

impl LobbyBrowser {
    /// Opens a browser on `adapter`. With `broadcast`, every probe also goes to the adapter's subnet broadcast
    /// address at `config.port`; direct addresses are added with [`LobbyBrowser::add_direct`].
    pub fn open(config: LobbyConfig, adapter: &Adapter, identity: BuildIdentity, broadcast: bool) -> io::Result<LobbyBrowser> {
        wire::validate_identity(&identity).map_err(invalid_input)?;
        let endpoint = Endpoint::bind(SocketAddrV4::new(adapter.address, 0), broadcast)?;
        let broadcast_target = broadcast.then(|| SocketAddrV4::new(adapter.broadcast(), config.port));
        Ok(LobbyBrowser {
            endpoint,
            config,
            identity,
            broadcast_target,
            direct_targets: Vec::new(),
            recent_nonces: Vec::new(),
            found: BTreeMap::new(),
            last_probe: None,
        })
    }

    /// Adds a host address typed by the player (for networks that drop broadcasts). A port of 0 means `config.port`.
    pub fn add_direct(&mut self, mut address: SocketAddrV4) {
        if address.port() == 0 {
            address.set_port(self.config.port);
        }
        if !self.direct_targets.contains(&address) {
            self.direct_targets.push(address);
            // Probe the new address right away.
            self.last_probe = None;
        }
    }

    pub fn remove_direct(&mut self, address: SocketAddrV4) {
        self.direct_targets.retain(|a| *a != address);
    }

    /// Lobbies currently known, by address.
    pub fn lobbies(&self) -> Vec<&FoundLobby> {
        self.found.values().collect()
    }

    /// Sends a probe round now (also done every heartbeat interval by `poll`).
    pub fn probe(&mut self) {
        let nonce = random_u64();
        self.recent_nonces.push(nonce);
        if self.recent_nonces.len() > RECENT_NONCES {
            self.recent_nonces.remove(0);
        }
        let message = Message::Discover { nonce };
        for target in self.broadcast_target.iter().chain(self.direct_targets.iter()) {
            self.endpoint.send(SocketAddr::V4(*target), &message);
        }
        self.last_probe = Some(Instant::now());
    }

    pub fn poll(&mut self) -> Vec<BrowserEvent> {
        let mut events = Vec::new();
        let probe_due = self.last_probe.is_none_or(|last| last.elapsed() >= self.config.heartbeat);
        if probe_due {
            self.probe();
        }
        let now = Instant::now();
        for (source, decoded) in self.endpoint.receive() {
            match decoded {
                Ok(Message::Announce { nonce, lobby }) if self.recent_nonces.contains(&nonce) => {
                    let compatibility = self.identity.check_guest_of(&lobby.identity);
                    let changed = self.found.get(&source).is_none_or(|known| known.summary != lobby);
                    let entry = FoundLobby { address: source, summary: lobby, compatibility, last_seen: now };
                    if changed {
                        events.push(BrowserEvent::Found(entry.clone()));
                    }
                    self.found.insert(source, entry);
                }
                Err(WireError::Version(version)) => events.push(BrowserEvent::ProtocolMismatch { address: source, version }),
                _ => {}
            }
        }
        let expiry = self.config.discovery_expiry;
        let lost: Vec<SocketAddrV4> =
            self.found.values().filter(|f| now.saturating_duration_since(f.last_seen) > expiry).map(|f| f.address).collect();
        for address in lost {
            self.found.remove(&address);
            events.push(BrowserEvent::Lost(address));
        }
        events
    }
}

impl BuildIdentity {
    /// This launcher's compatibility with a host's identity (the host's view of us as a guest).
    fn check_guest_of(&self, host: &BuildIdentity) -> Result<(), Incompatibility> {
        host.check_guest(self)
    }
}
