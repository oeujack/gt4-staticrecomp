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

What the launcher puts in the identity (wired by TASK-177, `launcher/crates/gt4l-tauri/src/lan.rs`):

- the target of the selected game;
- the SHA-256 of the game executable it will start (`gt4.exe`, hashed once per file version);
- the **game data** hash: one SHA-256 over the game's code hash from the setup receipt (`CORE.GT4` for Gran Turismo 4,
  the disc's own executable for Spec II) and the SHA-256 of every disc file that holds game data or code: `GT4.VOL` (about
  2.4 GB; it differs between images, such as Spec II variants and car packs) and every IOP module in `IRX/`. The image is
  read once per version: the result is cached in memory and in `lan-disc-hash.json` beside `lan.json`, keyed by the
  image's path, size and modified time, so a restart does not read it again and no lobby poll ever reads the disc. The
  first time, the page says "Checking your game files…" while it reads;
- `gt4l_core::LAUNCHER_VERSION`;
- the identity settings and game patches below with their values.

**Owner decision (2026-12-06), the same for everyone:** every game patch and every mod switch and value that the
launcher passes to the game must match exactly between all players. A setting whose effect is unclear goes inside. The
lists live in one place in `lan.rs`; a unit test fails when a launcher setting is in neither list, so a new patch or mod
cannot be forgotten.

Inside the identity (must match):

| Key | Kind | Reason |
|---|---|---|
| game target | identity field | v2.00 and Spec II never play together (decision 0072) |
| `trigger_full_range` | setting | game patch (TASK-161): changes how the game reads throttle and brake input |
| `frame_rate` | setting | game patch (TASK-082, TASK-146): frame skipping changes how the game paces a race |
| `vsync` | setting | the present mode feeds the game's frame pacing; unclear, so inside |
| `check_vu_code` | setting | runs the interpreter beside the compiled VU code inside the game; unclear, so inside |
| `performance_report` | setting | adds measuring code to the game process; unclear, so inside |
| `camera_360` | game patch | 360-degree chase camera on the right stick (TASK-159): patches game code, transforms input |
| `fov_adjust` | game patch | field of view on R3 + D-pad (TASK-160): patches game code, reads game input |
| `force_480p` | game patch | the game's 480p mode (`GT4_FORCE_480P`): patches game code |
| `force_widescreen` | game patch | the game's own 16:9 switch (`GT4_FORCE_WIDESCREEN`): patches game code |
| mod switches and values | mod | every mod setting, when mods arrive (none exists in the launcher yet) |

The four game patches are not launcher settings today: the build has them always on (the launcher never sets
`GT4_CAMERA_360` or `GT4_FOV_ADJUST`, and it scrubs inherited `GT4_` variables), so they enter with the fixed value `on`.
The executable hash covers them as well; the entries keep the rule visible and become real values when a launcher switch
appears.

**Owner exception (2026-12-06):** the screen shape stays outside. Each player keeps their own screen shape; it changes
only the picture (the projection Width/Aspect values and the HUD layout), not physics or input. If the owner's two-PC
test shows a desync between different screen shapes, these go back inside:

| Key | Reason |
|---|---|
| `display_aspect` | the screen shape (from the chosen monitor and resolution) sets the projection Width/Aspect and HUD layout only |
| `aspect_fov_extra` | the hidden extra horizontal FOV factor (`GT4_ASPECT_FOV_EXTRA`) changes the picture only |

Outside the identity (never touch game code or game input):

| Setting | Reason |
|---|---|
| `controller` | which local controller is read; the button mapping and deadzones (controls file) stay local too |
| `language` | the launcher's own text |
| `update_channel` | launcher updates |
| `renderer` | renderer choice (GSdx or CoreGS 2.0) |
| `render_scale` | renderer quality (upscaling) |
| `coregs_sharpening` | renderer quality (sharpening) |
| `graphics_card` | which graphics card renders |
| `monitor` | window placement |
| `resolution` | window size |
| `fullscreen` | window mode |
| `performance_hud` | renderer overlay |
| `discord_rich_presence` | launcher status on Discord |
| texture packs, GS quality rows, `GT4_AUDIO_LATENCY_MS` | renderer quality and audio device latency, not settings rows |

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

## LAN play page (TASK-177)

Settings > **LAN play** (pt-BR "Jogo em rede"), a tab after Games, drawn by `ui/js/pages/lan.js` over the Tauri commands
of `src/lan.rs`. Keyboard, mouse and controller navigation work as on the other tabs (A enters, the D-pad walks the
rows, B returns to the tab list); text is typed in small dialogs, like Rename on the Saves page.

- **Network:** the adapter as an option selector (Automatic, which says "(Radmin VPN)" when Radmin is found, then every
  connected adapter with its address), the chosen address under it, and, when no Radmin VPN adapter is found, the hint
  "Install Radmin VPN and join the same network as your friends". Then **Your name** (1-24 characters, Change).
- **Play** (the list): **Host a lobby** (dialog: lobby name up to 32 characters, players 2-6; the first time only, the
  note that Windows may ask to allow GT4Recomp through the firewall), **Join by address** (any number of typed addresses,
  remembered, probed with the broadcasts), and **Lobbies on the network**: name, host, players, address, and Join. A lobby
  that does not match this launcher shows the plain reason (different game version, disc, launcher version, or "Full
  trigger range is Off for the host and On for you") and its Join is off; a full or started lobby says so.
- **Lobby:** the lobby name, the host's address (on the host) or the host's name, `n of max players`, each player with
  host/you tags and Ready / Not ready, the host's list of refused joins with their reason, and the buttons: I'm ready /
  Not ready, Start (host only, off with the reason until there are two players and everyone is ready), Leave lobby or
  Close lobby. The network and name rows are locked while in a lobby.
- **Start:** when every member acknowledged, each launcher has its `GameStartPlan` (written to the launcher log) and the
  page shows "Everyone is ready. Starting the race from the launcher is not available yet: the game side of LAN play is
  still being built. Nothing was started." with the other players and their addresses, and Back to the lobby list. No
  game is launched (TASK-175).
- **Messages:** the host closing the lobby, a refusal, a lost host or a start that failed appear as a notice; command
  errors are `lan:<code>` codes that the page shows as `lan.error.<code>` in the player's language.

Commands (each returns the view): `lan_state`, `lan_browse` (opens the list; async, because the identity hashes the game
program once), `lan_set_adapter {choice}`, `lan_set_name {name}`, `lan_add_address {address}`, `lan_host {name, slots}`
(async), `lan_join {key}` (the lobby's `address:port`), `lan_set_ready {ready}`, `lan_start`, `lan_leave`, `lan_stop`
(the tab was left: the list closes, a lobby stays open). A background thread polls the open endpoint every 50 ms (300 ms
when none is open) and emits `lan-state` with the view when it changed; commands only take a short lock.

View: `{adapters: [{id, name, address, radmin}], adapter_choice, adapter, adapters_failed, radmin_found, player_name,
lobby_name, max_players, max_players_limit, hosted_before, addresses, port, ready_to_play, notice, mode
("idle"|"browsing"|"joining"|"hosting"|"member"|"started"), lobbies: [{key, address, name, host_name, players,
max_players, phase, problem}], lobby: {name, host_name?, is_host, phase, max_players, local_slot, local_ready, players:
[{slot, name, ready, is_host, is_you}], start_blocker, refusals: [{name, reason}]}, plan}`. `problem` and `reason` are
the serialized `Incompatibility` and `RefusalReason`; `plan` is the `GameStartPlan`.

The page's choices (name, adapter, last lobby name and size, typed addresses, whether this launcher hosted before) live
in `lan.json` in the user config folder, beside the settings; a bad file falls back to the defaults (the default name is
"Player" and a number, so no personal name goes on the network until the player picks one).

Tests: `cargo test -p gt4l-tauri lan::` (17 tests, loopback): the identity list covers every setting, identity values,
the disc hash over `GT4.VOL` and the IOP modules with its cache, a different game-data hash refused (by the list and by
the host),
address parsing, preferences round trip and repair, adapter choice with and without Radmin, name and lobby validation,
no adapter, host/join/ready/start down to matching plans, an incompatible lobby with its reason, the host's refusal list,
the host closing the lobby, leaving the tab, and a busy port. `ui/dev/focus-check.html?lang=en-US|pt-BR` walks the page on
the mock (`ui/dev/mock-data.js`, `?lan=noradmin|empty|noadapter|notready|member`).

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
- **Windows Firewall** may ask to allow GT4Recomp on first host; an unanswered prompt blocks incoming lobby traffic. The
  page shows a note before the first host (TASK-177); the real prompt is still to be seen in an owner test.

## Tests

`cargo test -p gt4l-lan` (Windows, loopback): 13 unit tests (adapter mask/broadcast, Radmin detection, choice, the real
adapter list includes loopback; identity order and messages; exact wire format, hostile input, field limits, largest
messages fit) and 12 integration tests with up to four endpoints in one process: direct discovery with compatibility and
expiry, broadcast discovery, three players ready and start with matching plans, refusal on a mismatched executable hash,
refusal on target/data/launcher/setting/name/stale lobby, full lobby and leave, member timeout and removal notice,
host silence and host close, unreachable host, start failure without an acknowledgement, protocol version mismatch both
ways, hostile and spoofed packets ignored without reply.
