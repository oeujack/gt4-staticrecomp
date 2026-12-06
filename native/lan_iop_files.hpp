// TASK-175: ioman calls on devices that guest IOP modules register (MCMAN's "mc"), forwarded to the guest driver.
// Installed only while a LAN plan is active (native/lan_iop.cpp); without a plan the donor's ioman entries stay as they are.
#pragma once

#include <cstdint>

namespace gt4::lan {

// Re-registers ioman #4-#17, #20 and #21. Call after the IOP kernel reset, before guest modules load.
// Forgets the ids of an earlier install (lan::install calls it first; without a plan nothing is installed again).
void forget_device_files();
void install_device_files(bool trace);  // trace: one [lan-io] line per forwarded call (GT4_LAN_TRACE)

struct FileCounters {
  std::uint64_t calls = 0;         // ioman entries taken through this file
  std::uint64_t driver_calls = 0;  // of those, the ones forwarded to a guest driver
};
FileCounters file_counters();
// The HLE id install_device_files() gave to ioman:ordinal, or UINT32_MAX (fixtures call the services through it).
std::uint32_t file_hle_id(std::uint32_t ordinal);

}  // namespace gt4::lan
