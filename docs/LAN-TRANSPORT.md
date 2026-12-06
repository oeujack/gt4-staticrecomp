# LAN transport investigation

## Multi-LAN Race on the stock network stack

Confirmed on December 6, 2026 with the slice514 plain Release build, a fresh test card and GT4_LAN_TRACE=1. The game reached Arcade Mode, Mode Selection, Multi-LAN Race. By frame 11400 the network configuration dialog said "There is no available network interface." It remained visible at the 13200-frame limit.

The following guest calls ran on IOP thread 201 during menu entry. The arguments are hexadecimal register values. Unused argument registers can contain stale values.

| Library and ordinal | a0, a1, a2, a3 | Signed return |
| --- | --- | --- |
| inetctl 8 | EB750, EBB00, 0, 0 | 0 |
| inet 25 | FFFFFFFF, 9, EBB0C, 10 | -512 |
| inet 24 | EBB04, 8, 40, EBB00 | 0 |

Earlier initialization called inet 24 and 39 and inetctl 8, 7, 6 and 9. Unknown: the contracts for successful enumeration and for calls made after the game finds an interface. This run exercised the no-device path only.

Local evidence in the main checkout: private/slice515-lan-trace/log_inet1.txt (SHA-256 23396032fec24a8f0bfd6e8f8f53ae48ea24d3a2c141d31a6791d81d6fc8957d), sheet_inet1.png and frames_inet1/. For a windowed single-player test on this PC, run private/slice515-lan-trace/single-player.cmd. It uses single-player-test.ps2 in the same directory.

## Winsock candidate

Set GT4_LAN_PLAN to a JSON file serialized from the launcher GameStartPlan. It contains lobby_id, start_id, local_address, local_slot, local_name, is_host, host_address, game_port, peers and race. Each peer contains slot, name, address and is_host. Race is a map of strings. The runtime checks the 64 KiB limit, field types, duplicate fields, slots and addresses, and host consistency. The game supplies socket ports through INET. The lobby port is not evidence of a game port.

When a plan is present, the boot hook replaces selected INET export table entries as the IOP registers the original library. INETCTL, RTINETB, DEV9 and SMAP still run their original guest code. The Windows socket table supports UDP, active TCP and passive TCP on the selected address. The guest uses its own integer handles. The scheduler retries pending nonblocking transfers on its timer and wakes the waiting IOP thread. Without a plan the runtime creates no socket table. The trace switch still works independently.

Confirmed by the native_lan_iop CTest against the actual IOP kernel: interface enumeration, IPv4 address byte order, invalid buffer rejection, ephemeral bind, UDP send and receive in both directions, sender source address, close and invalid handle, active and passive TCP exchange. A higher-priority IOP receiver slept while a second IOP thread ran and sent a datagram. The receiver then consumed that datagram. The Python fixture invokes the same plan reader on valid, malformed, inconsistent and oversized inputs.

Confirmed from the retail modules and the menu trace: INET 24 enumerates interface IDs. INET 25 controls an interface. Requests 2 and 3 return the vendor and description (SCE and Ethernet (Network Adaptor)). Request 9 returns the address as a 16-byte value containing a host-order IPv4 word at byte 4. In the game, INET 5 formatted that word as 127.0.0.2. Other controls, event transitions, socket flags, error mapping and timeout behavior have partial coverage. A successful loopback fixture does not establish race protocol compatibility.

## Two-game test

Two concurrent v2.00 processes used separate directories and fresh card images in private/slice515-lan-trace/pair-0 and pair-1. Their plans selected 127.0.0.2 and 127.0.0.3. In Arcade Mode both entered Multi-LAN Race, recognized the adapter, opened hardware settings, accepted a named profile with DHCP enabled and attempted to save it. Both stopped at the card-space dialog. Dismissing it returned to profile creation.

This first attempt (superseded by the sections below) failed. Confirmed in both log_connect.txt traces: NETCNF tried to open mc0:/BWNETCNF/BWNETCNF. The donor IOP file layer reported an unsupported device. NETCNF export 7 returned -16 on save. The normal game save on each test card succeeded earlier. The LAN configuration path needs its own IOP card-file integration before the host and guest can reach discovery. No game socket creation or discovery datagram was observed. Discovery port, broadcast pattern, joining, race synchronization and pause behavior remain unknown. Captures of the save attempt are in frames_connect/ and sheet_connect.png in each private directory.

The final game executable SHA-256 is e3968361e80a62a53dac212edd0f6f4bb12d7cd955fb10bda0e8012a6785ebc4. Both final runs reached the 15800-frame limit and repeated the save failure. The SHA-256 of log_final.txt is beb85beadc7d3f931ea6677c742ee8f5a589eb559647703ed0f94c3198fa39c5 for the host and b341a33ff9ac0eda85ceaaa5b31c09db7f078475e9b24460ae6de36807272f35 for the guest.

With both LAN variables unset, all 12 frame dumps (every 300 frames through 3600) matched the slice509 reference in slice510-boot-evidence byte for byte. Both runs ended at 17694839181 EE cycles. This covers the recorded first-boot sequence.

## NETCNF profile on the memory card

The donor IOP file layer answers only the host devices it knows ("unsupported device" for mc0:). NETCNF reads and writes
mc0:/BWNETCNF/BWNETCNF through ioman, and MCMAN registers the guest driver "mc" for that path (type 0x10000010, an extended
filesystem). With a plan present, native/lan_iop_files.cpp replaces the ioman entries with a bridge:

- AddDrv/DelDrv keep a table of guest drivers (init is called, a duplicate name is refused).
- open, close, read, write, lseek, ioctl, remove, mkdir, rmdir, dopen, dclose, dread, getstat, chstat, rename, sync and
  devctl on a registered device call the driver's own function on the calling IOP thread, then return its result. devctl
  takes seven driver arguments, so the bridge pushes a 32-byte frame with three stack arguments and restores sp after.
- Descriptors from the bridge start at 64, above the donor's range. Every other path and descriptor goes to the donor's
  original ioman code unchanged.

Without a plan the bridge is not installed. Confirmed on test cards only (private/slice516-lan-files): the profile was saved
(mkdir BWNETCNF, writes to BWNETCNF.tmp, rename to BWNETCNF, NETCNF 7 returned 0). After a reboot the game listed it again
("1 b"), so it can be opened from the card.

## Interface events and addresses

INETCTL waits for the interface with INET 39 (sceInetWaitInterfaceEvent: timeout in ms, -1 forever; 0 on an event, -500 on
timeout) and stops waiting with INET 40. It brings the interface up with INET 25 request 0x10004 and then polls request 8
(flags). Both are now native when a plan is present (Hypothesis for the exact flag meaning; the game accepted it):

| INET 25 request | Answer |
| --- | --- |
| 8, flags | 0x490 while down; 0x493 (0x1 up, 0x2 running) after 0x10004 |
| 0x10004, bring up | 0, marks the interface up and signals one event |
| 9, address | the plan's local address |
| 10, mask | the Windows adapter's mask |
| 11, broadcast | address OR NOT mask (127.255.255.255 on loopback) |
| 0x11001 | -512, as before; the game continues |

After the event INETCTL printed "(ID=1) [ 127.0.0.2 ]" and the game left "Connecting...".

## Windows socket behaviour

- A datagram to the broadcast address goes, as unicast copies, to every plan peer and then to the local address. Windows
  delivered a loopback broadcast to only one of the bound sockets, so the peers did not hear each other. The local copy
  matches a real LAN, where a sender hears its own broadcast.
- UDP sockets turn off SIO_UDP_CONNRESET. Without it, an ICMP "port unreachable" from a peer that has not bound yet made
  the next recvfrom fail with WSAECONNRESET, and the game saw a storm of -508 receive errors.

## Entering the lobby: EE translation coverage

The Multi-LAN Race path halted three times with "no translated code" (0x0051B858, 0x00522348, 0x00520CF0). These are
functions reached through tables built by lui+addiu far apart, through register copies, or after nop padding.
scripts/spec2_entry_seeds.py gained a --target v200 mode, lui propagation through move/addiu/ori, and padding-tolerant
function starts. It found 18 new candidates; 15 were added to the 1,105 accepted seeds, and 3 data addresses at 0x617xxx
were excluded (entries-lan3.txt, 1,120 seeds, SHA-256 de586399...320c).

Regenerated units: 1,273,131 instructions, 138,903 entries, 0 rejected seeds. camera360_units.py refused unit_00CE because
the new entries renumber its switch, so it now has --allow-reseeded. That option records each such unit with both hashes in
the receipt. The plain library slice528 has SHA-256 f0ab770f...b2f6; the game slice529 has SHA-256 758f0e68...94d5. Both
are local and not pinned.

## Two games in the same lobby

Required in the game: on one console, LAN Settings (Options > Arcade Mode > LAN Settings) has Host = Yes and No. of
Players = 2; the other console keeps Host = No. With both on No, each waits for a host forever.

Confirmed (private/slice516-lan-files, log_h12.txt SHA-256 62b3525d...716d and log_g12.txt bdcfdda4...aaf): host
127.0.0.2 and guest 127.0.0.3 both reached Course Select together. All lobby traffic used one UDP socket on port 3658. The
host also opened UDP port 5000, which carried nothing yet.

| Direction | Sizes (bytes) | Pattern |
| --- | --- | --- |
| guest -> broadcast | 20 | announce about every 1.5 s of game time (74 times) |
| host -> broadcast | 6 | announce (11 times) |
| both -> broadcast | 14, 16, 21, 64 | a few, around the join |
| both -> peer | 16 | about 40 each way, steady exchange |
| both -> peer | 6, 8, 10, 12, 18 | short control messages |
| host -> guest | 94 to 589 | room data (7 messages) |
| guest -> host | 46 to 402 | room data (12 messages) |

## A short race, a pause and a lost peer

Two headless runs of slice529 on test cards, Cross pressed every 300 frames after the join (logs in private/slice516-lan-files:
log_h13.txt f479d9c1...a7, log_g13.txt 2dd7bdfd...86, log_h14.txt bec656af...2b, log_g14.txt aa31ac13...77; frame dumps in
frames_h13/g13/h14/g14). The trace stops after 200,000 lines, so the packet counts below cover the first part of each race.

- **Race (Confirmed).** Both games raced on Fuji Speedway 90's with the Toyota MR-S, 2 laps. Each shows the other's car on
  track, and the positions agree (host 2nd while the guest is 1st, then the reverse).
- **Shared clock (Confirmed).** Sorted by wall time, the dumps of both games read one rising race clock. Host frame 15000
  and guest frame 21300 were both written at 11:53:14.2 and both show 1'16.033. The race clock ran at about wall-clock speed
  (32.7 s of race time in 32.1 s of wall time on the host). The headless processes ran faster than 60 VBlanks per second,
  so the race is paced by real time or by the exchange, not by the local frame count (Hypothesis: by the exchange).
- **Race traffic (Confirmed).** UDP port 5000 (the host's second socket), unicast between the two addresses. 74 bytes is the
  most common size, then 146, 218, 290, 362, 434 and 506 (74 plus a multiple of 72, so probably several 72-byte records in
  one datagram; Hypothesis). There are also small 6 to 68-byte messages. Each send count on one side matches the receive
  count on the other, to within a few.
- **Pause (Confirmed).** Start on the guest at 11:53:12 opened "Paused: CONTINUE / EXIT" on the guest and on the host at
  once. The shared clock stopped at 1'16.033 on both. CONTINUE on the guest resumed both games about 34 s later, and the
  clock went on from the same value. The guest's first Start, at frame 18000, and its first CONTINUE presses had no effect.
  Short scripted presses may be missed while the race waits on the network (Hypothesis); the owner's keyboard test will
  show it.
- **Lost peer (Confirmed).** When the guest process reached its frame limit and closed, the host left the race 2 to 10 s
  later, took the interface down (INET 25 request 0x10001, -512 as before) and went back to the Arcade menu. It then started
  an ordinary single-player race with no fault.

## Owner test on one PC

private/slice516-lan-files/two-windows.cmd opens two windowed slice529 games: host 127.0.0.2 and guest 127.0.0.3. Each
window gets its own copy of a test card (window-host.ps2 from the Host = Yes card, window-guest.ps2 from the guest card).
The logs go to window-*.log. In each window: Arcade Mode > Multi-LAN Race > the saved network configuration > Connect.
Keyboard input goes to the focused window. A gamepad may drive both windows at once (XInput is read by each process).

## LAN off

Confirmed with the slice529 game and both LAN variables unset: all 12 frame dumps (every 300 frames through 3600) are byte
identical to the slice510 reference, and the run ended at 17694839181 EE cycles, as before. This includes the new EE
library with the extra entries.

## Automated checks

native_lan_iop (CTest) now also covers:

- the interface flags before and after 0x10004, and the broadcast address;
- INET 39 with a pending event and with timeout 0;
- a thread waiting forever that INET 40 releases, and a 5 ms wait that times out;
- a broadcast that reaches the peer;
- the file bridge with a fake guest driver: AddDrv, a duplicate name, open, read, devctl with stack arguments and sp
  restored, close, a path on a device nobody registered, and no bridge without a plan.

test_camera360_units covers --allow-reseeded. Results on this PC: CTest 302 of 304 not failed (one of them skipped). The two failures are native_mtvu_ring and
native_mtvu_journal, which time out here; they time out the same way on the slice509 pre-LAN build. Python: 798 OK.
