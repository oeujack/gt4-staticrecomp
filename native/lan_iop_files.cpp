// TASK-175: IOP file calls on devices that guest modules register with ioman (native/lan_iop_files.hpp).
//
// Why: the game's network configuration (NETCNF.IRX) reads and writes "mc0:/BWNETCNF/..." through the IOP's ioman. On a
// PS2, MCMAN.IRX registers the "mc" device with ioman AddDrv and ioman forwards each call to that driver. The donor's ioman
// HLE (runtime/src/iop/io.cpp) only knows cdrom and rom, and its AddDrv returns -1, so the profile save failed
// (netcnf #7 -16). This file keeps the donor untouched and, only while a LAN plan is active, re-registers the ioman
// entries: a call on a device a guest driver registered runs that driver's own function in the calling IOP thread (it may
// block on the card like any guest code); every other call does exactly what the donor's entry does.
#include "lan_iop_files.hpp"

#include "iop/io.hpp"
#include "iop/kernel.hpp"

#include <array>
#include <cctype>
#include <cstdio>
#include <cstring>
#include <map>
#include <string>
#include <vector>

namespace gt4::lan {

namespace kernel = ps2::iop::kernel;
using ps2::iop::Cpu;

namespace {

// ioman error values used by the donor (io.cpp) and returned unchanged here.
constexpr std::int32_t kNoEntry = -2;
constexpr std::int32_t kTooMany = -24;
constexpr std::int32_t kFailure = -1;

// Descriptors of guest-driver files start above the donor's range (3..63), so the two tables never collide.
constexpr int kFirstGuestFd = 64;
constexpr int kGuestFiles = 16;
constexpr std::uint32_t kFileStructBytes = 16;  // iop_file_t: mode, unit, device, privdata

// Positions of the functions in an iop_device_ops table (device + 16 points to it). The first 17 exist in every driver;
// the extended ones (rename and later) only when the device type has the extended-filesystem bit, as MCMAN's "mc" has
// (type 0x10000010, seen in the game's trace).
enum DeviceOp : std::uint32_t {
  kOpInit = 0, kOpDeinit, kOpFormat, kOpOpen, kOpClose, kOpRead, kOpWrite, kOpLseek, kOpIoctl, kOpRemove, kOpMkdir,
  kOpRmdir, kOpDopen, kOpDclose, kOpDread, kOpGetstat, kOpChstat, kOpRename, kOpChdir, kOpSync, kOpMount, kOpUmount,
  kOpLseek64, kOpDevctl, kOpCount
};
constexpr DeviceOp kFirstExtendedOp = kOpRename;
constexpr std::uint32_t kExtendedFilesystem = 0x10000000u;

enum class After { Plain, OpenFile, CloseFile, NameCall, AddDriver };

struct Slot {
  bool used = false;
  bool directory = false;
  std::uint32_t file = 0;  // guest address of this slot's iop_file_t
};

struct Pending {
  After after;
  int slot;
  std::uint32_t return_address;
  std::uint32_t device;      // AddDriver only
  std::string device_name;   // AddDriver only
  std::string label;         // for the GT4_LAN_TRACE line
  std::uint32_t restore_sp = 0;  // non-zero: the call ran on a frame below the caller's stack (stack arguments)
};

std::map<std::string, std::uint32_t> g_drivers;  // device name (lower case, no unit) -> iop_device_t
std::array<Slot, kGuestFiles> g_slots;
std::map<int, std::vector<Pending>> g_pending;  // per IOP thread id
std::uint32_t g_continue_stub = 0;
bool g_trace = false;
const char *const kOpNames[kOpCount] = {"init", "deinit", "format", "open", "close", "read", "write", "lseek", "ioctl",
                                        "remove", "mkdir", "rmdir", "dopen", "dclose", "dread", "getstat", "chstat",
                                        "rename", "chdir", "sync", "mount", "umount", "lseek64", "devctl"};
FileCounters g_file_counters;
std::map<std::uint32_t, std::uint32_t> g_ioman_ids;  // ordinal -> HLE id, for file_hle_id()

void register_ioman(std::uint32_t ordinal, ps2::iop::HleFunction function) {
  g_ioman_ids[ordinal] = ps2::iop::register_hle("ioman", ordinal, std::move(function));
}

std::uint32_t arg(const Cpu &c, int i) {
  return i < 4 ? c.r[4 + i] : ps2::iop::ram32(c.r[29] + 16u + static_cast<std::uint32_t>(i - 4) * 4u);
}

bool in_ram(std::uint32_t address, std::uint32_t length) {
  const std::uint32_t physical = address & 0x1FFFFFFFu;
  return physical != 0 && physical < ps2::iop::kRamSize && length <= ps2::iop::kRamSize - physical;
}

// "mc0:/BWNETCNF/BWNETCNF" -> device "mc", unit 0, name offset after the colon.
struct ParsedPath {
  std::string device;
  std::uint32_t unit = 0;
  std::uint32_t name_offset = 0;
};

bool parse_path(const std::string &path, ParsedPath &parsed) {
  const auto colon = path.find(':');
  if (colon == std::string::npos || colon == 0 || colon > 16) return false;
  std::size_t digits = colon;
  while (digits > 0 && std::isdigit(static_cast<unsigned char>(path[digits - 1]))) --digits;
  parsed.device.clear();
  for (std::size_t i = 0; i < digits; ++i) parsed.device += static_cast<char>(std::tolower(static_cast<unsigned char>(path[i])));
  parsed.unit = 0;
  for (std::size_t i = digits; i < colon; ++i) parsed.unit = parsed.unit * 10 + static_cast<std::uint32_t>(path[i] - '0');
  parsed.name_offset = static_cast<std::uint32_t>(colon + 1);
  return !parsed.device.empty() && colon - digits <= 3;
}

std::string hex(std::uint32_t value) {
  char text[9];
  std::snprintf(text, sizeof text, "%X", value);
  return text;
}

std::uint32_t device_function(std::uint32_t device, DeviceOp op) {
  const std::uint32_t ops = ps2::iop::ram32(device + 16);
  const bool extended = (ps2::iop::ram32(device + 4) & kExtendedFilesystem) != 0;
  if (op >= kFirstExtendedOp && !extended) return 0;
  if (!in_ram(ops, (extended ? kOpCount : kFirstExtendedOp) * 4)) return 0;
  const std::uint32_t function = ps2::iop::ram32(ops + op * 4);
  return in_ram(function, 4) ? function : 0;
}

int take_slot(bool directory) {
  for (int i = 0; i < kGuestFiles; ++i) {
    if (g_slots[i].used) continue;
    g_slots[i].used = true;
    g_slots[i].directory = directory;
    return i;
  }
  return -1;
}

void release_slot(int slot) {
  if (slot >= 0 && slot < kGuestFiles) g_slots[slot].used = false;
}

int slot_of_fd(std::int32_t fd) {
  const int slot = fd - kFirstGuestFd;
  if (slot < 0 || slot >= kGuestFiles || !g_slots[slot].used) return -1;
  return slot;
}

void fill_file(int slot, std::uint32_t mode, std::uint32_t unit, std::uint32_t device) {
  const std::uint32_t file = g_slots[slot].file;
  ps2::iop::set_ram32(file + 0, mode);
  ps2::iop::set_ram32(file + 4, unit);
  ps2::iop::set_ram32(file + 8, device);
  ps2::iop::set_ram32(file + 12, 0);
}

// Continues the calling thread inside the guest driver; the driver returns to g_continue_stub.
// Arguments after the fourth go on a new 32-byte frame below the caller's stack pointer (the caller's own argument area
// may be smaller than the driver function's); the stack pointer is restored when the driver returns.
bool call_driver(Cpu &c, std::uint32_t function, Pending pending, std::uint32_t a0, std::uint32_t a1 = 0,
                 std::uint32_t a2 = 0, std::uint32_t a3 = 0, const std::vector<std::uint32_t> &stack_arguments = {}) {
  const kernel::Thread *thread = kernel::current();
  if (!thread || kernel::in_interrupt() || !function || stack_arguments.size() > 4) return false;
  pending.return_address = c.pc;  // the interpreter set pc to the caller's return address before the HLE call
  if (!stack_arguments.empty()) {
    const std::uint32_t frame = (c.r[29] - 32u) & ~7u;
    if (!in_ram(frame, 32)) return false;
    pending.restore_sp = c.r[29];
    c.r[29] = frame;
    for (std::size_t i = 0; i < stack_arguments.size(); ++i)
      ps2::iop::set_ram32(frame + 16u + static_cast<std::uint32_t>(i) * 4u, stack_arguments[i]);
  }
  g_pending[thread->id].push_back(std::move(pending));
  c.r[4] = a0;
  c.r[5] = a1;
  c.r[6] = a2;
  c.r[7] = a3;
  c.r[31] = g_continue_stub;
  c.pc = function;
  c.npc = function + 4;
  ++g_file_counters.driver_calls;
  return true;
}

void driver_returned(Cpu &c) {
  const kernel::Thread *thread = kernel::current();
  auto &stack = g_pending[thread ? thread->id : 0];
  if (stack.empty()) {
    kernel::fault("ioman device return without a pending call");
    return;
  }
  const Pending pending = stack.back();
  stack.pop_back();
  const auto result = static_cast<std::int32_t>(c.r[2]);
  if (g_trace)
    std::fprintf(stderr, "[lan-io] %s -> %d (thread %d)\n", pending.label.c_str(), result, thread ? thread->id : 0);
  switch (pending.after) {
    case After::Plain: break;
    case After::OpenFile:
      if (result < 0) release_slot(pending.slot);
      else c.r[2] = static_cast<std::uint32_t>(kFirstGuestFd + pending.slot);
      break;
    case After::CloseFile:
    case After::NameCall: release_slot(pending.slot); break;
    case After::AddDriver:
      if (result < 0) {
        c.r[2] = static_cast<std::uint32_t>(kFailure);
      } else {
        g_drivers[pending.device_name] = pending.device;
        std::fprintf(stderr, "[lan] ioman device \"%s\" registered by a guest driver (0x%08X, type 0x%08X, ops 0x%08X)\n",
                     pending.device_name.c_str(), pending.device, ps2::iop::ram32(pending.device + 4),
                     ps2::iop::ram32(pending.device + 16));
        c.r[2] = 0;
      }
      break;
  }
  if (pending.restore_sp) c.r[29] = pending.restore_sp;
  c.pc = pending.return_address;
  c.npc = pending.return_address + 4;
}

// Looks up the guest driver for a path argument; false = not a guest device (the donor behaviour applies).
bool guest_device(std::uint32_t path_address, ParsedPath &parsed, std::uint32_t &device) {
  if (!in_ram(path_address, 1)) return false;
  if (!parse_path(ps2::iop::ram_string(path_address, 1024), parsed)) return false;
  const auto found = g_drivers.find(parsed.device);
  if (found == g_drivers.end()) return false;
  device = found->second;
  return true;
}

// open, dopen: allocate a slot, then run the driver's open/dopen.
void open_on_device(Cpu &c, std::uint32_t path, std::uint32_t mode, bool directory, std::uint32_t device,
                    const ParsedPath &parsed) {
  const int slot = take_slot(directory);
  if (slot < 0) {
    c.r[2] = static_cast<std::uint32_t>(kTooMany);
    return;
  }
  fill_file(slot, mode, parsed.unit, device);
  const std::uint32_t function = device_function(device, directory ? kOpDopen : kOpOpen);
  if (!call_driver(c, function, Pending{After::OpenFile, slot, 0, 0, {},
                   std::string(directory ? "dopen " : "open ") + ps2::iop::ram_string(path, 256) + " mode 0x" + hex(mode)}, g_slots[slot].file, path + parsed.name_offset,
                   mode)) {
    release_slot(slot);
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  }
}

// remove, mkdir, rmdir, getstat, chstat: a temporary file structure for the call.
void name_call(Cpu &c, DeviceOp op, std::uint32_t device, const ParsedPath &parsed, std::uint32_t path,
               std::uint32_t a2 = 0, std::uint32_t a3 = 0, const std::vector<std::uint32_t> &stack_arguments = {}) {
  const int slot = take_slot(false);
  if (slot < 0) {
    c.r[2] = static_cast<std::uint32_t>(kTooMany);
    return;
  }
  fill_file(slot, 0, parsed.unit, device);
  if (!call_driver(c, device_function(device, op), Pending{After::NameCall, slot, 0, 0, {},
                   std::string(kOpNames[op]) + " " + ps2::iop::ram_string(path, 256)}, g_slots[slot].file,
                   path + parsed.name_offset, a2, a3, stack_arguments)) {
    release_slot(slot);
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  }
}

// read, write, lseek, ioctl, dread, close, dclose on a guest-driver descriptor.
void descriptor_call(Cpu &c, int slot, DeviceOp op, After after, std::uint32_t a1 = 0, std::uint32_t a2 = 0) {
  const std::uint32_t file = g_slots[slot].file;
  const std::uint32_t device = ps2::iop::ram32(file + 8);
  if (!call_driver(c, device_function(device, op), Pending{after, slot, 0, 0, {},
                   std::string(kOpNames[op]) + " fd " + std::to_string(kFirstGuestFd + slot) + " 0x" + hex(a1) + " 0x" + hex(a2)}, file, a1, a2)) {
    if (after == After::CloseFile) release_slot(slot);
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  }
}

void count(const char * /* entry name, for reading */) { ++g_file_counters.calls; }

}  // namespace

void forget_device_files() { g_ioman_ids.clear(); }

void install_device_files(bool trace) {
  g_trace = trace;
  g_drivers.clear();
  g_pending.clear();
  g_file_counters = FileCounters{};
  g_ioman_ids.clear();
  const std::uint32_t files = kernel::kernel_alloc(kGuestFiles * kFileStructBytes);
  for (int i = 0; i < kGuestFiles; ++i) g_slots[i] = Slot{false, false, files + static_cast<std::uint32_t>(i) * kFileStructBytes};
  g_continue_stub = kernel::hle_stub(driver_returned);

  register_ioman(20, [](Cpu &c) {  // AddDrv(iop_device_t *)
    count("AddDrv");
    const std::uint32_t device = arg(c, 0);
    if (!in_ram(device, 20) || !in_ram(ps2::iop::ram32(device), 1)) {
      c.r[2] = static_cast<std::uint32_t>(kFailure);
      return;
    }
    std::string name = ps2::iop::ram_string(ps2::iop::ram32(device), 16);
    for (char &ch : name) ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
    if (name.empty() || g_drivers.count(name) || name == "cdrom" || name == "rom") {
      c.r[2] = static_cast<std::uint32_t>(kFailure);
      return;
    }
    // ioman calls the driver's init before it accepts the device.
    if (!call_driver(c, device_function(device, kOpInit), Pending{After::AddDriver, -1, 0, device, name, "init " + name}, device))
      c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  register_ioman(21, [](Cpu &c) {  // DelDrv(const char *name)
    count("DelDrv");
    std::string name = in_ram(arg(c, 0), 1) ? ps2::iop::ram_string(arg(c, 0), 16) : std::string();
    for (char &ch : name) ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
    c.r[2] = g_drivers.erase(name) ? 0u : static_cast<std::uint32_t>(kFailure);
  });

  register_ioman(4, [](Cpu &c) {  // open(path, flags)
    count("open");
    ParsedPath parsed;
    std::uint32_t device = 0;
    if (guest_device(arg(c, 0), parsed, device)) return open_on_device(c, arg(c, 0), arg(c, 1), false, device, parsed);
    c.r[2] = static_cast<std::uint32_t>(ps2::iop::io::open(ps2::iop::ram_string(arg(c, 0)), arg(c, 1)));
  });
  register_ioman(5, [](Cpu &c) {  // close(fd)
    count("close");
    const int slot = slot_of_fd(static_cast<std::int32_t>(arg(c, 0)));
    if (slot >= 0) {
      return descriptor_call(c, slot, g_slots[slot].directory ? kOpDclose : kOpClose, After::CloseFile);
    }
    c.r[2] = static_cast<std::uint32_t>(ps2::iop::io::close(static_cast<int>(arg(c, 0))));
  });
  register_ioman(6, [](Cpu &c) {  // read(fd, buffer, size)
    count("read");
    const int slot = slot_of_fd(static_cast<std::int32_t>(arg(c, 0)));
    if (slot >= 0) return descriptor_call(c, slot, kOpRead, After::Plain, arg(c, 1), arg(c, 2));
    // The donor's entry, unchanged.
    std::vector<std::uint8_t> buffer(arg(c, 2));
    const int n = ps2::iop::io::read(static_cast<int>(arg(c, 0)), buffer.data(), arg(c, 2));
    for (int i = 0; i < n; ++i) ps2::iop::write8(arg(c, 1) + static_cast<std::uint32_t>(i), buffer[static_cast<std::size_t>(i)]);
    c.r[2] = static_cast<std::uint32_t>(n);
  });
  register_ioman(7, [](Cpu &c) {  // write(fd, buffer, size)
    count("write");
    const int slot = slot_of_fd(static_cast<std::int32_t>(arg(c, 0)));
    if (slot >= 0) return descriptor_call(c, slot, kOpWrite, After::Plain, arg(c, 1), arg(c, 2));
    if (arg(c, 0) == 1 || arg(c, 0) == 2)
      std::fprintf(stderr, "[iop-tty] %s", ps2::iop::ram_string(arg(c, 1), arg(c, 2)).c_str());
    c.r[2] = static_cast<std::uint32_t>(ps2::iop::io::write(static_cast<int>(arg(c, 0)), nullptr, arg(c, 2)));
  });
  register_ioman(8, [](Cpu &c) {  // lseek(fd, offset, whence)
    count("lseek");
    const int slot = slot_of_fd(static_cast<std::int32_t>(arg(c, 0)));
    if (slot >= 0) return descriptor_call(c, slot, kOpLseek, After::Plain, arg(c, 1), arg(c, 2));
    c.r[2] = static_cast<std::uint32_t>(ps2::iop::io::seek(static_cast<int>(arg(c, 0)),
                                                          static_cast<std::int32_t>(arg(c, 1)), static_cast<int>(arg(c, 2))));
  });
  register_ioman(9, [](Cpu &c) {  // ioctl(fd, command, argument)
    count("ioctl");
    const int slot = slot_of_fd(static_cast<std::int32_t>(arg(c, 0)));
    if (slot >= 0) return descriptor_call(c, slot, kOpIoctl, After::Plain, arg(c, 1), arg(c, 2));
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  for (const auto &[ordinal, op] : {std::pair{10u, kOpRemove}, std::pair{11u, kOpMkdir}, std::pair{12u, kOpRmdir}}) {
    const DeviceOp device_op = op;
    register_ioman(ordinal, [device_op](Cpu &c) {  // remove / mkdir / rmdir(path)
      count("name");
      ParsedPath parsed;
      std::uint32_t device = 0;
      if (guest_device(arg(c, 0), parsed, device)) return name_call(c, device_op, device, parsed, arg(c, 0));
      c.r[2] = static_cast<std::uint32_t>(kFailure);
    });
  }
  register_ioman(13, [](Cpu &c) {  // dopen(path)
    count("dopen");
    ParsedPath parsed;
    std::uint32_t device = 0;
    if (guest_device(arg(c, 0), parsed, device)) return open_on_device(c, arg(c, 0), 0, true, device, parsed);
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  register_ioman(14, [](Cpu &c) {  // dclose(fd)
    count("dclose");
    const int slot = slot_of_fd(static_cast<std::int32_t>(arg(c, 0)));
    if (slot >= 0) return descriptor_call(c, slot, kOpDclose, After::CloseFile);
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  register_ioman(15, [](Cpu &c) {  // dread(fd, dirent)
    count("dread");
    const int slot = slot_of_fd(static_cast<std::int32_t>(arg(c, 0)));
    if (slot >= 0) return descriptor_call(c, slot, kOpDread, After::Plain, arg(c, 1));
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  register_ioman(16, [](Cpu &c) {  // getstat(path, stat)
    count("getstat");
    ParsedPath parsed;
    std::uint32_t device = 0;
    if (guest_device(arg(c, 0), parsed, device)) return name_call(c, kOpGetstat, device, parsed, arg(c, 0), arg(c, 1));
    // The donor's entry, unchanged.
    std::uint32_t mode = 0, size = 0;
    if (!ps2::iop::io::stat(ps2::iop::ram_string(arg(c, 0)), mode, size)) {
      c.r[2] = static_cast<std::uint32_t>(kNoEntry);
      return;
    }
    const std::uint32_t p = arg(c, 1);
    std::memset(ps2::iop::ram_ptr(p), 0, 40);
    ps2::iop::write32(p, mode);
    ps2::iop::write32(p + 8, size);
    c.r[2] = 0;
  });
  register_ioman(17, [](Cpu &c) {  // chstat(path, stat, mask)
    count("chstat");
    ParsedPath parsed;
    std::uint32_t device = 0;
    if (guest_device(arg(c, 0), parsed, device))
      return name_call(c, kOpChstat, device, parsed, arg(c, 0), arg(c, 1), arg(c, 2));
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  register_ioman(25, [](Cpu &c) {  // rename(old path, new path)
    count("rename");
    ParsedPath parsed, second;
    std::uint32_t device = 0, second_device = 0;
    if (guest_device(arg(c, 0), parsed, device) && guest_device(arg(c, 1), second, second_device) &&
        device == second_device)
      return name_call(c, kOpRename, device, parsed, arg(c, 0), arg(c, 1) + second.name_offset);
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  register_ioman(27, [](Cpu &c) {  // sync(device path, flag)
    count("sync");
    ParsedPath parsed;
    std::uint32_t device = 0;
    if (guest_device(arg(c, 0), parsed, device)) return name_call(c, kOpSync, device, parsed, arg(c, 0), arg(c, 1));
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  register_ioman(31, [](Cpu &c) {  // devctl(path, command, arg, arg length, buffer, buffer length)
    count("devctl");
    ParsedPath parsed;
    std::uint32_t device = 0;
    if (guest_device(arg(c, 0), parsed, device))
      return name_call(c, kOpDevctl, device, parsed, arg(c, 0), arg(c, 1), arg(c, 2), {arg(c, 3), arg(c, 4), arg(c, 5)});
    c.r[2] = static_cast<std::uint32_t>(kFailure);
  });
  std::fprintf(stderr, "[lan] ioman calls on guest-registered devices are forwarded to their drivers\n");
}

FileCounters file_counters() { return g_file_counters; }

std::uint32_t file_hle_id(std::uint32_t ordinal) {
  const auto found = g_ioman_ids.find(ordinal);
  return found == g_ioman_ids.end() ? UINT32_MAX : found->second;
}

}  // namespace gt4::lan
