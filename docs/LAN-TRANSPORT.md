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

Confirmed in both log_connect.txt traces: NETCNF tried to open mc0:/BWNETCNF/BWNETCNF. The donor IOP file layer reported an unsupported device. NETCNF export 7 returned -16 on save. The normal game save on each test card succeeded earlier. The LAN configuration path needs its own IOP card-file integration before the host and guest can reach discovery. No game socket creation or discovery datagram was observed. Discovery port, broadcast pattern, joining, race synchronization and pause behavior remain unknown. Captures of the save attempt are in frames_connect/ and sheet_connect.png in each private directory.

The final game executable SHA-256 is e3968361e80a62a53dac212edd0f6f4bb12d7cd955fb10bda0e8012a6785ebc4. Both final runs reached the 15800-frame limit and repeated the save failure. The SHA-256 of log_final.txt is beb85beadc7d3f931ea6677c742ee8f5a589eb559647703ed0f94c3198fa39c5 for the host and b341a33ff9ac0eda85ceaaa5b31c09db7f078475e9b24460ae6de36807272f35 for the guest.

With both LAN variables unset, all 12 frame dumps (every 300 frames through 3600) matched the slice509 reference in slice510-boot-evidence byte for byte. Both runs ended at 17694839181 EE cycles. This covers the recorded first-boot sequence.
