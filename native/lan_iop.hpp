// TASK-175: LAN play on the IOP side.
//
// Two independent switches, both off by default:
//   GT4_LAN_TRACE=1        diagnostic trace of every call into the guest network libraries (inet, inetctl, netcnf,
//                          netdev, dev9, smap): ordinal, arguments, a few bytes behind pointer arguments, return value.
//                          The guest modules still run; the trace only observes (docs/LAN-TRANSPORT.md, phase 1).
//   GT4_LAN_PLAN=<path>    LAN transport: the IOP modules INET and INETCTL are replaced by native services that answer
//                          the `inet` and `inetctl` library calls of RTINETB with host sockets (Winsock), bound to the
//                          address of the start plan (native/lan_plan.hpp). DEV9 and SMAP keep their "no device" path.
// With neither variable set, install_after_iop_boot() registers nothing and the IOP is exactly the IOP of a build
// without this file.
#pragma once

#include "lan_plan.hpp"

#include <cstdint>
#include <optional>
#include <string>

namespace gt4::lan {

struct IopOptions {
  bool trace = false;
  std::optional<Plan> plan;  // set: the native inet/inetctl services are installed
};

// Reads GT4_LAN_TRACE and GT4_LAN_PLAN. Returns false (with a message) when the plan file is missing or invalid; the
// caller then stops the start, so a broken plan never falls back silently to an offline game that looks like LAN.
bool options_from_environment(IopOptions &options, std::string &error);

// Called once after each IOP kernel reset (native/boot_hook.cpp). A refused plan stops the process with exit code 3.
void install_after_iop_boot();

// Installs the services for explicit options (fixtures call this after ps2::iop::reset()).
void install(const IopOptions &options);

// The HLE id the IOP kernel gave to library:ordinal when install() registered it, or UINT32_MAX (fixtures place an
// HLE trap word with it to call the service from guest code).
std::uint32_t hle_id(const char *library, std::uint32_t ordinal);

// Counters for the F8 report and the fixtures.
struct Counters {
  std::uint64_t calls = 0;
  std::uint64_t datagrams_sent = 0;
  std::uint64_t datagrams_received = 0;
  std::uint64_t bytes_sent = 0;
  std::uint64_t bytes_received = 0;
  std::uint64_t blocked_waits = 0;
  std::uint64_t refused_arguments = 0;
};
Counters counters();

}  // namespace gt4::lan
