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

The proposed start-plan delivery uses GT4_LAN_PLAN pointing to a GameStartPlan JSON file. The current build parses the file but has no Winsock transport. Peer discovery, packet captures, race synchronization and switch-off identity gates are pending.
