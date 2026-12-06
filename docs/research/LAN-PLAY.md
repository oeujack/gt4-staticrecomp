# LAN play: the disc's network stack and GT4's LAN battle flow (TASK-174)

2026-12-06. Read-only research; no game or runtime code was changed. Labels: **Confirmed** (read in the code or the
module, or measured), **High confidence**, **Hypothesis**, **Unknown**. The research agent did not open PCSX2 sources or
the `gt4recomp-gs` fork (clean-room rule, decision 0070). It stays free to work on TASK-175.

## 0. Inputs, tools and limits

**Disc** (owner's image `Gran Turismo 4 [NTSC] [DVD-9].iso`, read only, never copied into the repository). Files were
extracted to `private/research/disc/` (ignored) by a read-only ISO9660 reader:

| File | Size | SHA-256 |
|---|---:|---|
| `CORE.GT4` | 2,020,861 | `85d26aa8430154967b2633eede929286694ac39e99762527edcec365fd642ff9` (SHA-1 `30031137ce49…37d2`, the pinned value) |
| `SCUS_973.28` | 273,020 | `f8f10823160e2b5cef5c7032628134632b291b1df87a9aee3c144794dd8019fa` |
| `IRX/DEV9.IRX` | 14,309 | `f09e542bf8e5fe6eca07ffad170029001246ed0bf838de4a427f414debeb3073` |
| `IRX/SMAP.IRX` | 17,089 | `51010f2f4f2c00a814f265014c0c93029667e4e0bbb59851008f8892ad174ffa` |
| `IRX/INET.IRX` | 143,661 | `f985aed5348485c981517bc39942c5c9dbab3b5c6736f60ef361b8281aba34c3` |
| `IRX/INETCTL.IRX` | 24,861 | `8db6f362ba1ba9eb2a065fe2ebb290a6e55c64f64843c5ec2106a183ca148f72` |
| `IRX/NETCNF.IRX` | 65,909 | `5c57687f759a1241dffd076d9caa2f02b9348c59b58785c532b91785c520e95a` |
| `IRX/PDINETCNF.IRX` | 11,557 | `a2dd29d6f8f8329572af0ea014b8375ee230d0e6bad64391d6fac36bf2695213` |
| `IRX/RTINETB.IRX` | 31,557 | `bfd762f06f83f6fff93ec28ef91bef134ee95bbf93eb26c1c53786803aedd583` |

**CORE.GT4 → memory image.** Retail `CORE.GT4` is `u16 flags, u32 size, raw deflate`; inside, three sections: code
`0x100000` (0x517A14 bytes, entry `0x100008`), a 24-byte duplicate at `0x6179FC`, and data `0x617A80` (0xBE37C bytes).
The image `private/research/disc/core.mem` maps each byte at its EE address, so offsets below are EE addresses, equal to
the reconstructed ELF's addresses (DECOMP-IDENTITY.md).

**Names.** gt4-decomp (public, MIT, `github.com/gustavocanepa/gt4-decomp`, cloned at `07cc0dfc5da2`, 2026-12-05) into
`private/research/gt4-decomp`: `config/symbol_addrs.txt`, `config/adhoc_methods.txt`, `knowledge/architecture.md` §11,
`knowledge/classes.md` §5, and the matched sources under `src/online/` and `src/race/`.

**Tools** (Node.js 24.9, written for this study, kept in `private/research/tools/`): `extract.js` (ISO reader),
`core.js` (CORE unpacker), `strings.js`, `dis.js` (small R5900 disassembler with lui/addiu address and string
annotation), `xref.js` (address references and `jal` call graph over the code segment), `reach.js` (approximate
reachability), `irximp.js` (IRX import/export tables), `irxdis.js` + `irxlist.js` (IRX text with import-stub calls).

**Limits.** Static reading only: nothing was run, no packet was captured. The rt_udp/DME libraries are stripped C with
deep indirection; the exact port numbers on the wire, discovery packets and per-frame rate are therefore Hypotheses that
the owner test in §7 measures. Function boundaries in the call graph are approximate.

## 1. Which code drives LAN battle

**Two layers, both Confirmed by RTTI strings and decomp names:**

1. **Script layer** (the menus are Adhoc scripts). `mNetwork` (vtable `0x662338`, 163 natives) exposes the LAN natives
   `initializeInterface`, `initializeNetwork`, `initializeRTIME`, `initCommunicator`/`exitCommunicator`, `glistLAN`,
   `ginfoLAN`, `gcreateLAN`, `gjoinLAN`, `gplayerinfoLAN`, `getAvailableGameIdLAN`, `getMemberNumLAN`,
   `gatherMemberInfoLAN`, `getMemberNameLAN`, `getGameInfoLAN`, `getStyleNumLAN`, `amIhost`, and the race-menu
   synchronisation family `raceMenuStart/End/ForceEnd`, `raceMenuNotify*/Peek*` (AccountName, Car, Target, Sequence,
   Style, Course, ClientCount, Time, ReadyToRace), `raceMenuAllConnected`, `raceMasterNotifyRaceSetting`,
   `raceMasterNotify/PeekCourse`, `fixNetClient`, `enterNetSync`/`netSync`/`leaveNetSync`, `isClientDisconnected`
   (strings `0x6964F8`–`0x696958`). `mNetConf` (vtable `0x6646A0`, 18 natives) is the network configuration screen,
   `mComm` (vtable `0x667BF0`) raw TCP-style sockets for online HTTP, `OptionLANBattle` and `OptionNetConfig` hold the
   saved settings.
2. **Native layer.** The `mNetwork` LAN natives are thin wrappers (decomp sources in
   `src/online/unit_001DC8F0/`) over a single `PDIRTIME::RTime` object at `0x00645570`:

| Native | Wrapper | RTime call | Notes |
|---|---|---|---|
| `glistLAN(a, b)` | `0x001F66F8` | `0x004FEEF8(rtime, a, b)` (posts command 57 to the RTime worker, `0x004FEF58`) | list in a 32-entry table at `0x008511F8`, 20 bytes each (`char ip[16]`, `int port`), count at `0x00851478`; logged as `LANIndex %d of %d: IP:%s Port:%d` (`0x00696C90`) |
| `gcreateLAN(name, ?, max, desc[, flag])` | `0x001F6828` | `0x004FF760` | passes `"no_gf"` (`0x00696CB8`) |
| `gjoinLAN(index, password)` | `0x001F6930` | `0x004FF200` | sets client mode via `0x001F71B8(ctx, 1)` |
| `initCommunicator` | `0x001F66B8` | `0x00503190` (sets the enable flag `0x00649540`) | the Communicator singleton below |
| `initializeInterface` | `0x001F0E48` | `0x004EF278(0x00645440, 0)` | interface bring-up; the object at `0x00645440` is probably the `PlayStation2::LibnetBase`/`NetworkInterface` instance (Hypothesis) |
| `initializeNetwork(cfg)` | `0x001F0E98` (1 argument) / `0x001F0FC8` (2+) | `0x004EF0F8(0x00645440, n)` for the second form | network start with a configuration |

All Confirmed (decomp sources plus disassembly). The command-57 meaning "LAN list" is High confidence (from the
wrapper's use of the result table).

**Middleware under PDIRTIME (Confirmed by `$Header` strings, `0x6C0318`–`0x6C3A80`).** Sony's **SCE-RT / "RTIME"**
networking SDK, build of 2004-09-20/22: Medius client 2.8.3 (lobby, accounts, billing: online only), **DME 2.8.140**
(`dme_client/src/Dme.c`, `DmeGameFind.c`, `DmeLocal.c`, `DmeMessage.c`), **MGCL** (Medius Game Communication Library),
`rt_comm` 2.8.2, `rt_msg_client` 2.8.2, **`rt_udp` 2.8.22 with `rt_p2p.c`**, `rt_upnp` 1.01.0008 (UPnP IGD port mapping
of UDP ports, description `SCE-RT`), `rt_crypt`, and `libnetb` 1.10.0007 (EE side, `0x006CBF28`). Polyphony's own glue:
`PDIRTIME::RTime`/`BaseSystem`/`ClientTable`, `PDICOMM::Host`/`LocalHost`/`rtCommSock`, `CommNodePacket`,
`CommLeafPacket`, `CommAsyncEvent` FIFOs, `GtbNetPacket` with `master`/`menu`/`MasterField`, `RTNetClientObject`.

**Race side (Confirmed names).** `RaceLanBattle` (vtable `0x677C28`, constructor `0x00336448`),
`RaceLanBattleInformation` (`0x678670`), `RaceLanControlManager` (`0x6785D8`, derived from
`PDISTD::ControlManagerLanBase`, code around `0x0055ECF8`), `RaceInputLan` (`0x678620`), `DynamicsConductorBattleMP`.
`RaceInputLan::virtual_04` (`0x00335D18`) stores a 32-byte record received from outside into the car's input slot
(`+0x1E4`, flag `+0x1E0`) and returns the current 32-byte record (`+0x150`): **the race exchanges controller input
records, not car states** (High confidence; see §2).

**EE socket API (Confirmed).** `libnetb` EE client at `0x0056EA50`–`0x00571400`. It binds SIF RPC server
**`0x80001201`** (`0x0056FA44`, through the multi-thread SIF RPC `msifrpc`), and issues numbered commands through
`0x0056EA50` (`cmd` in `a1`): 3, 4, 5, 8–17, 19, 30–35, 50–53. Higher-level helpers at `0x00570128` (socket create,
72-byte parameter block), `0x00570250` (open, 8 KiB buffers), `0x00570410` (close, 500 ms), `0x00570BB0` (control),
`0x005704A8`/`0x005705F8` (send/receive with DMA of the payload to IOP memory; error string `0x006CC030`). Callers are
the SCE-RT platform layer at `0x00522000`–`0x00523800` and `PlayStation2::LibnetBase` at `0x004EF5C8`–`0x004EFA2C`.
The socket-open routine `0x00522718` picks a random local port `5000 + rand() % 60535` when none is given and retries 5
times (Confirmed).

## 2. Transport

| Item | Finding | Label |
|---|---|---|
| Protocol | UDP: `rt_udp`/`rt_p2p`, UPnP maps only UDP, the IOP bridge has a `sceINETT_DGRAM -- UDP` path with `sceInetSendTo`/`sceInetRecvFrom`. TCP exists in libnetb but serves the online HTTP/Medius path. | High confidence |
| Default port | `PDICOMM::Host` constructor (`0x00500DD8`, vtable `0x00689770`, RTTI `Q27PDICOMM4Host`) stores **10030** at `+0x24`; the Communicator constructor (`0x005012E8`, singleton `0x00649544`, 0x8858 bytes) stores 10030 at `+0xB0`, with 2052 (`+0xA0`) and 128 (`+0x9C`) next to it. 2052 looks like a maximum datagram buffer. | Confirmed constant, Hypothesis that it is the UDP port on the wire |
| Ports per game | LAN game list entries carry an IP string and a port per game (`0x008511F8`), so the host announces its port; clients may use random ports in 5000–65534. | Confirmed layout, Hypothesis on use |
| Discovery | `DmeGameFind.c` is linked; the list is filled asynchronously by the RTime worker. No `255.255.255.255` string exists; a broadcast would come from the interface's subnet broadcast or a numeric constant. Whether discovery is broadcast, multicast or a scan is **Unknown** (to capture). Multicast `239.255.255.250` exists, but only for UPnP SSDP. | Unknown |
| Topology | `PDICOMM` has node and leaf packet FIFOs (`CommNodePacket`, `CommLeafPacket`) and a host/client split (`amIhost`, `raceMaster*` natives, `LAN_host` option): a host (master) holds the race setting and the clients follow. Whether race packets go through the host (star) or peer to peer (`rt_p2p`) is Unknown. | High confidence (host/client), Unknown (data path) |
| Players | Secondary sources: up to 6 consoles. Code: `LAN_player_num`, `LAN_auto_machine_num/idx` options; the Communicator holds an array of 15 + 1 `Host` records (stride 1048 bytes, loop at `0x005013C8`). | High confidence (6), Hypothesis (16-slot array) |
| Race sync | Input lockstep: 32-byte input records per car (`RaceInputLan`), an option **`LAN_delay_buffer_size`** (`MOption`, `0x001870A8`, field `+0x13D8`), `enterNetSync`/`netSync`/`leaveNetSync`, and multi-display options (`LAN_monitor_num`, `LAN_monitor_position_x/y`, `LAN_live_target`, `LAN_style`) that only make sense when every console simulates the same race. | High confidence |
| Rate and size | One input record is 32 bytes; at 60 Hz a peer sends at least 60 small datagrams per second. `RTINETB` is loaded with **`-send_delay=3`** (`0x0068BE08`): at least 3 ms between IOP sends, about 333 sends per second at most. Real sizes and rate are Unknown until captured. | Confirmed (record, delay option), Unknown (wire) |

**Latency tolerance (Hypothesis).** With input lockstep a frame can only run when every peer's input for it has arrived;
the delay buffer lets each console run N frames behind its own input to hide the round trip. Over Radmin VPN on the
internet (typ. 20–80 ms, 1–5 frames) the game will either need a larger delay buffer or will stall; community reports
for XLink Kai (internet tunnelling of the same LAN mode) describe GT4 as playable only at low ping (secondary, not
verified).

## 3. Network configuration

- **In-game settings (High confidence).** `mNetConf` natives at `0x006980D0`: `nickname`, `use_dhcp`, address, `netmask`,
  `gateway`, `use_auto_dns`, `dns0/1`, `use_proxy`, `proxy`, `proxy_port`, `use_auth`, `auth_username/password`,
  `auto_connect`, `phy_config`, `InitYncf`, `GetList`, `GetNetListEntry`, `GetIfcListEntry`. Status strings:
  `Ethernet (Network Adaptor)`, `Configure by Manual : %s`, `working IP ADDR:%s`. So GT4 lets the player choose DHCP or a
  static IP inside the game (`OptionNetConfig`).
- **Sony configuration files (Confirmed strings, use Hypothesis).** `PlayStation2::Netcnf` builds `Combination%d`,
  `ifc000.cnf`, `dev000.cnf` on device `dev9x:` (`0x006C0230`–`0x006C0288`; xrefs `0x004EDFFC`, `0x004EE7FC`). `NETCNF.IRX`
  reads `/BWNETCNF/BWNETCNF` ("Your Network Configuration" file) and `/etc/network/net.db`. `PDINETCNF.IRX` (Polyphony,
  `sceNetcnfifReadEnv`/`WriteEnv`, SIF RPC) is loaded on demand (`0x006C0248`). The game can therefore also list the
  memory-card combinations; whether LAN needs one is Unknown (owner test step 3 checks).
- **Boot arguments (Confirmed).** `netcnf.irx icon=cdrom0:\NET\SYS_NET.ICO;1 iconsys=cdrom0:\NET\ICON.SYS;1`,
  `inetctl.irx -no_decode -no_auto` (no automatic interface bring-up: the game drives it), `rtinetb.irx -send_delay=3`.
- **Memory card.** No `BWNETCNF` on the owner's card is required for an in-game manual or DHCP setup (Hypothesis).

## 4. IOP modules, RPC services and what fails today

**Module chain (Confirmed by IRX import/export tables):**

```
EE libnetb client --SIF RPC 0x80001201 (msifrpc)--> RTINETB.IRX ("Libnet", libnetb 1.10.0005)
   RTINETB imports inet 4..16, 24, 25, 27, 30, 36, 38, 41; inetctl 4..10; msifrpc 4, 17
INETCTL.IRX ("INET_control" 2.25.0) imports inet + netcnf 12..14
INET.IRX ("PsIIinet 3020", exports inet: 47 entries, netdev: 24 entries)
SMAP.IRX (exports smap: 4) imports netdev + dev9  ->  DEV9.IRX ("PsIIDEV9 3020", exports dev9: 14)
NETCNF.IRX ("PsIInetcnf 3000", exports netcnf: 24) ; PDINETCNF.IRX imports netcnf + libpdi + sifcmd
```

**INET export ordinals used by RTINETB.** From the error strings next to each call site in RTINETB: 5 =
`sceInetAddress2String`, 7 = `sceInetOpen`, 9 = `sceInetRecv`, 10 = `sceInetSend`, 12 = `sceInetRecvFrom`, 13 =
`sceInetSendTo`, 15 = `sceInetControl` (Confirmed). The conventional order suggests 4 = `Name2Address`, 6 = `Create`, 8 =
`Close`, 11 = `Abort`, 14 = `Address2Name` (High confidence); 16, 24, 25, 27, 30, 36, 38, 41 (interface list/control,
name servers, log; 25 is `sceInetInterfaceControl` per the INETCTL log string) are Hypotheses. INETCTL 4–10 are Unknown.

**What the PC runtime has today (Confirmed from IOP-MAP.md and the donor):** all six network modules and RTINETB are
loaded and interpreted; system libraries are HLE; there is no DEV9 (SPEED), SMAP or PHY device model, so DEV9 finds no
hardware, SMAP cannot attach to `netdev`, and INET has no interface. The game's `devctl` on `dev9x:` returns -1 (seen on
the Spec II boot, journal 2026-10-23). Boot and offline play are unaffected. Entering LAN battle would fail at
`initializeInterface`/`initializeNetwork` with no link; the exact message and whether anything hangs are **Unknown**
(not run on this machine: no `private/` pinned inputs here).

**What a working port must provide:** the SIF RPC server `0x80001201` with the libnetb command set, *or* the INET
library (`sceInetCreate/Open/Close/Send/Recv/SendTo/RecvFrom/Control/Abort`, address conversion, interface list and
events) plus enough of INETCTL (interface up, state, event handler) for RTINETB to run; NETCNF only as far as the game's
config path needs it; a link-up event and an IP address for the virtual interface.

## 5. Recommendation

**Recommended: (a) socket-level high-level emulation, placed at the INET library boundary on the IOP** — a native HLE
module that registers the `inet` (and `inetctl`) library exports and serves them with Winsock UDP (and TCP for
completeness), keeping RTINETB, the EE libnetb client and all game code untouched and interpreted/translated as today.
DEV9 and SMAP stay unloaded or stubbed ("no device").

Why the INET boundary rather than the RPC `0x80001201` boundary:
- The INET API is a small, stable set of plain C calls (create/open/sendto/recvfrom/control) whose ordinals RTINETB
  already shows; the libnetb RPC is proprietary SCE-RT framing with DMA side channels (`0x005705BC`) that would have to be
  reverse-engineered byte by byte.
- The donor already binds IRX imports to HLE traps (IOP-MAP.md), and `register_hle_module` exists, so a native library
  fits the runtime's model.
- RTINETB's own threads, `-send_delay=3` throttle and async semantics keep running unchanged, which preserves the
  game-visible timing best.

Why not (b) a DEV9/SMAP model: it needs the SPEED/SMAP registers, DMA, EEPROM MAC, PHY link and then a way to put raw
Ethernet frames on the host network. Raw frames need a pcap/TAP driver and admin rights, and **Radmin VPN is a layer-3
adapter**: it carries only the IP address it assigned to each peer, so a PS2 with its own MAC/IP behind a bridge will not
be routed. Making (b) work over Radmin means a user-space NAT/TCP-IP translation in the runtime (a second network stack),
which is far more code. Clean-room risk is also higher (the obvious reference, PCSX2's DEV9, is GPL and off limits).

How (a) works with Radmin VPN: the virtual interface takes the address of a host adapter the player picks (the Radmin
`26.x.y.z` address); game sockets bind to it; unicast goes straight to peers; a subnet broadcast (if discovery uses one)
is sent to the adapter's broadcast address, which Radmin VPN forwards inside its network (Radmin advertises LAN-game
broadcast support; to verify in §7). If discovery turns out to need something Radmin drops, TASK-176's launcher lobby can
hand the game the peer addresses instead.

**Risks.**
- **Determinism (high).** Input lockstep means every console must compute bit-identical physics from the same inputs.
  PC↔PC with the same executable and the same data is deterministic in principle (same code, same x86 float
  behaviour); **PC↔PCSX2 or PC↔real PS2 will almost certainly desync** (PS2 FPU is not IEEE; our translation follows the
  donor's semantics, PCSX2 its own). TASK-176 must enforce the same build; cross-play is out of scope. Anything
  host-dependent that leaks into the simulation (frame pacing decisions, uninitialised memory, mods/patches) must be
  identical or off on all peers; game patches and mods must be forced to the same settings.
- **Fixed 1/60 s physics.** Lockstep waits for the slowest peer. Our pacing (`pacing.cpp`, audio rate control) must
  tolerate a guest frame that blocks on the network without drifting the audio clock or skipping frames. The game's own
  wait loop (`mUpdateContext::Sync` in `0x001F6648`) is the guest-side wait; the host must not add its own.
- **Latency.** Internet Radmin latency of 1–5 frames is on the edge for a LAN design; `LAN_delay_buffer_size` is the
  lever (test its range in §7). Packet loss handling inside rt_udp is unknown.
- **IOP threading.** Blocking `sceInetRecv`/`RecvFrom` calls must suspend only the calling IOP thread; the HLE needs an
  async completion path in the IOP scheduler (not a host-thread block of the whole IOP).
- **Identity.** With the switch off, the network modules must behave exactly as today (DEV9 no-device path), so offline
  identity gates stay valid.

## 6. Open unknowns

1. Discovery mechanism (broadcast / unicast scan / fixed port) and whether Radmin forwards it.
2. The UDP ports on the wire (10030 Hypothesis), packet sizes and per-frame rate, star vs peer-to-peer.
3. Whether LAN needs a memory-card network configuration or only the in-game one.
4. The meaning and default of `LAN_delay_buffer_size`, `LAN_heavy`, `LAN_style`, and the multi-monitor mode.
5. How the game reacts to a late or lost packet (stall, desync detection, disconnect).
6. What our runtime shows today when LAN battle is entered (needs a run with the pinned inputs).
7. The semantics of INET ordinals 16, 24, 27, 30, 36, 38, 41 and INETCTL 4–10 (TASK-175 traces them in the interpreter).

## 7. Owner test plan: retail LAN battle in PCSX2 across two PCs over Radmin VPN (reference behaviour)

The owner runs this; the agent does not. It records the reference behaviour that TASK-175 must reproduce and answers
unknowns 1–5. Use PCSX2 builds you already have; this is a user-level test, no PCSX2 source is involved.

**Setup (both PCs)**
1. Install Radmin VPN, create (PC A) and join (PC B) one network. Note each PC's Radmin address (`26.x.y.z`) and check
   `ping` works both ways. Write down the round-trip time.
2. Install Wireshark (with Npcap) on PC A. Use the same GT4 disc image on both PCs (same SHA-256), same PCSX2 version,
   and a separate memory card per PC.
3. In PCSX2: Settings > Network & HDD > enable Ethernet. **Attempt 1:** device type *Sockets*. Leave DHCP on in PCSX2.
   **Attempt 2 (if 1 fails to find the other console):** *PCAP Bridged* (or *PCAP Switched*) on the **Radmin VPN**
   adapter, with PCSX2's DHCP intercept on and a free static IP in the Radmin subnet for the PS2. **Attempt 3 (baseline,
   if 1 and 2 fail):** both PCs on the same physical LAN with PCAP Bridged on the real network card, to prove the game
   side works at all.

**In the game (both PCs)**
4. Boot GT4. Go to the network/LAN settings (Options; look for "Network Settings" / "LAN Battle"). Note every screen
   and option name. Choose DHCP first; if no address is obtained, set a static IP/mask manually. Note whether the game
   asks for a "Your Network Configuration" file on the memory card.
5. Note the LAN battle options you see (player number, host/client, delay buffer, display/monitor settings) and their
   default values. Take screenshots.
6. Start Wireshark on PC A, capturing on the Radmin adapter (and on the physical adapter in attempt 3), filter
   `udp || tcp`.
7. PC A creates a LAN game (host), PC B searches and joins. Note how long the search takes and whether the game list
   shows the host's IP/port.
8. Choose cars and a short track, start a race, drive 2–3 laps, finish, return to the lobby, then start a second race.
9. Repeat once with the largest delay buffer value the game allows (if the option exists) and note the feel
   (input delay, stutter).
10. Stop the capture and save it as `private/manual-play/lan-pcsx2-<date>.pcapng` (do not commit it).

**What to report**
- Which attempt worked (Sockets / PCAP on Radmin / physical LAN), the game's network settings used and the ping.
- From Wireshark (Statistics > Conversations and Endpoints): the UDP ports on both sides, any packet to a broadcast
  address (`x.x.x.255`, `255.255.255.255`) or multicast during the search, packet sizes and packets per second during
  the race, and whether traffic is PC A↔PC B directly.
- Whether the race was smooth, stuttered or desynced (cars in different places on the two screens), and what happened
  when one PC paused or lagged.
- Screenshots of the LAN option screens.

If attempt 1 fails and attempt 2 works, that itself is a result: it means discovery needs a real broadcast domain, which
socket HLE on Radmin must reproduce.
