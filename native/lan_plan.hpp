// TASK-175: the LAN start plan the game reads when it is started for LAN play.
//
// The launcher's lobby (TASK-176, launcher/crates/gt4l-lan/src/start.rs `GameStartPlan`) writes the plan as JSON to a
// file and starts the game with GT4_LAN_PLAN=<that file>. The file is untrusted input: parse_plan() accepts exactly the
// GameStartPlan fields with the lobby's own limits (docs/LAN-LOBBY.md "Field limits"), refuses anything else (unknown
// or duplicate fields, wrong types, out-of-range numbers, non-unicast addresses, inconsistent host data, more than 6
// players, more than 64 KiB) and never throws. Addresses are kept as host-order 32-bit values (a.b.c.d = a << 24 | ...).
#pragma once

#include <cstdint>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace gt4::lan {

inline constexpr std::size_t kMaxPlanBytes = 64 * 1024;
inline constexpr std::size_t kMaxPlayers = 6;
inline constexpr std::size_t kMaxNameCharacters = 24;
inline constexpr std::size_t kMaxRaceEntries = 8;

struct PlanPeer {
  std::uint8_t slot = 0;
  std::string name;
  std::uint32_t address = 0;
  bool is_host = false;
};

struct Plan {
  std::uint64_t lobby_id = 0;
  std::uint64_t start_id = 0;
  std::uint32_t local_address = 0;
  std::uint8_t local_slot = 0;
  std::string local_name;
  bool is_host = false;
  std::uint32_t host_address = 0;
  std::uint16_t game_port = 0;
  std::vector<PlanPeer> peers;                             // slot order
  std::vector<std::pair<std::string, std::string>> race;  // key order
};

// Parses and validates. On failure returns false and a one-line reason naming the field.
bool parse_plan(std::string_view json, Plan &plan, std::string &error);

// Reads the file (at most kMaxPlanBytes + 1 bytes are read) and parses it.
bool load_plan_file(const std::string &path, Plan &plan, std::string &error);

// "a.b.c.d" <-> host-order value. parse_ipv4 accepts exactly four decimal parts 0-255 without leading zeros.
bool parse_ipv4(std::string_view text, std::uint32_t &address);
std::string format_ipv4(std::uint32_t address);

// Unicast in the sense of the lobby: not 0.0.0.0, not 255.255.255.255, not multicast (224.0.0.0/4).
bool is_unicast(std::uint32_t address);

}  // namespace gt4::lan
