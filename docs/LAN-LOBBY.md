# LAN lobby protocol (TASK-176)

2026-12-06. Launcher side only: crate `launcher/crates/gt4l-lan`. No UI (TASK-177 builds the page) and no game launch
(TASK-175 consumes the start plan). Background: `docs/research/LAN-PLAY.md` (TASK-174) and `docs/ONLINE-NOTES.md`.

## Why a lobby

GT4's LAN battle is input lockstep over UDP (TASK-174, High confidence): every console simulates the whole race from
the exchanged controller input, so every player must run bit-identical code, data and simulation settings, or the race
desyncs. The lobby lets launchers on one (virtual) LAN find each other, refuse any build difference before a race,
gather up to 6 players and agree on the start. It also hands the game the peer addresses, because whether the game's own
discovery passes through Radmin VPN is still Unknown. Cross-play with PCSX2 or a real PS2 is out of scope.

## Crate layout

| Module | Contents |
|---|---|
| `adapter` | `list_adapters()` (Windows `GetAdaptersAddresses`, IPv4 only), `Adapter` (id, names, address, prefix, up, kind, `broadcast()`), Radmin VPN detection (`RadminMatch::Name` from the friendly name or description, `RangeOnly` for an unnamed 26.0.0.0/8 address), `AdapterChoice` (`auto` or the adapter id, stored as text by the launcher's settings model) |
| `identity` | `GameTarget` (`gt4-v2.00`, `spec2`), `BuildIdentity` (target, executable SHA-256, game-data SHA-256, launcher version, simulation settings), `check_guest`, `Incompatibility` with a readable message |
| `wire` | the datagram format below, `encode`/`decode`, field limits and validation |
| `lobby` | `LobbyConfig`, `LobbyHost`, `LobbyClient`, `LobbyBrowser` and their events |
| `start` | `GameStartPlan` and `StartPeer` |

Each endpoint owns one non-blocking UDP socket and is driven by `poll()`, which reads every pending datagram (at most
256 per call), runs the timers and returns events. Nothing spawns threads; the caller polls often (for example every
50 ms).

## Ports and addresses

- Lobby port: **10040** by default (`DEFAULT_LOBBY_PORT`), configurable (`LobbyConfig::port`). The game's own constant
  is 10030 (`PDICOMM::Host`, TASK-174), and the game may pick random ports in 5000-65534; the lobby never uses 10030.
- The host listens on `0.0.0.0:<port>` (so the subnet broadcast reaches it on every OS) and accepts packets only from
  the chosen adapter's subnet (a loopback adapter accepts loopback sources only).
- Browsers and clients bind to the chosen adapter's address on an ephemeral port. A browser probes the adapter's
  directed broadcast (`26.255.255.255:10040` on Radmin) and every address the player typed.
- The address of each member in the start plan is the source address the host saw (its Radmin `26.x.y.z`); the host's
  own is its adapter address.

## Datagram format (protocol version 1)

One UTF-8 JSON object per datagram, at most **4096 bytes** (`MAX_DATAGRAM`):

```json
{"magic":"GT4LAN","version":1,"body":{"type":"discover","nonce":123}}
```

- `magic` and `version` are frozen for all versions. A packet with our magic and another version is never parsed
  further: the host answers it with a `protocol_mismatch` body in its own envelope, and the other side reports
  "protocol version N" (`CloseReason::ProtocolMismatch`, `BrowserEvent::ProtocolMismatch`, `HostEvent::ProtocolMismatch`).
- Bodies are tagged by `type`, unknown fields and unknown types are refused, and every decoded message passes
  validation before use. Anything that fails is dropped silently (no reply, so no amplification).

| `type` | Direction | Fields |
|---|---|---|
| `discover` | browser → host (broadcast or direct) | `nonce` |
| `announce` | host → browser | `nonce` (echo), `lobby`: `lobby_id`, `name`, `host_name`, `identity`, `race`, `players`, `max_players`, `phase` (`open`, `full`, `starting`, `started`) |
| `join_request` | client → host | `lobby_id`, `nonce` (one per attempt, reused by retries), `player_name`, `identity` |
| `join_accepted` | host → client | `lobby_id`, `nonce`, `slot` (1-5), `token` |
| `join_refused` | host → client | `lobby_id`, `nonce`, `reason` (below) |
| `heartbeat` | client → host | `lobby_id`, `slot`, `token` |
| `set_ready` | client → host | `lobby_id`, `slot`, `token`, `ready` |
| `leave` | client → host | `lobby_id`, `slot`, `token` |
| `lobby_state` | host → client | `lobby_id`, `revision`, `phase`, `max_players`, `race`, `players` (`slot`, `name`, `ready`; slot 0 = host) |
| `removed` | host → client | `lobby_id`, `reason` (`timed_out`) |
| `closed` | host → client | `lobby_id` |
| `start` | host → client | `lobby_id`, `start_id`, `race`, `players` (`slot`, `name`, `address`; slot 0 = host) |
| `start_ack` | client → host | `lobby_id`, `slot`, `token`, `start_id` |
| `protocol_mismatch` | host → anyone with another version | none |

`identity` is `{"target":"gt4-v2.00","executable_sha256":"…","game_data_sha256":"…","launcher_version":"1.3.0",
"simulation":{"trigger_full_range":"on",…}}`.

### Field limits

| Field | Limit |
|---|---|
| player name | 1-24 characters, no control characters, no leading or trailing spaces |
| lobby name | 1-32 characters, same rules |
| SHA-256 | 64 lowercase hex digits |
| launcher version | 1-32 of `[A-Za-z0-9.+-]` |
| simulation settings | at most 32 entries; key 1-40 of `[A-Za-z0-9_.-]`; value 0-32 printable ASCII without `"` or `\` |
| race settings (placeholder) | at most 8 entries; key 1-32, value 0-48, same character rules |
| slots | 0-5, unique; `max_players` 2-6; player lists start with slot 0 |
| start addresses | unicast only (not 0.0.0.0, broadcast or multicast) |

A unit test encodes the largest legal `announce`, `join_request`, `lobby_state` and `start` (four-byte UTF-8 names)
and checks that each fits in 4096 bytes.

## Compatibility handshake

The host compares the joining player's `BuildIdentity` with its own and refuses on the first difference, in this order:
game target (v2.00 vs Spec II, decision 0072), executable SHA-256, game-data SHA-256, launcher version (exact string),
then every simulation setting in key order (a key present on one side only is a difference). The refusal carries both
values, and `Incompatibility` renders a plain sentence ("different game executable (host 111111111111, yours
333333333333); install the same GT4Recomp version"). A browser computes the same check against the identity in each
announcement, so the UI can grey out an incompatible lobby before the player tries.

Other refusals: `lobby_full`, `name_taken` (case-insensitive, the host included), `already_started`, `wrong_lobby`
(stale list or restarted host).

What the launcher puts in the identity (TASK-177 wires it): the target of the selected game, the SHA-256 of the game
executable it will start, a SHA-256 that identifies the game data (the extracted `CORE.GT4` or the verified disc pin),
`gt4l_core::LAUNCHER_VERSION`, and every game patch and mod that can reach the simulation, with its value (`off` when
off). Renderer settings (GSdx/CoreGS, resolution, upscaling, aspect ratio, FoV) stay out: they do not enter the
simulation. Which patches belong in the list is decided per patch (TASK-177, with the owner); a control patch such as
`trigger_full_range` changes the input records every peer receives, so it is listed until shown harmless.

## Lobby state and timers

| Timer (`LobbyConfig`) | Default | Meaning |
|---|---|---|
| `heartbeat` | 1 s | heartbeats, state refreshes, discovery probes, join and start retries |
| `timeout` | 6 s | silence after which the host drops a member, or a member gives up on the host or on joining |
| `start_timeout` | 5 s | the host's wait for every `start_ack` |
| `discovery_expiry` | 5 s | a browser forgets a lobby it has not heard from |

Reliability comes from repetition: the host sends the whole state on every change and every heartbeat; a member resends
its ready flag until the host's state shows it; join requests are resent with the same nonce (the host answers a retry
with the same slot and token); the start is resent to every member that has not acknowledged. A packet from a member
counts only if its slot, token and source address all match the seat. The same address joining with a new nonce
replaces its old seat (the launcher restarted).

Lobby flow: the host opens the lobby (slot 0) → members join into the lowest free slot → everyone sets ready → the
host calls `start()`, which needs at least 2 players, every one of them ready, host included → `start` messages until
every member acknowledged → `HostEvent::Started` and `ClientEvent::Started`, each with that PC's `GameStartPlan`. If a
member does not acknowledge in time, or leaves while starting, the host reports `StartFailed` and the lobby is open
again. After the start nobody times out and new joins are refused (`already_started`). The host leaving closes the
lobby (`closed`, or `HostTimedOut` on the members if it vanished); there is no host migration.

## Start plan (for TASK-175)

```rust
pub struct GameStartPlan {
    pub lobby_id: u64,
    pub start_id: u64,          // same on every PC for one start
    pub local_address: Ipv4Addr, // the chosen adapter's address: the game's sockets bind to it
    pub local_slot: u8,
    pub local_name: String,
    pub is_host: bool,
    pub host_address: Ipv4Addr,
    pub game_port: u16,          // GAME_LAN_PORT = 10030, placeholder until the owner's capture
    pub peers: Vec<StartPeer>,   // every other player: slot, name, address, is_host
    pub race: BTreeMap<String, String>,
}
```

It is `Serialize`/`Deserialize`, so the launcher can pass it to the game as JSON (a file or an environment variable;
TASK-175 decides).

## Limits

- **No internet services, no NAT traversal.** Peers must reach each other directly: the same LAN, or the same Radmin VPN
  network (or any layer-3 VPN that routes between the peers).
- **Not secure against a hostile LAN.** Tokens are random 64-bit values from the standard library's keyed hasher, not a
  cryptographic generator, and nothing is encrypted or signed. They stop accidental cross-talk and casual spoofing; anyone
  who can read the traffic can impersonate a member. A Radmin network is only as private as its password.
- **Identity is self-reported.** A modified launcher can claim any hash. The check prevents honest mistakes (different
  versions, discs or patches), not cheating.
- **Broadcast reach.** Discovery by broadcast needs the network to carry subnet broadcasts. Windows delivers a
  datagram to `127.255.255.255` to a socket on `0.0.0.0` (Confirmed by the loopback test); Radmin VPN advertises
  LAN-broadcast support (not verified here). When broadcasts are dropped, typing the host's address always works.
- **Several launchers on one PC** can use the loopback adapter, but each host needs its own port.
- **Adapter listing is Windows-only** for now (Phase 3 adds Linux).
- **Windows Firewall** may ask to allow GT4Recomp on first host; an unanswered prompt blocks incoming lobby traffic (to
  test with TASK-177).

## Tests

`cargo test -p gt4l-lan` (Windows, loopback): 13 unit tests (adapter mask/broadcast, Radmin detection, choice, the real
adapter list includes loopback; identity order and messages; exact wire format, hostile input, field limits, largest
messages fit) and 12 integration tests with up to four endpoints in one process: direct discovery with compatibility and
expiry, broadcast discovery, three players ready and start with matching plans, refusal on a mismatched executable hash,
refusal on target/data/launcher/setting/name/stale lobby, full lobby and leave, member timeout and removal notice,
host silence and host close, unreachable host, start failure without an acknowledgement, protocol version mismatch both
ways, hostile and spoofed packets ignored without reply.
