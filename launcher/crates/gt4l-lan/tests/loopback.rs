//! Lobby peers on loopback: discovery, direct join, compatibility refusals, ready/start, timeouts and hostile packets.
//! Every test uses its own free port and short timers, so the tests run in parallel.

use gt4l_lan::wire::{self, Message};
use gt4l_lan::{
    Adapter, BrowserEvent, BuildIdentity, ClientEvent, CloseReason, GameTarget, HostEvent, Incompatibility,
    LeaveReason, LobbyBrowser, LobbyClient, LobbyConfig, LobbyHost, LobbyPhase, RefusalReason, StartError,
};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap().local_addr().unwrap().port()
}

fn config() -> LobbyConfig {
    LobbyConfig {
        port: free_port(),
        heartbeat: Duration::from_millis(40),
        timeout: Duration::from_millis(500),
        start_timeout: Duration::from_millis(300),
        discovery_expiry: Duration::from_millis(400),
    }
}

fn identity() -> BuildIdentity {
    BuildIdentity {
        target: GameTarget::Gt4V200,
        executable_sha256: "1".repeat(64),
        game_data_sha256: "2".repeat(64),
        launcher_version: "1.3.0".into(),
        simulation: BTreeMap::from([
            ("trigger_full_range".to_string(), "on".to_string()),
            ("mod_h_shifter".to_string(), "off".to_string()),
        ]),
    }
}

fn race() -> BTreeMap<String, String> {
    BTreeMap::from([("track".to_string(), "nurburgring".to_string()), ("laps".to_string(), "3".to_string())])
}

fn open_host(config: &LobbyConfig, max_players: u8) -> LobbyHost {
    LobbyHost::open(config.clone(), &Adapter::loopback(), "Friday night", "Host", identity(), max_players, race()).unwrap()
}

fn host_endpoint(config: &LobbyConfig) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::LOCALHOST, config.port)
}

/// Runs `step` every few milliseconds until it returns `Some`, or panics after `what` times out.
fn wait_for<T>(what: &str, mut step: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = step() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Joins `name` and pumps host and client until the client is a member.
fn join(config: &LobbyConfig, host: &mut LobbyHost, name: &str) -> LobbyClient {
    let mut client =
        LobbyClient::join(config.clone(), &Adapter::loopback(), host_endpoint(config), host.lobby_id(), name, identity())
            .unwrap();
    wait_for("join", || {
        host.poll();
        client.poll().into_iter().find_map(|e| match e {
            ClientEvent::Joined { slot } => Some(slot),
            ClientEvent::Closed(reason) => panic!("join closed: {reason:?}"),
            _ => None,
        })
    });
    client
}

fn join_expecting_close(config: &LobbyConfig, host: &mut LobbyHost, name: &str, identity: BuildIdentity) -> CloseReason {
    let mut client =
        LobbyClient::join(config.clone(), &Adapter::loopback(), host_endpoint(config), host.lobby_id(), name, identity)
            .unwrap();
    wait_for("refusal", || {
        host.poll();
        client.poll().into_iter().find_map(|e| match e {
            ClientEvent::Closed(reason) => Some(reason),
            ClientEvent::Joined { .. } => panic!("unexpected join"),
            _ => None,
        })
    })
}

#[test]
fn direct_discovery_finds_the_lobby_and_reports_compatibility() {
    let config = config();
    let mut host = open_host(&config, 4);
    let mut browser = LobbyBrowser::open(config.clone(), &Adapter::loopback(), identity(), false).unwrap();
    browser.add_direct(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
    let found = wait_for("announce", || {
        host.poll();
        browser.poll().into_iter().find_map(|e| match e {
            BrowserEvent::Found(found) => Some(found),
            _ => None,
        })
    });
    assert_eq!(found.address, host_endpoint(&config));
    assert_eq!(found.summary.lobby_id, host.lobby_id());
    assert_eq!(found.summary.name, "Friday night");
    assert_eq!(found.summary.host_name, "Host");
    assert_eq!((found.summary.players, found.summary.max_players), (1, 4));
    assert_eq!(found.summary.phase, LobbyPhase::Open);
    assert_eq!(found.summary.race, race());
    assert_eq!(found.compatibility, Ok(()));

    // A browser with another executable sees the lobby as incompatible before joining.
    let mut other = identity();
    other.executable_sha256 = "9".repeat(64);
    let mut browser = LobbyBrowser::open(config.clone(), &Adapter::loopback(), other, false).unwrap();
    browser.add_direct(host_endpoint(&config));
    let found = wait_for("announce", || {
        host.poll();
        browser.poll().into_iter().find_map(|e| match e {
            BrowserEvent::Found(found) => Some(found),
            _ => None,
        })
    });
    assert!(matches!(found.compatibility, Err(Incompatibility::Executable { .. })));

    // The host goes away: the lobby expires from the list.
    drop(host);
    let lost = wait_for("expiry", || {
        browser.poll().into_iter().find_map(|e| match e {
            BrowserEvent::Lost(address) => Some(address),
            _ => None,
        })
    });
    assert_eq!(lost, host_endpoint(&config));
    assert!(browser.lobbies().is_empty());
}

/// Broadcast discovery on loopback. Windows delivers a datagram sent to 127.255.255.255 to a socket listening on
/// 0.0.0.0 at that port; the same path carries the Radmin subnet broadcast (26.255.255.255) on a real adapter.
#[test]
fn broadcast_discovery_finds_the_lobby() {
    let config = config();
    let mut host = open_host(&config, 6);
    let mut browser = LobbyBrowser::open(config.clone(), &Adapter::loopback(), identity(), true).unwrap();
    let found = wait_for("broadcast announce", || {
        host.poll();
        browser.poll().into_iter().find_map(|e| match e {
            BrowserEvent::Found(found) => Some(found),
            _ => None,
        })
    });
    assert_eq!(found.summary.lobby_id, host.lobby_id());
    // The broadcast reaches the host from the browser's own loopback address, so the reply is unicast to it.
    assert_eq!(found.address.port(), config.port);
}

#[test]
fn three_players_join_get_ready_and_start_with_matching_plans() {
    let config = config();
    let mut host = open_host(&config, 6);
    let mut alice = join(&config, &mut host, "Alice");
    let mut bob = join(&config, &mut host, "Bob");
    assert_eq!((alice.slot(), bob.slot()), (Some(1), Some(2)));

    // Every member sees the three players.
    wait_for("state with 3 players", || {
        host.poll();
        alice.poll();
        bob.poll();
        let seen = |c: &LobbyClient| c.view().is_some_and(|v| v.players.len() == 3);
        (seen(&alice) && seen(&bob)).then_some(())
    });
    assert_eq!(host.start(), Err(StartError::NotReady { slots: vec![0, 1, 2] }));

    alice.set_ready(true);
    bob.set_ready(true);
    host.set_ready(true);
    let mut ready_events = Vec::new();
    wait_for("everyone ready", || {
        ready_events.extend(host.poll());
        alice.poll();
        bob.poll();
        host.players().iter().all(|p| p.ready).then_some(())
    });
    assert!(ready_events.contains(&HostEvent::ReadyChanged { slot: 1, ready: true }));
    assert!(ready_events.contains(&HostEvent::ReadyChanged { slot: 2, ready: true }));

    host.start().unwrap();
    let (mut host_plan, mut alice_plan, mut bob_plan) = (None, None, None);
    wait_for("start", || {
        for event in host.poll() {
            if let HostEvent::Started(plan) = event {
                host_plan = Some(plan);
            }
        }
        for (client, slot) in [(&mut alice, &mut alice_plan), (&mut bob, &mut bob_plan)] {
            for event in client.poll() {
                if let ClientEvent::Started(plan) = event {
                    *slot = Some(plan);
                }
            }
        }
        (host_plan.is_some() && alice_plan.is_some() && bob_plan.is_some()).then_some(())
    });
    let (host_plan, alice_plan, bob_plan) = (host_plan.unwrap(), alice_plan.unwrap(), bob_plan.unwrap());
    assert_eq!(host.phase(), LobbyPhase::Started);
    assert!(host_plan.is_host && !alice_plan.is_host && !bob_plan.is_host);
    assert_eq!(host_plan.start_id, alice_plan.start_id);
    assert_eq!(host_plan.start_id, bob_plan.start_id);
    assert_eq!((host_plan.local_slot, alice_plan.local_slot, bob_plan.local_slot), (0, 1, 2));
    assert_eq!(alice_plan.local_name, "Alice");
    for plan in [&host_plan, &alice_plan, &bob_plan] {
        assert_eq!(plan.local_address, Ipv4Addr::LOCALHOST);
        assert_eq!(plan.host_address, Ipv4Addr::LOCALHOST);
        assert_eq!(plan.game_port, gt4l_lan::GAME_LAN_PORT);
        assert_eq!(plan.race, race());
        assert_eq!(plan.peers.len(), 2);
        assert!(plan.peers.iter().all(|p| p.slot != plan.local_slot));
        assert_eq!(plan.peers.iter().filter(|p| p.is_host).count(), if plan.is_host { 0 } else { 1 });
    }
    assert_eq!(bob_plan.peers.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Host", "Alice"]);

    // After the start nobody joins.
    let reason = join_expecting_close(&config, &mut host, "Late", identity());
    assert_eq!(reason, CloseReason::Refused(RefusalReason::AlreadyStarted));
}

#[test]
fn mismatched_executable_hash_is_refused_with_both_hashes() {
    let config = config();
    let mut host = open_host(&config, 4);
    let mut other = identity();
    other.executable_sha256 = "3".repeat(64);
    let reason = join_expecting_close(&config, &mut host, "Mallory", other);
    let CloseReason::Refused(RefusalReason::Incompatible { detail }) = reason else { panic!("{reason:?}") };
    assert_eq!(detail, Incompatibility::Executable { host: "1".repeat(64), guest: "3".repeat(64) });
    assert!(detail.to_string().contains("different game executable"));
    // The host reports the refusal too, and nobody joined.
    assert_eq!(host.players().len(), 1);
}

#[test]
fn other_mismatches_are_refused_with_a_clear_reason() {
    let config = config();
    let mut host = open_host(&config, 4);

    let mut spec2 = identity();
    spec2.target = GameTarget::Spec2;
    let reason = join_expecting_close(&config, &mut host, "A", spec2);
    assert!(matches!(reason, CloseReason::Refused(RefusalReason::Incompatible { detail: Incompatibility::GameTarget { .. } })));

    let mut data = identity();
    data.game_data_sha256 = "4".repeat(64);
    let reason = join_expecting_close(&config, &mut host, "B", data);
    assert!(matches!(reason, CloseReason::Refused(RefusalReason::Incompatible { detail: Incompatibility::GameData { .. } })));

    let mut launcher = identity();
    launcher.launcher_version = "1.3.0-rc5".into();
    let reason = join_expecting_close(&config, &mut host, "C", launcher);
    assert!(matches!(
        reason,
        CloseReason::Refused(RefusalReason::Incompatible { detail: Incompatibility::LauncherVersion { .. } })
    ));

    let mut patch = identity();
    patch.simulation.insert("trigger_full_range".into(), "off".into());
    let reason = join_expecting_close(&config, &mut host, "D", patch);
    assert_eq!(
        reason,
        CloseReason::Refused(RefusalReason::Incompatible {
            detail: Incompatibility::SimulationSetting {
                key: "trigger_full_range".into(),
                host: Some("on".into()),
                guest: Some("off".into()),
            }
        })
    );

    let reason = join_expecting_close(&config, &mut host, "host", identity());
    assert_eq!(reason, CloseReason::Refused(RefusalReason::NameTaken));

    let mut client =
        LobbyClient::join(config.clone(), &Adapter::loopback(), host_endpoint(&config), host.lobby_id() ^ 1, "E", identity())
            .unwrap();
    let reason = wait_for("wrong lobby", || {
        host.poll();
        client.poll().into_iter().find_map(|e| match e {
            ClientEvent::Closed(reason) => Some(reason),
            _ => None,
        })
    });
    assert_eq!(reason, CloseReason::Refused(RefusalReason::WrongLobby));
}

#[test]
fn a_full_lobby_refuses_and_a_leave_frees_the_slot() {
    let config = config();
    let mut host = open_host(&config, 2);
    let mut alice = join(&config, &mut host, "Alice");
    assert_eq!(host.phase(), LobbyPhase::Full);
    let reason = join_expecting_close(&config, &mut host, "Bob", identity());
    assert_eq!(reason, CloseReason::Refused(RefusalReason::LobbyFull));

    assert_eq!(alice.leave(), Some(ClientEvent::Closed(CloseReason::Left)));
    let left = wait_for("leave", || {
        host.poll().into_iter().find_map(|e| match e {
            HostEvent::PlayerLeft { slot, reason, .. } => Some((slot, reason)),
            _ => None,
        })
    });
    assert_eq!(left, (1, LeaveReason::Left));
    let bob = join(&config, &mut host, "Bob");
    assert_eq!(bob.slot(), Some(1));
}

#[test]
fn silent_member_times_out_and_learns_it_was_removed() {
    let config = config();
    let mut host = open_host(&config, 4);
    let mut alice = join(&config, &mut host, "Alice");
    // Alice stops polling (no heartbeats); the host removes her after the timeout.
    let left = wait_for("member timeout", || {
        host.poll().into_iter().find_map(|e| match e {
            HostEvent::PlayerLeft { slot, reason, .. } => Some((slot, reason)),
            _ => None,
        })
    });
    assert_eq!(left, (1, LeaveReason::TimedOut));
    let closed = wait_for("removed notice", || {
        alice.poll().into_iter().find_map(|e| match e {
            ClientEvent::Closed(reason) => Some(reason),
            _ => None,
        })
    });
    assert_eq!(closed, CloseReason::RemovedByHost);
}

#[test]
fn host_silence_times_out_and_host_close_is_reported() {
    let config = config();
    let mut host = open_host(&config, 4);
    let mut alice = join(&config, &mut host, "Alice");
    // The host stops polling: no lobby state reaches Alice.
    let closed = wait_for("host timeout", || {
        alice.poll().into_iter().find_map(|e| match e {
            ClientEvent::Closed(reason) => Some(reason),
            _ => None,
        })
    });
    assert_eq!(closed, CloseReason::HostTimedOut);

    let mut bob = join(&config, &mut host, "Bob");
    host.close();
    let closed = wait_for("host closed", || {
        bob.poll().into_iter().find_map(|e| match e {
            ClientEvent::Closed(reason) => Some(reason),
            _ => None,
        })
    });
    assert_eq!(closed, CloseReason::HostClosed);
}

#[test]
fn joining_nobody_reports_host_unreachable() {
    let config = config();
    let mut client = LobbyClient::join(config.clone(), &Adapter::loopback(), host_endpoint(&config), 1, "Alone", identity())
        .unwrap();
    let closed = wait_for("unreachable", || {
        client.poll().into_iter().find_map(|e| match e {
            ClientEvent::Closed(reason) => Some(reason),
            _ => None,
        })
    });
    assert_eq!(closed, CloseReason::HostUnreachable);
}

#[test]
fn start_fails_when_a_member_does_not_acknowledge() {
    let config = config();
    let mut host = open_host(&config, 4);
    let mut alice = join(&config, &mut host, "Alice");
    let mut bob = join(&config, &mut host, "Bob");
    alice.set_ready(true);
    bob.set_ready(true);
    host.set_ready(true);
    wait_for("everyone ready", || {
        host.poll();
        alice.poll();
        bob.poll();
        host.players().iter().all(|p| p.ready).then_some(())
    });
    host.start().unwrap();
    assert_eq!(host.phase(), LobbyPhase::Starting);
    // Bob stops polling, so he never acknowledges.
    let missing = wait_for("start failure", || {
        alice.poll();
        host.poll().into_iter().find_map(|e| match e {
            HostEvent::StartFailed { missing_slots } => Some(missing_slots),
            HostEvent::Started(_) => panic!("started without Bob"),
            _ => None,
        })
    });
    assert_eq!(missing, vec![2]);
    assert_eq!(host.phase(), LobbyPhase::Open);
}

#[test]
fn another_protocol_version_is_recognised_on_both_sides() {
    let config = config();
    let mut host = open_host(&config, 4);
    // A future launcher probes the host: the host answers with its own version and reports the mismatch.
    let future = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    future.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    future
        .send_to(br#"{"magic":"GT4LAN","version":2,"body":{"type":"hello_from_the_future"}}"#, host_endpoint(&config))
        .unwrap();
    let event = wait_for("mismatch event", || {
        host.poll().into_iter().find(|e| matches!(e, HostEvent::ProtocolMismatch { .. }))
    });
    assert!(matches!(event, HostEvent::ProtocolMismatch { version: 2, .. }));
    let mut buffer = [0u8; 512];
    let (size, _) = future.recv_from(&mut buffer).unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&buffer[..size]).unwrap();
    assert_eq!(reply["magic"], "GT4LAN");
    assert_eq!(reply["version"], wire::PROTOCOL_VERSION);

    // A client whose "host" is a future launcher closes with a protocol mismatch.
    let fake_host = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    fake_host.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let SocketAddrV4Of(fake_address) = SocketAddrV4Of::from(&fake_host);
    let mut client = LobbyClient::join(config.clone(), &Adapter::loopback(), fake_address, 1, "Alice", identity()).unwrap();
    let (_, client_address) = fake_host.recv_from(&mut buffer).unwrap();
    fake_host.send_to(br#"{"magic":"GT4LAN","version":2,"body":{"type":"protocol_mismatch"}}"#, client_address).unwrap();
    let closed = wait_for("client mismatch", || {
        client.poll().into_iter().find_map(|e| match e {
            ClientEvent::Closed(reason) => Some(reason),
            _ => None,
        })
    });
    assert_eq!(closed, CloseReason::ProtocolMismatch { host_version: 2 });
}

struct SocketAddrV4Of(SocketAddrV4);

impl From<&UdpSocket> for SocketAddrV4Of {
    fn from(socket: &UdpSocket) -> Self {
        match socket.local_addr().unwrap() {
            std::net::SocketAddr::V4(address) => SocketAddrV4Of(address),
            other => panic!("{other}"),
        }
    }
}

#[test]
fn hostile_packets_are_dropped_without_reply_and_spoofed_members_ignored() {
    let config = config();
    let mut host = open_host(&config, 4);
    let mut alice = join(&config, &mut host, "Alice");
    let attacker = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    attacker.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let garbage: Vec<Vec<u8>> = vec![
        b"".to_vec(),
        b"\xff\xfe\x00garbage".to_vec(),
        b"{".to_vec(),
        vec![b'x'; wire::MAX_DATAGRAM + 100],
        br#"{"magic":"GT4LAN","version":1,"body":{"type":"join_request","lobby_id":1,"nonce":1,"player_name":"","identity":null}}"#.to_vec(),
    ];
    for packet in &garbage {
        let _ = attacker.send_to(packet, host_endpoint(&config));
    }
    // A packet claiming Alice's slot from another address, with a guessed token, must not change her state.
    let lobby_id = host.lobby_id();
    let spoof = wire::encode(&Message::Leave { lobby_id, slot: 1, token: 12345 }).unwrap();
    attacker.send_to(&spoof, host_endpoint(&config)).unwrap();
    let deadline = Instant::now() + Duration::from_millis(150);
    while Instant::now() < deadline {
        let events = host.poll();
        assert!(events.iter().all(|e| !matches!(e, HostEvent::PlayerLeft { .. })), "{events:?}");
        alice.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(host.players().len(), 2);
    let mut buffer = [0u8; 64];
    assert!(attacker.recv_from(&mut buffer).is_err(), "the host answered a hostile packet");
}
