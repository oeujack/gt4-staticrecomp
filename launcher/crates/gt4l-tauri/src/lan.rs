//! The LAN play page (TASK-177): the Tauri command layer over the `gt4l-lan` crate (TASK-176).
//!
//! - [`LanController`] owns the one lobby endpoint this launcher has at a time (a browser, a hosted lobby or a joined
//!   lobby) and turns it into the page's view. It knows nothing about Tauri, so the tests drive it on loopback.
//! - The `lan_*` commands wrap it; a background thread ([`spawn_poller`]) polls the endpoint every 50 ms while one is
//!   open and sends the view to the page as the `lan-state` event when it changed. No command waits on the network.
//! - [`IDENTITY_SETTINGS`] and [`IDENTITY_GAME_PATCHES`] are the one list of what must match between players (owner
//!   decision, 2026-12-06: every game patch and mod switch and value the launcher passes to the game must match exactly);
//!   [`OUTSIDE_IDENTITY`] holds only what never touches game code or game input.
//!
//! The start stops at the [`GameStartPlan`]: TASK-175 will launch the game with it. Errors returned to the page are
//! stable codes (`lan:<code>`) that the page turns into text in the player's language (`lan.error.<code>`).

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};

use gt4l_core::settings::Settings;
use gt4l_lan::adapter::{list_adapters, radmin_adapter};
use gt4l_lan::{
    Adapter, AdapterChoice, BuildIdentity, ClientEvent, CloseReason, GameStartPlan, GameTarget, HostEvent, LobbyBrowser,
    LobbyClient, LobbyConfig, LobbyHost, LobbyPhase, RadminMatch, RefusalReason, StartError, MAX_PLAYERS,
};

// ---------------------------------------------------------------------------------------------------------------------
// Identity

/// Launcher settings that are part of the LAN identity: every player in a lobby must have the same value, or the host
/// refuses the join. Owner decision (2026-12-06), the same for everyone: every game patch and every mod switch and value
/// that the launcher passes to the game must match exactly between all players; a setting whose effect is unclear is
/// inside. Each entry with its reason:
pub const IDENTITY_SETTINGS: &[(&str, &str)] = &[
    ("trigger_full_range", "game patch (TASK-161): changes how the game reads throttle and brake input"),
    ("frame_rate", "game patch (TASK-082, TASK-146): frame skipping changes how the game paces a race"),
    ("vsync", "present mode feeds the game's frame pacing; unclear, so inside"),
    ("check_vu_code", "runs the interpreter beside the compiled VU code inside the game; unclear, so inside"),
    ("performance_report", "adds measuring code to the game process; unclear, so inside"),
];

/// Game patches the launcher passes to the game that are not settings rows: the build has them always on (no launcher
/// switch exists today). They are listed in the identity with their fixed value; the executable hash covers them too.
/// Each key with its reason:
pub const IDENTITY_GAME_PATCHES: &[(&str, &str)] = &[
    ("camera_360", "360-degree chase camera on the right stick (TASK-159): patches game code, transforms input"),
    ("fov_adjust", "field of view on R3 + D-pad (TASK-160): patches game code, reads game input"),
    ("force_480p", "the game's 480p mode (GT4_FORCE_480P): patches game code"),
    ("force_widescreen", "the game's own 16:9 switch (GT4_FORCE_WIDESCREEN): patches game code"),
];

/// Game patch values that stay outside the identity by an explicit owner exception (2026-12-06): each player keeps their
/// own screen shape; it changes only the picture (projection Width/Aspect and the HUD layout), not physics or input. If the
/// owner's two-PC test shows a desync between different screen shapes, they go back inside.
pub const OUTSIDE_GAME_PATCHES: &[(&str, &str)] = &[
    ("display_aspect", "owner exception: the screen shape sets the projection Width/Aspect and HUD layout only"),
    ("aspect_fov_extra", "owner exception: the hidden extra horizontal FOV factor changes the picture only"),
];

/// Launcher settings that never touch game code or game input, with the reason. Anything a mod adds goes inside.
pub const OUTSIDE_IDENTITY: &[(&str, &str)] = &[
    ("controller", "which local controller is read; button mapping and deadzones stay local"),
    ("language", "the launcher's own text"),
    ("update_channel", "launcher updates"),
    ("renderer", "renderer choice (GSdx or CoreGS 2.0)"),
    ("render_scale", "renderer quality (upscaling)"),
    ("coregs_sharpening", "renderer quality (sharpening)"),
    ("graphics_card", "which graphics card renders"),
    ("monitor", "window placement"),
    ("resolution", "window size"),
    ("fullscreen", "window mode"),
    ("performance_hud", "renderer overlay"),
    ("discord_rich_presence", "launcher status on Discord"),
];

/// The identity settings of this launcher with their current values.
pub fn identity_settings(settings: &Settings) -> BTreeMap<String, String> {
    IDENTITY_SETTINGS.iter().map(|(id, _)| (id.to_string(), settings.get(id).to_string())).collect()
}

/// The fixed game patch values of [`IDENTITY_GAME_PATCHES`], as the launcher passes them (it never sets GT4_CAMERA_360
/// or GT4_FOV_ADJUST and scrubs inherited GT4_ variables, so both are on).
pub fn game_patch_values() -> BTreeMap<String, String> {
    IDENTITY_GAME_PATCHES.iter().map(|(key, _)| (key.to_string(), "on".to_string())).collect()
}

/// The whole simulation map of the identity: the settings and the game patch values.
pub fn identity_values(settings: &Settings) -> BTreeMap<String, String> {
    let mut values = identity_settings(settings);
    values.extend(game_patch_values());
    values
}

/// The game target of a launcher game.
pub fn target_of(game: &gt4l_core::games::Game) -> GameTarget {
    if game.id == gt4l_core::games::SPEC2.id {
        GameTarget::Spec2
    } else {
        GameTarget::Gt4V200
    }
}

/// The SHA-256 of the game's code from the setup receipt: `CORE.GT4` for Gran Turismo 4, the disc's own executable for
/// Spec II, else the prepared ELF.
pub fn game_data_hash(receipt: &gt4l_disc::setup::Receipt) -> String {
    let hash = if !receipt.core.sha256.is_empty() {
        receipt.core.sha256.clone()
    } else if let Some(original) = receipt.original.as_ref().filter(|original| !original.sha256.is_empty()) {
        original.sha256.clone()
    } else {
        receipt.elf.sha256.clone()
    };
    hash.to_ascii_lowercase()
}

/// The disc files hashed for the identity besides the code: `GT4.VOL` (the game data, about 2.4 GB; it differs between
/// images such as Spec II variants and car packs) and every IOP module in `IRX` (small). Name (as on the disc) -> SHA-256;
/// a missing `GT4.VOL` is recorded as `absent`.
pub fn disc_content_hashes(image: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut iso = gt4l_disc::iso::Iso::open(image).map_err(|_| error_code("game_not_ready"))?;
    let mut hashes = BTreeMap::new();
    let volume = match iso.find("GT4.VOL;1") {
        Ok(entry) => iso.sha256(&entry).map_err(|_| error_code("game_not_ready"))?,
        Err(_) => "absent".to_string(),
    };
    hashes.insert("GT4.VOL".to_string(), volume);
    if let Ok(entries) = iso.list("IRX") {
        for entry in entries.iter().filter(|entry| entry.name.to_ascii_uppercase().contains(".IRX")) {
            let hash = iso.sha256(entry).map_err(|_| error_code("game_not_ready"))?;
            let name = entry.name.split(';').next().unwrap_or(&entry.name).to_ascii_uppercase();
            hashes.insert(format!("IRX/{name}"), hash);
        }
    }
    Ok(hashes)
}

/// The identity's game-data hash: one SHA-256 over the code hash and every disc file hash, in name order.
pub fn combined_data_hash(code_hash: &str, disc: &BTreeMap<String, String>) -> String {
    let mut text = format!("code={code_hash}\n");
    for (name, hash) in disc {
        text.push_str(&format!("{name}={hash}\n"));
    }
    gt4l_core::gs_release::sha256_hex(text.as_bytes()).to_ascii_lowercase()
}

/// The cache of [`disc_content_hashes`], one record per image, keyed by path, size and modified time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscHashRecord {
    pub path: String,
    pub size_bytes: u64,
    pub modified_unix_nanos: u64,
    pub hashes: BTreeMap<String, String>,
}

/// The file beside `lan.json` that keeps the last disc hash, so a restart does not read 2.4 GB again.
pub const DISC_HASH_FILE: &str = "lan-disc-hash.json";

static DISC_HASH: Mutex<Option<DiscHashRecord>> = Mutex::new(None);

fn disc_key(image: &Path) -> Result<(String, u64, u64), String> {
    let metadata = std::fs::metadata(image).map_err(|_| error_code("game_not_ready"))?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0);
    Ok((image.display().to_string(), metadata.len(), modified))
}

/// [`disc_content_hashes`] once per image version: from memory, else from `cache_file`, else read from the image (and
/// stored in both). Called only when the identity is built (opening the list or hosting), never on a lobby poll.
pub fn cached_disc_hashes(image: &Path, cache_file: Option<&Path>) -> Result<BTreeMap<String, String>, String> {
    let (path, size_bytes, modified_unix_nanos) = disc_key(image)?;
    let matches = |record: &DiscHashRecord| {
        record.path == path && record.size_bytes == size_bytes && record.modified_unix_nanos == modified_unix_nanos
    };
    let mut memory = DISC_HASH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(record) = memory.as_ref().filter(|record| matches(record)) {
        return Ok(record.hashes.clone());
    }
    if let Some(file) = cache_file {
        let stored: Option<DiscHashRecord> = std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if let Some(record) = stored.filter(|record| matches(record)) {
            let hashes = record.hashes.clone();
            *memory = Some(record);
            return Ok(hashes);
        }
    }
    let hashes = disc_content_hashes(image)?;
    let record = DiscHashRecord { path, size_bytes, modified_unix_nanos, hashes: hashes.clone() };
    if let Some(file) = cache_file {
        if let Ok(bytes) = serde_json::to_vec_pretty(&record) {
            let _ = std::fs::write(file, bytes);
        }
    }
    *memory = Some(record);
    Ok(hashes)
}

/// The last executable hash: (path, size, modified time, SHA-256). Hashing the game program takes a moment, so it is
/// done once per file version.
type HashedFile = (PathBuf, u64, Option<SystemTime>, String);
static EXECUTABLE_HASH: Mutex<Option<HashedFile>> = Mutex::new(None);

fn executable_hash(path: &Path) -> Result<String, String> {
    let metadata = std::fs::metadata(path).map_err(|_| error_code("program_missing"))?;
    let modified = metadata.modified().ok();
    let mut cache = EXECUTABLE_HASH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((cached_path, size, time, hash)) = cache.as_ref() {
        if cached_path == path && *size == metadata.len() && *time == modified {
            return Ok(hash.clone());
        }
    }
    let bytes = std::fs::read(path).map_err(|_| error_code("program_missing"))?;
    let hash = gt4l_core::gs_release::sha256_hex(&bytes).to_ascii_lowercase();
    *cache = Some((path.to_path_buf(), metadata.len(), modified, hash.clone()));
    Ok(hash)
}

/// This launcher's identity for the selected game. Fails with `lan:game_not_ready` when the game is not set up.
fn identity_from_state(shared: &crate::state::Shared) -> Result<BuildIdentity, String> {
    use gt4l_disc::setup::Installed;
    let state = crate::state::lock(shared);
    let game = state.selected;
    let receipt = gt4l_disc::setup::read_receipt(&state.game_dirs(game).prepared()).ok_or_else(|| error_code("game_not_ready"))?;
    let game_dir =
        gt4l_core::paths::game_directory(&crate::commands::program_directory(), state.config.dev_game_dir.as_deref());
    let executable = gt4l_core::launch::game_program(game, &game_dir);
    let settings = state.config.settings.clone();
    let image = match state.installed() {
        Installed::Ready { image, .. } => image,
        _ => return Err(error_code("game_not_ready")),
    };
    let cache_file = state.user_dirs.config_dir().join(DISC_HASH_FILE);
    drop(state);
    let simulation = identity_values(&settings);
    // GT4.VOL is read once per image version (a few seconds for 2.4 GB), then cached.
    let disc = cached_disc_hashes(&image, Some(&cache_file))?;
    Ok(BuildIdentity {
        target: target_of(game),
        executable_sha256: executable_hash(&executable)?,
        game_data_sha256: combined_data_hash(&game_data_hash(&receipt), &disc),
        launcher_version: gt4l_core::LAUNCHER_VERSION.to_string(),
        simulation,
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// Preferences

/// The page's remembered choices, in `lan.json` in the user config folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LanPrefs {
    pub player_name: String,
    /// `auto` or an adapter id ([`AdapterChoice::as_setting`]).
    pub adapter: String,
    pub lobby_name: String,
    pub max_players: u8,
    /// Host addresses typed by the player, newest first.
    pub addresses: Vec<String>,
    /// Set after the first lobby this launcher hosted (the firewall note shows until then).
    pub hosted_before: bool,
}

/// Most typed addresses remembered.
pub const MAX_REMEMBERED_ADDRESSES: usize = 8;

impl Default for LanPrefs {
    fn default() -> Self {
        // A neutral default name; the player changes it on the page. A number keeps two new launchers from clashing.
        let number = std::collections::hash_map::RandomState::new().build_hasher().finish() % 900 + 100;
        LanPrefs {
            player_name: format!("Player {number}"),
            adapter: AdapterChoice::AUTO.to_string(),
            lobby_name: String::new(),
            max_players: MAX_PLAYERS,
            addresses: Vec::new(),
            hosted_before: false,
        }
    }
}

pub const PREFS_FILE: &str = "lan.json";

impl LanPrefs {
    /// Reads the file; a missing or unreadable file gives the defaults (a bad name is replaced).
    pub fn load(path: &Path) -> LanPrefs {
        let mut prefs: LanPrefs =
            std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        if gt4l_lan::wire::validate_player_name(&prefs.player_name).is_err() {
            prefs.player_name = LanPrefs::default().player_name;
        }
        prefs.max_players = prefs.max_players.clamp(2, MAX_PLAYERS);
        prefs.addresses.retain(|text| parse_address(text).is_some());
        prefs.addresses.truncate(MAX_REMEMBERED_ADDRESSES);
        prefs
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)
    }
}

/// `26.1.2.3` or `26.1.2.3:10040`. Only unicast addresses (a lobby host).
pub fn parse_address(text: &str) -> Option<SocketAddrV4> {
    let text = text.trim();
    let address = match text.parse::<SocketAddrV4>() {
        Ok(address) => address,
        Err(_) => SocketAddrV4::new(text.parse::<Ipv4Addr>().ok()?, 0),
    };
    let ip = address.ip();
    if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
        return None;
    }
    Some(address)
}

fn error_code(code: &str) -> String {
    format!("lan:{code}")
}

// ---------------------------------------------------------------------------------------------------------------------
// Controller

/// Most join refusals the host keeps on screen.
const MAX_REFUSALS: usize = 5;

enum Mode {
    /// No endpoint (the page is closed, or no adapter or identity).
    Idle,
    Browsing { browser: LobbyBrowser },
    Hosting { host: LobbyHost, lobby_name: String, plan: Option<GameStartPlan> },
    Joined { client: LobbyClient, lobby_name: String, host_name: String, plan: Option<GameStartPlan> },
}

/// What one `poll` did: whether the view may have changed, and lines for the launcher log.
#[derive(Debug, Default)]
pub struct PollOutcome {
    pub changed: bool,
    pub log: Vec<String>,
}

/// The LAN page's state: the adapter list and choice, the player's name, and the one lobby endpoint.
pub struct LanController {
    config: LobbyConfig,
    prefs: LanPrefs,
    prefs_path: Option<PathBuf>,
    adapters: Vec<Adapter>,
    adapters_failed: bool,
    identity: Option<BuildIdentity>,
    mode: Mode,
    /// Host only: the last join refusals (name and reason).
    refusals: Vec<(String, RefusalReason)>,
    /// A one-time message for the page (why the lobby closed, a start that failed); cleared by the next action.
    notice: Option<Value>,
}

fn adapter_json(adapter: &Adapter) -> Value {
    json!({
        "id": adapter.id,
        "name": adapter.friendly_name,
        "address": adapter.address.to_string(),
        "radmin": adapter.radmin_match() != RadminMatch::No,
    })
}

fn phase_text(phase: LobbyPhase) -> &'static str {
    match phase {
        LobbyPhase::Open => "open",
        LobbyPhase::Full => "full",
        LobbyPhase::Starting => "starting",
        LobbyPhase::Started => "started",
    }
}

fn close_reason_json(reason: &CloseReason) -> Value {
    match reason {
        CloseReason::Refused(refusal) => json!({ "kind": "refused", "refusal": refusal }),
        CloseReason::ProtocolMismatch { host_version } => json!({ "kind": "protocol_mismatch", "version": host_version }),
        CloseReason::HostUnreachable => json!({ "kind": "host_unreachable" }),
        CloseReason::HostTimedOut => json!({ "kind": "host_timed_out" }),
        CloseReason::HostClosed => json!({ "kind": "host_closed" }),
        CloseReason::RemovedByHost => json!({ "kind": "removed" }),
        CloseReason::Left => json!({ "kind": "left" }),
    }
}

fn io_code(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::AddrInUse => error_code("port_busy"),
        io::ErrorKind::AddrNotAvailable => error_code("adapter_gone"),
        io::ErrorKind::InvalidInput => error_code("invalid"),
        _ => error_code("network"),
    }
}

impl LanController {
    pub fn new(config: LobbyConfig, prefs: LanPrefs, prefs_path: Option<PathBuf>) -> LanController {
        LanController {
            config,
            prefs,
            prefs_path,
            adapters: Vec::new(),
            adapters_failed: false,
            identity: None,
            mode: Mode::Idle,
            refusals: Vec::new(),
            notice: None,
        }
    }

    pub fn prefs(&self) -> &LanPrefs {
        &self.prefs
    }

    fn save_prefs(&self) {
        if let Some(path) = &self.prefs_path {
            let _ = self.prefs.save(path);
        }
    }

    /// Replaces the adapter list (the system list, or a fixed one in tests).
    pub fn set_adapters(&mut self, adapters: io::Result<Vec<Adapter>>) {
        match adapters {
            Ok(list) => {
                self.adapters = list;
                self.adapters_failed = false;
            }
            Err(_) => {
                self.adapters.clear();
                self.adapters_failed = true;
            }
        }
    }

    /// The adapters the player can pick: connected, IPv4, not link-local. Loopback is offered last (several launchers
    /// on one PC).
    fn usable_adapters(&self) -> Vec<&Adapter> {
        let mut list: Vec<&Adapter> = self.adapters.iter().filter(|a| a.is_up && !a.address.is_link_local()).collect();
        list.sort_by_key(|a| a.kind == gt4l_lan::AdapterKind::Loopback);
        list
    }

    pub fn chosen_adapter(&self) -> Option<Adapter> {
        AdapterChoice::from_setting(&self.prefs.adapter).resolve(&self.adapters).cloned()
    }

    fn in_lobby(&self) -> bool {
        matches!(self.mode, Mode::Hosting { .. } | Mode::Joined { .. })
    }

    /// True while an endpoint is open (the poller then polls often).
    pub fn is_active(&self) -> bool {
        !matches!(self.mode, Mode::Idle)
    }

    pub fn set_adapter(&mut self, choice: &str) -> Result<(), String> {
        if self.in_lobby() {
            return Err(error_code("busy"));
        }
        let choice = AdapterChoice::from_setting(choice);
        if let AdapterChoice::Id(id) = &choice {
            if !self.adapters.iter().any(|a| &a.id == id) {
                return Err(error_code("adapter_gone"));
            }
        }
        self.prefs.adapter = choice.as_setting().to_string();
        self.save_prefs();
        self.notice = None;
        if matches!(self.mode, Mode::Browsing { .. }) {
            self.mode = Mode::Idle;
            if let Some(identity) = self.identity.clone() {
                // A failure here leaves the page idle with the reason shown by `view` (no adapter).
                let _ = self.browse(identity);
            }
        }
        Ok(())
    }

    pub fn set_name(&mut self, name: &str) -> Result<(), String> {
        if self.in_lobby() {
            return Err(error_code("busy"));
        }
        let name = name.trim();
        gt4l_lan::wire::validate_player_name(name).map_err(|_| error_code("bad_name"))?;
        self.prefs.player_name = name.to_string();
        self.save_prefs();
        Ok(())
    }

    /// Opens the lobby browser on the chosen adapter (again, when one is open). Does nothing in a lobby.
    pub fn browse(&mut self, identity: BuildIdentity) -> Result<(), String> {
        self.identity = Some(identity.clone());
        if self.in_lobby() {
            return Ok(());
        }
        self.mode = Mode::Idle;
        let adapter = self.chosen_adapter().ok_or_else(|| error_code("no_adapter"))?;
        let mut browser = LobbyBrowser::open(self.config.clone(), &adapter, identity, true).map_err(|e| io_code(&e))?;
        for text in &self.prefs.addresses {
            if let Some(address) = parse_address(text) {
                browser.add_direct(address);
            }
        }
        self.mode = Mode::Browsing { browser };
        Ok(())
    }

    /// Closes the browser (the page was left). A lobby stays open.
    pub fn stop_browsing(&mut self) {
        if matches!(self.mode, Mode::Browsing { .. }) {
            self.mode = Mode::Idle;
        }
    }

    /// Adds a host address typed by the player: it is probed with the broadcasts and remembered.
    pub fn add_address(&mut self, text: &str) -> Result<(), String> {
        let address = parse_address(text).ok_or_else(|| error_code("bad_address"))?;
        let Mode::Browsing { browser } = &mut self.mode else {
            return Err(error_code("not_browsing"));
        };
        browser.add_direct(address);
        let stored = if address.port() == 0 { address.ip().to_string() } else { address.to_string() };
        self.prefs.addresses.retain(|known| known != &stored);
        self.prefs.addresses.insert(0, stored);
        self.prefs.addresses.truncate(MAX_REMEMBERED_ADDRESSES);
        self.save_prefs();
        Ok(())
    }

    /// Opens a lobby on the chosen adapter. The browser closes; this launcher is slot 0.
    pub fn host(&mut self, identity: BuildIdentity, lobby_name: &str, max_players: u8) -> Result<(), String> {
        if self.in_lobby() {
            return Err(error_code("busy"));
        }
        let lobby_name = lobby_name.trim();
        gt4l_lan::wire::validate_lobby_name(lobby_name).map_err(|_| error_code("bad_lobby_name"))?;
        if !(2..=MAX_PLAYERS).contains(&max_players) {
            return Err(error_code("invalid"));
        }
        let adapter = self.chosen_adapter().ok_or_else(|| error_code("no_adapter"))?;
        self.identity = Some(identity.clone());
        // The browser's socket is closed first, so nothing else of ours listens while the lobby opens.
        self.mode = Mode::Idle;
        let host = match LobbyHost::open(
            self.config.clone(),
            &adapter,
            lobby_name,
            &self.prefs.player_name,
            identity.clone(),
            max_players,
            BTreeMap::new(),
        ) {
            Ok(host) => host,
            Err(error) => {
                let _ = self.browse(identity);
                return Err(io_code(&error));
            }
        };
        self.prefs.lobby_name = lobby_name.to_string();
        self.prefs.max_players = max_players;
        self.prefs.hosted_before = true;
        self.save_prefs();
        self.refusals.clear();
        self.notice = None;
        self.mode = Mode::Hosting { host, lobby_name: lobby_name.to_string(), plan: None };
        Ok(())
    }

    /// Joins a lobby from the browser list, by its `address:port` key.
    pub fn join(&mut self, key: &str) -> Result<(), String> {
        let Mode::Browsing { browser } = &self.mode else {
            return Err(error_code("not_browsing"));
        };
        let found = browser
            .lobbies()
            .into_iter()
            .find(|lobby| lobby.address.to_string() == key)
            .cloned()
            .ok_or_else(|| error_code("lobby_gone"))?;
        if found.compatibility.is_err() {
            return Err(error_code("incompatible"));
        }
        let identity = self.identity.clone().ok_or_else(|| error_code("game_not_ready"))?;
        let adapter = self.chosen_adapter().ok_or_else(|| error_code("no_adapter"))?;
        let client = LobbyClient::join_found(self.config.clone(), &adapter, &found, &self.prefs.player_name, identity)
            .map_err(|e| io_code(&e))?;
        self.notice = None;
        self.mode = Mode::Joined {
            client,
            lobby_name: found.summary.name.clone(),
            host_name: found.summary.host_name.clone(),
            plan: None,
        };
        Ok(())
    }

    pub fn set_ready(&mut self, ready: bool) -> Result<(), String> {
        match &mut self.mode {
            Mode::Hosting { host, plan: None, .. } => host.set_ready(ready),
            Mode::Joined { client, plan: None, .. } if client.slot().is_some() => client.set_ready(ready),
            _ => return Err(error_code("not_in_lobby")),
        }
        Ok(())
    }

    /// Host only: asks every member to start. The plan arrives through `poll` once everyone acknowledged.
    pub fn start(&mut self) -> Result<(), String> {
        let Mode::Hosting { host, .. } = &mut self.mode else {
            return Err(error_code("not_host"));
        };
        self.notice = None;
        host.start().map_err(|error| match error {
            StartError::NotOpen => error_code("not_open"),
            StartError::NotEnoughPlayers => error_code("not_enough_players"),
            StartError::NotReady { .. } => error_code("not_ready"),
        })
    }

    /// Leaves or closes the lobby and goes back to the list.
    pub fn leave(&mut self) {
        match std::mem::replace(&mut self.mode, Mode::Idle) {
            Mode::Hosting { mut host, .. } => host.close(),
            Mode::Joined { mut client, .. } => {
                let _ = client.leave();
            }
            Mode::Browsing { browser } => self.mode = Mode::Browsing { browser },
            Mode::Idle => {}
        }
        self.refusals.clear();
        if !matches!(self.mode, Mode::Browsing { .. }) {
            if let Some(identity) = self.identity.clone() {
                let _ = self.browse(identity);
            }
        }
    }

    /// Reads the network and runs the timers. Called by the poller every 50 ms while an endpoint is open.
    pub fn poll(&mut self) -> PollOutcome {
        let mut outcome = PollOutcome::default();
        let mut back_to_list = false;
        match &mut self.mode {
            Mode::Idle => {}
            Mode::Browsing { browser } => {
                outcome.changed = !browser.poll().is_empty();
            }
            Mode::Hosting { host, plan, .. } => {
                for event in host.poll() {
                    outcome.changed = true;
                    match event {
                        HostEvent::JoinRefused { address, player_name, reason } => {
                            outcome.log.push(format!("LAN: refused {player_name} from {address}: {reason}"));
                            self.refusals.insert(0, (player_name, reason));
                            self.refusals.truncate(MAX_REFUSALS);
                        }
                        HostEvent::PlayerJoined { slot, name, address } => {
                            outcome.log.push(format!("LAN: {name} joined slot {slot} from {address}"));
                        }
                        HostEvent::PlayerLeft { slot, name, reason } => {
                            outcome.log.push(format!("LAN: {name} left slot {slot} ({reason:?})"));
                        }
                        HostEvent::Started(start_plan) => {
                            outcome.log.push(format!(
                                "LAN: lobby started (start {}); game start not available yet (TASK-175): {}",
                                start_plan.start_id,
                                serde_json::to_string(&start_plan).unwrap_or_default()
                            ));
                            *plan = Some(start_plan);
                        }
                        HostEvent::StartFailed { missing_slots } => {
                            outcome.log.push(format!("LAN: start failed, no answer from slots {missing_slots:?}"));
                            self.notice = Some(json!({ "kind": "start_failed" }));
                        }
                        HostEvent::ReadyChanged { .. } | HostEvent::ProtocolMismatch { .. } => {}
                    }
                }
            }
            Mode::Joined { client, plan, .. } => {
                for event in client.poll() {
                    outcome.changed = true;
                    match event {
                        ClientEvent::Started(start_plan) => {
                            outcome.log.push(format!(
                                "LAN: lobby started (start {}); game start not available yet (TASK-175): {}",
                                start_plan.start_id,
                                serde_json::to_string(&start_plan).unwrap_or_default()
                            ));
                            *plan = Some(start_plan);
                        }
                        ClientEvent::Closed(reason) => {
                            outcome.log.push(format!("LAN: left the lobby: {reason:?}"));
                            if reason != CloseReason::Left {
                                self.notice = Some(json!({ "kind": "closed", "reason": close_reason_json(&reason) }));
                            }
                            back_to_list = true;
                        }
                        ClientEvent::Joined { .. } | ClientEvent::StateChanged(_) => {}
                    }
                }
            }
        }
        if back_to_list {
            self.mode = Mode::Idle;
            if let Some(identity) = self.identity.clone() {
                let _ = self.browse(identity);
            }
        }
        outcome
    }

    /// The page's view: everything it draws. Shape documented in `docs/LAN-LOBBY.md` (LAN play page).
    pub fn view(&self) -> Value {
        let chosen = self.chosen_adapter();
        let radmin_found = radmin_adapter(&self.adapters).is_some();
        let adapters: Vec<Value> = self.usable_adapters().into_iter().map(adapter_json).collect();
        let mut view = json!({
            "adapters": adapters,
            "adapter_choice": self.prefs.adapter,
            "adapter": chosen.as_ref().map(adapter_json),
            "adapters_failed": self.adapters_failed,
            "radmin_found": radmin_found,
            "player_name": self.prefs.player_name,
            "lobby_name": self.prefs.lobby_name,
            "max_players": self.prefs.max_players,
            "max_players_limit": MAX_PLAYERS,
            "hosted_before": self.prefs.hosted_before,
            "addresses": self.prefs.addresses,
            "port": self.config.port,
            "ready_to_play": self.identity.is_some(),
            "notice": self.notice.clone(),
            "mode": "idle",
            "lobbies": [],
            "lobby": null,
            "plan": null,
        });
        match &self.mode {
            Mode::Idle => {}
            Mode::Browsing { browser } => {
                let mut lobbies: Vec<Value> = browser
                    .lobbies()
                    .into_iter()
                    .map(|lobby| {
                        json!({
                            "key": lobby.address.to_string(),
                            "address": lobby.address.ip().to_string(),
                            "name": lobby.summary.name,
                            "host_name": lobby.summary.host_name,
                            "players": lobby.summary.players,
                            "max_players": lobby.summary.max_players,
                            "phase": phase_text(lobby.summary.phase),
                            "problem": lobby.compatibility.as_ref().err(),
                        })
                    })
                    .collect();
                lobbies.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                view["mode"] = json!("browsing");
                view["lobbies"] = json!(lobbies);
            }
            Mode::Hosting { host, lobby_name, plan } => {
                let players = host.players();
                let not_ready: Vec<u8> = players.iter().filter(|p| !p.ready).map(|p| p.slot).collect();
                let blocker = if players.len() < 2 {
                    Some("not_enough_players")
                } else if !not_ready.is_empty() {
                    Some("not_ready")
                } else {
                    None
                };
                view["mode"] = json!(if plan.is_some() { "started" } else { "hosting" });
                view["lobby"] = json!({
                    "name": lobby_name,
                    "is_host": true,
                    "phase": phase_text(host.phase()),
                    "max_players": self.prefs.max_players,
                    "local_slot": 0,
                    "local_ready": players.first().is_some_and(|p| p.ready),
                    "players": players.iter().map(|p| json!({
                        "slot": p.slot, "name": p.name, "ready": p.ready, "is_host": p.slot == 0, "is_you": p.slot == 0,
                    })).collect::<Vec<Value>>(),
                    "start_blocker": blocker,
                    "refusals": self.refusals.iter().map(|(name, reason)| json!({ "name": name, "reason": reason })).collect::<Vec<Value>>(),
                });
                view["plan"] = json!(plan);
            }
            Mode::Joined { client, lobby_name, host_name, plan } => {
                let lobby_view = client.view();
                let local_slot = client.slot();
                view["mode"] = json!(if plan.is_some() {
                    "started"
                } else if lobby_view.is_some() {
                    "member"
                } else {
                    "joining"
                });
                let players: Vec<Value> = lobby_view
                    .map(|v| {
                        v.players
                            .iter()
                            .map(|p| json!({
                                "slot": p.slot, "name": p.name, "ready": p.ready, "is_host": p.slot == 0,
                                "is_you": Some(p.slot) == local_slot,
                            }))
                            .collect()
                    })
                    .unwrap_or_default();
                let local_ready = lobby_view
                    .and_then(|v| v.players.iter().find(|p| Some(p.slot) == local_slot))
                    .is_some_and(|p| p.ready);
                view["lobby"] = json!({
                    "name": lobby_name,
                    "host_name": host_name,
                    "is_host": false,
                    "phase": lobby_view.map(|v| phase_text(v.phase)).unwrap_or("open"),
                    "max_players": lobby_view.map(|v| v.max_players).unwrap_or(0),
                    "local_slot": local_slot,
                    "local_ready": local_ready,
                    "players": players,
                    "start_blocker": null,
                    "refusals": [],
                });
                view["plan"] = json!(plan);
            }
        }
        view
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Tauri commands

/// The controller shared by the commands and the poller.
pub type SharedLan = Arc<Mutex<LanController>>;

pub fn lock_lan(lan: &SharedLan) -> MutexGuard<'_, LanController> {
    lan.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The controller of this launcher, with the preferences of the user config folder.
pub fn new_shared(config_dir: &Path) -> SharedLan {
    let path = config_dir.join(PREFS_FILE);
    Arc::new(Mutex::new(LanController::new(LobbyConfig::default(), LanPrefs::load(&path), Some(path))))
}

/// Polls the controller every 50 ms while an endpoint is open (every 300 ms otherwise) and sends `lan-state` to the
/// page when the view changed. Runs for the whole session on its own thread.
pub fn spawn_poller(app: AppHandle, lan: SharedLan, dirs: gt4l_core::paths::DataDirs) {
    std::thread::spawn(move || {
        let mut last = Value::Null;
        loop {
            let (active, view, log) = {
                let mut controller = lock_lan(&lan);
                let outcome = controller.poll();
                (controller.is_active(), controller.view(), outcome.log)
            };
            for line in &log {
                crate::state::log(&dirs, line);
            }
            if view != last {
                let _ = app.emit("lan-state", &view);
                last = view;
            }
            std::thread::sleep(Duration::from_millis(if active { 50 } else { 300 }));
        }
    });
}

fn refresh_adapters(controller: &mut LanController) {
    controller.set_adapters(list_adapters());
}

/// The view, after reading the adapters again.
#[tauri::command]
pub fn lan_state(lan: State<'_, SharedLan>) -> Value {
    let mut controller = lock_lan(&lan);
    refresh_adapters(&mut controller);
    controller.view()
}

#[tauri::command]
pub fn lan_set_adapter(choice: String, lan: State<'_, SharedLan>) -> Result<Value, String> {
    let mut controller = lock_lan(&lan);
    refresh_adapters(&mut controller);
    controller.set_adapter(&choice)?;
    Ok(controller.view())
}

#[tauri::command]
pub fn lan_set_name(name: String, lan: State<'_, SharedLan>) -> Result<Value, String> {
    let mut controller = lock_lan(&lan);
    controller.set_name(&name)?;
    Ok(controller.view())
}

/// Opens the lobby list. Async: the identity hashes the game program once (a moment), off the page's thread.
#[tauri::command]
pub async fn lan_browse(shared: State<'_, crate::state::Shared>, lan: State<'_, SharedLan>) -> Result<Value, String> {
    let identity = identity_from_state(shared.inner());
    let mut controller = lock_lan(&lan);
    refresh_adapters(&mut controller);
    controller.browse(identity?)?;
    Ok(controller.view())
}

#[tauri::command]
pub fn lan_add_address(address: String, lan: State<'_, SharedLan>) -> Result<Value, String> {
    let mut controller = lock_lan(&lan);
    controller.add_address(&address)?;
    Ok(controller.view())
}

#[tauri::command]
pub async fn lan_host(
    name: String,
    slots: u8,
    shared: State<'_, crate::state::Shared>,
    lan: State<'_, SharedLan>,
) -> Result<Value, String> {
    let identity = identity_from_state(shared.inner())?;
    let mut controller = lock_lan(&lan);
    refresh_adapters(&mut controller);
    controller.host(identity, &name, slots)?;
    Ok(controller.view())
}

#[tauri::command]
pub fn lan_join(key: String, lan: State<'_, SharedLan>) -> Result<Value, String> {
    let mut controller = lock_lan(&lan);
    controller.join(&key)?;
    Ok(controller.view())
}

#[tauri::command]
pub fn lan_set_ready(ready: bool, lan: State<'_, SharedLan>) -> Result<Value, String> {
    let mut controller = lock_lan(&lan);
    controller.set_ready(ready)?;
    Ok(controller.view())
}

#[tauri::command]
pub fn lan_start(lan: State<'_, SharedLan>) -> Result<Value, String> {
    let mut controller = lock_lan(&lan);
    controller.start()?;
    Ok(controller.view())
}

#[tauri::command]
pub fn lan_leave(lan: State<'_, SharedLan>) -> Value {
    let mut controller = lock_lan(&lan);
    controller.leave();
    controller.view()
}

/// The page was left: the lobby list closes; a lobby stays open.
#[tauri::command]
pub fn lan_stop(lan: State<'_, SharedLan>) -> Value {
    let mut controller = lock_lan(&lan);
    controller.stop_browsing();
    controller.view()
}

// ---------------------------------------------------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;
    use gt4l_lan::AdapterKind;
    use std::time::Instant;

    fn identity() -> BuildIdentity {
        BuildIdentity {
            target: GameTarget::Gt4V200,
            executable_sha256: "a".repeat(64),
            game_data_sha256: "b".repeat(64),
            launcher_version: "1.3.0".into(),
            simulation: BTreeMap::from([
                ("frame_rate".to_string(), "60".to_string()),
                ("trigger_full_range".to_string(), "on".to_string()),
            ]),
        }
    }

    /// Fast timers on a test port; each test uses its own port so tests can run in parallel.
    fn config(port: u16) -> LobbyConfig {
        LobbyConfig {
            port,
            heartbeat: Duration::from_millis(40),
            timeout: Duration::from_millis(1500),
            start_timeout: Duration::from_millis(1500),
            discovery_expiry: Duration::from_millis(1500),
        }
    }

    fn controller(port: u16, name: &str) -> LanController {
        let prefs = LanPrefs { player_name: name.into(), adapter: "loopback".into(), ..LanPrefs::default() };
        let mut controller = LanController::new(config(port), prefs, None);
        controller.set_adapters(Ok(vec![Adapter::loopback()]));
        controller
    }

    /// Polls every controller until `done` holds (or fails after 5 s).
    fn pump(controllers: &mut [&mut LanController], done: impl Fn(&[&mut LanController]) -> bool) {
        let started = Instant::now();
        while !done(controllers) {
            assert!(started.elapsed() < Duration::from_secs(5), "timed out; views: {:?}",
                controllers.iter().map(|c| c.view()).collect::<Vec<_>>());
            for controller in controllers.iter_mut() {
                controller.poll();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn lobby_key(port: u16) -> String {
        format!("127.0.0.1:{port}")
    }

    #[test]
    fn every_setting_is_classified_for_the_identity() {
        let outside: Vec<&str> = OUTSIDE_IDENTITY.iter().map(|(id, _)| *id).collect();
        for definition in gt4l_core::settings::SETTINGS {
            let inside = IDENTITY_SETTINGS.iter().any(|(id, _)| *id == definition.id);
            assert!(
                inside != outside.contains(&definition.id),
                "setting {} must be in exactly one of IDENTITY_SETTINGS and OUTSIDE_IDENTITY",
                definition.id
            );
        }
        for id in IDENTITY_SETTINGS.iter().map(|(id, _)| id).chain(outside.iter()) {
            assert!(gt4l_core::settings::definition(id).is_some(), "{id} is not a launcher setting");
        }
    }

    #[test]
    fn identity_values_follow_the_settings() {
        let mut settings = Settings::default();
        settings.set("trigger_full_range", "off").unwrap();
        settings.set("frame_rate", "30").unwrap();
        let map = identity_values(&settings);
        assert_eq!(map.len(), IDENTITY_SETTINGS.len() + IDENTITY_GAME_PATCHES.len());
        assert_eq!(map["trigger_full_range"], "off");
        assert_eq!(map["frame_rate"], "30");
        assert_eq!(map["camera_360"], "on");
        assert_eq!(map["fov_adjust"], "on");
        assert!(!map.contains_key("renderer"));
        // Owner exception (2026-12-06): the screen shape stays outside.
        for (key, _) in OUTSIDE_GAME_PATCHES {
            assert!(!map.contains_key(*key), "{key} must stay outside the identity");
        }
        for (key, _) in IDENTITY_GAME_PATCHES {
            assert!(gt4l_core::settings::definition(key).is_none(), "{key} is a settings row: list it in IDENTITY_SETTINGS");
        }
        let identity = BuildIdentity { simulation: map, ..identity() };
        assert!(gt4l_lan::wire::validate_identity(&identity).is_ok());
    }

    fn disc_image(name: &str, volume: &[u8], padman: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("gt4l-lan-disc-{}-{name}.iso", std::process::id()));
        let files = [
            ("SYSTEM.CNF;1", b"BOOT2 = cdrom0:\\SCUS_973.28;1".to_vec()),
            ("GT4.VOL;1", volume.to_vec()),
            ("IRX/PADMAN.IRX;1", padman.to_vec()),
            ("IRX/CDVDMAN.IRX;1", b"cdvd".to_vec()),
        ];
        std::fs::write(&path, gt4l_disc::testing::build_iso("GT4", &files)).unwrap();
        path
    }

    #[test]
    fn the_data_hash_covers_gt4_vol_and_the_iop_modules() {
        let base = disc_image("base", b"cars and tracks", b"pad");
        let other_volume = disc_image("vol", b"cars, tracks and a car pack", b"pad");
        let other_module = disc_image("irx", b"cars and tracks", b"pad2");
        let hashes = disc_content_hashes(&base).unwrap();
        assert_eq!(hashes["GT4.VOL"], gt4l_disc::elf::sha256_hex(b"cars and tracks"));
        assert_eq!(hashes["IRX/PADMAN.IRX"], gt4l_disc::elf::sha256_hex(b"pad"));
        assert!(hashes.contains_key("IRX/CDVDMAN.IRX"));
        let code = "c".repeat(64);
        let identity_of = |path: &Path| combined_data_hash(&code, &disc_content_hashes(path).unwrap());
        assert_ne!(identity_of(&base), identity_of(&other_volume), "a different GT4.VOL changes the identity");
        assert_ne!(identity_of(&base), identity_of(&other_module), "a different IOP module changes the identity");
        assert_ne!(combined_data_hash(&code, &hashes), combined_data_hash(&"d".repeat(64), &hashes), "the code counts too");
        assert!(gt4l_lan::identity::is_sha256_hex(&identity_of(&base)));
        for path in [base, other_volume, other_module] {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn the_disc_hash_is_cached_by_path_size_and_time() {
        let image = disc_image("cache", b"volume", b"pad");
        let cache = image.with_extension("json");
        let first = cached_disc_hashes(&image, Some(&cache)).unwrap();
        assert!(cache.exists(), "the result is stored beside the preferences");
        // A record that matches path, size and time is used as it is, without reading the image.
        let (path, size_bytes, modified_unix_nanos) = disc_key(&image).unwrap();
        let planted = BTreeMap::from([("GT4.VOL".to_string(), "planted".to_string())]);
        let record = DiscHashRecord { path, size_bytes, modified_unix_nanos, hashes: planted.clone() };
        std::fs::write(&cache, serde_json::to_vec(&record).unwrap()).unwrap();
        *DISC_HASH.lock().unwrap() = None;
        assert_eq!(cached_disc_hashes(&image, Some(&cache)).unwrap(), planted);
        // A changed image (other size) is read again.
        std::fs::write(&image, gt4l_disc::testing::build_iso("GT4", &[("GT4.VOL;1", b"another volume, longer".repeat(200))])).unwrap();
        let again = cached_disc_hashes(&image, Some(&cache)).unwrap();
        assert_ne!(again, planted);
        assert_ne!(again, first);
        assert_eq!(again["GT4.VOL"], gt4l_disc::elf::sha256_hex(&b"another volume, longer".repeat(200)));
        let _ = std::fs::remove_file(&image);
        let _ = std::fs::remove_file(&cache);
    }

    #[test]
    fn a_different_game_data_hash_is_refused() {
        let port = 10150;
        let mut host = controller(port, "Host");
        let mut guest = controller(port, "Guest");
        host.host(identity(), "Room", 4).unwrap();
        let mut other = identity();
        other.game_data_sha256 = "9".repeat(64);
        guest.browse(other.clone()).unwrap();
        guest.add_address(&lobby_key(port)).unwrap();
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["lobbies"].as_array().is_some_and(|l| !l.is_empty()));
        assert_eq!(guest.view()["lobbies"][0]["problem"]["kind"], "game_data");
        assert_eq!(guest.join(&lobby_key(port)), Err("lan:incompatible".to_string()));
        // A launcher that asks anyway (no browser check) is refused by the host, which lists why.
        let mut direct = LobbyClient::join(
            config(port),
            &Adapter::loopback(),
            lobby_key(port).parse().unwrap(),
            host_lobby_id(&host),
            "Sneaky",
            other,
        )
        .unwrap();
        let started = Instant::now();
        let mut closed = None;
        while closed.is_none() && started.elapsed() < Duration::from_secs(5) {
            host.poll();
            for event in direct.poll() {
                if let ClientEvent::Closed(reason) = event {
                    closed = Some(reason);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        match closed {
            Some(CloseReason::Refused(RefusalReason::Incompatible { detail })) => {
                assert!(matches!(detail, gt4l_lan::Incompatibility::GameData { .. }), "{detail:?}")
            }
            other => panic!("expected a game data refusal, got {other:?}"),
        }
        let refusals = host.view()["lobby"]["refusals"].clone();
        assert_eq!(refusals[0]["name"], "Sneaky");
        assert_eq!(refusals[0]["reason"]["detail"]["kind"], "game_data");
    }

    fn host_lobby_id(controller: &LanController) -> u64 {
        match &controller.mode {
            Mode::Hosting { host, .. } => host.lobby_id(),
            _ => panic!("not hosting"),
        }
    }

    #[test]
    fn addresses_parse_and_refuse_non_hosts() {
        assert_eq!(parse_address(" 26.1.2.3 "), Some(SocketAddrV4::new(Ipv4Addr::new(26, 1, 2, 3), 0)));
        assert_eq!(parse_address("26.1.2.3:10041"), Some(SocketAddrV4::new(Ipv4Addr::new(26, 1, 2, 3), 10041)));
        assert_eq!(parse_address("0.0.0.0"), None);
        assert_eq!(parse_address("255.255.255.255"), None);
        assert_eq!(parse_address("224.0.0.1"), None);
        assert_eq!(parse_address("friend.example"), None);
        assert_eq!(parse_address(""), None);
    }

    #[test]
    fn prefs_round_trip_and_repair() {
        let folder = std::env::temp_dir().join(format!("gt4l-lan-prefs-{}", std::process::id()));
        let path = folder.join(PREFS_FILE);
        let prefs = LanPrefs {
            player_name: "Ana".into(),
            adapter: "{RAD}".into(),
            lobby_name: "Friday".into(),
            max_players: 4,
            addresses: vec!["26.1.2.3".into()],
            hosted_before: true,
        };
        prefs.save(&path).unwrap();
        assert_eq!(LanPrefs::load(&path), prefs);
        std::fs::write(&path, r#"{"player_name":"  ","max_players":40,"addresses":["x","26.1.1.1"]}"#).unwrap();
        let repaired = LanPrefs::load(&path);
        assert!(repaired.player_name.starts_with("Player "));
        assert_eq!(repaired.max_players, MAX_PLAYERS);
        assert_eq!(repaired.addresses, vec!["26.1.1.1".to_string()]);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn adapter_choice_auto_prefers_radmin_and_reports_it() {
        let mut controller = LanController::new(config(10140), LanPrefs::default(), None);
        let ethernet = Adapter {
            id: "{ETH}".into(),
            friendly_name: "Ethernet".into(),
            description: "Realtek".into(),
            address: Ipv4Addr::new(192, 168, 0, 10),
            prefix_len: 24,
            is_up: true,
            kind: AdapterKind::Ethernet,
        };
        let radmin = Adapter {
            id: "{RAD}".into(),
            friendly_name: "Radmin VPN".into(),
            description: "Famatech Radmin VPN Ethernet Adapter".into(),
            address: Ipv4Addr::new(26, 12, 34, 56),
            prefix_len: 8,
            is_up: true,
            kind: AdapterKind::Ethernet,
        };
        controller.set_adapters(Ok(vec![Adapter::loopback(), ethernet.clone()]));
        let view = controller.view();
        assert_eq!(view["radmin_found"], false);
        assert_eq!(view["adapter"]["address"], "192.168.0.10");
        assert_eq!(view["adapters"][0]["id"], "{ETH}", "loopback is listed last");
        controller.set_adapters(Ok(vec![ethernet, radmin]));
        let view = controller.view();
        assert_eq!(view["radmin_found"], true);
        assert_eq!(view["adapter"]["address"], "26.12.34.56");
        assert_eq!(view["adapter"]["radmin"], true);
        controller.set_adapter("{ETH}").unwrap();
        assert_eq!(controller.view()["adapter"]["address"], "192.168.0.10");
        assert_eq!(controller.set_adapter("{GONE}"), Err("lan:adapter_gone".to_string()));
        controller.set_adapters(Err(io::Error::other("no")));
        let view = controller.view();
        assert_eq!(view["adapters_failed"], true);
        assert!(view["adapter"].is_null());
    }

    #[test]
    fn names_are_validated() {
        let mut controller = controller(10141, "Ana");
        assert_eq!(controller.set_name("   "), Err("lan:bad_name".to_string()));
        assert_eq!(controller.set_name(&"x".repeat(25)), Err("lan:bad_name".to_string()));
        controller.set_name(" Bruno ").unwrap();
        assert_eq!(controller.view()["player_name"], "Bruno");
        assert_eq!(controller.host(identity(), "", 4), Err("lan:bad_lobby_name".to_string()));
        assert_eq!(controller.host(identity(), "Room", 7), Err("lan:invalid".to_string()));
        assert_eq!(controller.add_address("26.1.2.3"), Err("lan:not_browsing".to_string()));
    }

    #[test]
    fn no_adapter_is_reported() {
        let mut controller = LanController::new(config(10142), LanPrefs::default(), None);
        controller.set_adapters(Ok(Vec::new()));
        assert_eq!(controller.browse(identity()), Err("lan:no_adapter".to_string()));
        assert_eq!(controller.view()["mode"], "idle");
        assert_eq!(controller.view()["ready_to_play"], true);
    }

    #[test]
    fn host_join_ready_and_start_stop_at_the_plan() {
        let port = 10143;
        let mut host = controller(port, "Host");
        let mut guest = controller(port, "Guest");
        host.host(identity(), "Friday race", 4).unwrap();
        assert!(host.prefs().hosted_before);
        let view = host.view();
        assert_eq!(view["mode"], "hosting");
        assert_eq!(view["lobby"]["start_blocker"], "not_enough_players");
        assert_eq!(host.start(), Err("lan:not_enough_players".to_string()));

        guest.browse(identity()).unwrap();
        guest.add_address(&lobby_key(port)).unwrap();
        assert_eq!(guest.prefs().addresses, vec![lobby_key(port)]);
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["lobbies"].as_array().is_some_and(|l| !l.is_empty()));
        let listed = guest.view()["lobbies"][0].clone();
        assert_eq!(listed["name"], "Friday race");
        assert_eq!(listed["host_name"], "Host");
        assert!(listed["problem"].is_null());

        guest.join(&lobby_key(port)).unwrap();
        assert_eq!(guest.view()["mode"], "joining");
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["mode"] == "member" && c[0].view()["lobby"]["players"].as_array().unwrap().len() == 2);
        assert_eq!(host.view()["lobby"]["start_blocker"], "not_ready");
        assert_eq!(host.start(), Err("lan:not_ready".to_string()));
        assert_eq!(guest.start(), Err("lan:not_host".to_string()));

        host.set_ready(true).unwrap();
        guest.set_ready(true).unwrap();
        pump(&mut [&mut host, &mut guest], |c| c[0].view()["lobby"]["start_blocker"].is_null() && c[1].view()["lobby"]["local_ready"] == true);
        let guest_players = guest.view()["lobby"]["players"].clone();
        assert_eq!(guest_players[0]["is_host"], true);
        assert_eq!(guest_players[1]["is_you"], true);

        host.start().unwrap();
        pump(&mut [&mut host, &mut guest], |c| c[0].view()["mode"] == "started" && c[1].view()["mode"] == "started");
        let host_plan = host.view()["plan"].clone();
        let guest_plan = guest.view()["plan"].clone();
        assert_eq!(host_plan["start_id"], guest_plan["start_id"]);
        assert_eq!(host_plan["is_host"], true);
        assert_eq!(guest_plan["is_host"], false);
        assert_eq!(guest_plan["peers"][0]["name"], "Host");
        assert_eq!(host_plan["game_port"], gt4l_lan::GAME_LAN_PORT);
        assert_eq!(host.set_ready(false), Err("lan:not_in_lobby".to_string()), "nothing changes after the start");

        // Back to the list: the host's lobby closes and the guest browses again.
        host.leave();
        guest.leave();
        assert_eq!(host.view()["mode"], "browsing");
        assert_eq!(guest.view()["mode"], "browsing");
    }

    #[test]
    fn an_incompatible_lobby_shows_the_reason_and_cannot_be_joined() {
        let port = 10144;
        let mut host = controller(port, "Host");
        let mut guest = controller(port, "Guest");
        host.host(identity(), "Room", 6).unwrap();
        let mut other = identity();
        other.simulation.insert("trigger_full_range".into(), "off".into());
        guest.browse(other).unwrap();
        guest.add_address(&lobby_key(port)).unwrap();
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["lobbies"].as_array().is_some_and(|l| !l.is_empty()));
        let problem = guest.view()["lobbies"][0]["problem"].clone();
        assert_eq!(problem["kind"], "simulation_setting");
        assert_eq!(problem["key"], "trigger_full_range");
        assert_eq!(problem["host"], "on");
        assert_eq!(problem["guest"], "off");
        assert_eq!(guest.join(&lobby_key(port)), Err("lan:incompatible".to_string()));
        assert_eq!(guest.join("127.0.0.1:1"), Err("lan:lobby_gone".to_string()));
    }

    #[test]
    fn the_host_lists_refusals_with_their_reason() {
        let port = 10145;
        let mut host = controller(port, "Host");
        host.host(identity(), "Room", 2).unwrap();
        // A guest with the same name as the host is refused by the host itself (the browser cannot know).
        let mut guest = controller(port, "host");
        guest.browse(identity()).unwrap();
        guest.add_address(&lobby_key(port)).unwrap();
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["lobbies"].as_array().is_some_and(|l| !l.is_empty()));
        guest.join(&lobby_key(port)).unwrap();
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["notice"]["kind"] == "closed");
        let notice = guest.view()["notice"].clone();
        assert_eq!(notice["reason"]["kind"], "refused");
        assert_eq!(notice["reason"]["refusal"]["kind"], "name_taken");
        assert_eq!(guest.view()["mode"], "browsing", "a refused player is back on the list");
        let refusals = host.view()["lobby"]["refusals"].clone();
        assert_eq!(refusals[0]["name"], "host");
        assert_eq!(refusals[0]["reason"]["kind"], "name_taken");
    }

    #[test]
    fn a_closed_lobby_sends_the_member_back_to_the_list() {
        let port = 10146;
        let mut host = controller(port, "Host");
        let mut guest = controller(port, "Guest");
        host.host(identity(), "Room", 3).unwrap();
        guest.browse(identity()).unwrap();
        guest.add_address(&lobby_key(port)).unwrap();
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["lobbies"].as_array().is_some_and(|l| !l.is_empty()));
        guest.join(&lobby_key(port)).unwrap();
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["mode"] == "member");
        assert_eq!(guest.set_name("Other"), Err("lan:busy".to_string()));
        assert_eq!(guest.set_adapter("auto"), Err("lan:busy".to_string()));
        host.leave();
        pump(&mut [&mut host, &mut guest], |c| c[1].view()["notice"]["kind"] == "closed");
        assert_eq!(guest.view()["notice"]["reason"]["kind"], "host_closed");
        assert_eq!(guest.view()["mode"], "browsing");
    }

    #[test]
    fn leaving_the_page_closes_only_the_list() {
        let mut browsing = controller(10147, "Ana");
        browsing.browse(identity()).unwrap();
        assert!(browsing.is_active());
        browsing.stop_browsing();
        assert!(!browsing.is_active());
        let mut hosting = controller(10148, "Ana");
        hosting.host(identity(), "Room", 2).unwrap();
        hosting.stop_browsing();
        assert_eq!(hosting.view()["mode"], "hosting");
    }

    #[test]
    fn a_busy_port_is_a_plain_error() {
        let port = 10149;
        let _taken = std::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).unwrap();
        let mut host = controller(port, "Host");
        host.browse(identity()).unwrap();
        assert_eq!(host.host(identity(), "Room", 2), Err("lan:port_busy".to_string()));
        assert_eq!(host.view()["mode"], "browsing", "the list opens again after a failed host");
        assert!(!host.prefs().hosted_before);
    }

    #[test]
    fn game_data_hash_prefers_core_then_original_then_elf() {
        let mut receipt: gt4l_disc::setup::Receipt = serde_json::from_value(json!({
            "schema_version": 3, "launcher_version": "1.3.0", "payload": "p", "game": "gt4",
            "disc": serde_json::to_value(sample_disc()).unwrap(),
            "core": { "size_bytes": 1, "sha256": "C".repeat(64) },
            "elf": { "size_bytes": 1, "sha256": "e".repeat(64) },
            "prepared_unix_seconds": 0
        }))
        .unwrap();
        assert_eq!(game_data_hash(&receipt), "c".repeat(64));
        receipt.core.sha256.clear();
        assert_eq!(game_data_hash(&receipt), "e".repeat(64));
        receipt.original = Some(gt4l_disc::setup::ReceiptIdentity { size_bytes: 1, sha256: "d".repeat(64) });
        assert_eq!(game_data_hash(&receipt), "d".repeat(64));
        assert_eq!(target_of(&gt4l_core::games::SPEC2), GameTarget::Spec2);
        assert_eq!(target_of(&gt4l_core::games::GT4), GameTarget::Gt4V200);
    }

    fn sample_disc() -> Value {
        json!({ "path": "x.iso", "size_bytes": 1, "sha256": "f".repeat(64), "serial": "SCUS-97328", "version": "2.00",
                "volume_identifier": "GT4" })
    }
}
