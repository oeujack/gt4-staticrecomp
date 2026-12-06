// TASK-175: LAN play on the IOP side (native/lan_iop.hpp).
#include "lan_iop.hpp"

#include "iop/kernel.hpp"

#include <cstdarg>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <set>
#include <vector>

namespace gt4::lan {

namespace kernel = ps2::iop::kernel;
using ps2::iop::Cpu;

namespace {

Counters g_counters;
std::map<std::pair<std::string, std::uint32_t>, std::uint32_t> g_hle_ids;

std::uint32_t argument(const Cpu &c, int index) {
  if (index < 4) return c.r[4 + index];
  return ps2::iop::ram32(c.r[29] + 16u + static_cast<std::uint32_t>(index - 4) * 4u);
}

// ---------------------------------------------------------------------------------------------------------------------
// Phase 1: the trace. Every export of the traced guest libraries is routed through an HLE trap that logs the call and
// continues into the guest function; the guest's return comes back through a second trap that logs v0. The guest code
// itself runs unchanged.

const std::set<std::string> kTracedLibraries = {"inet", "inetctl", "netcnf", "netdev", "dev9", "smap"};
constexpr int kTraceArguments = 7;
constexpr std::uint32_t kTraceDumpBytes = 32;

struct PendingTraceCall {
  std::string label;
  std::uint32_t return_address;
  std::uint32_t arguments[kTraceArguments];
};

std::map<int, std::vector<PendingTraceCall>> g_trace_stacks;  // per IOP thread id
std::uint32_t g_trace_return_stub = 0;
std::uint64_t g_trace_lines = 0;
constexpr std::uint64_t kTraceLineLimit = 200000;

bool looks_like_iop_pointer(std::uint32_t value) {
  const std::uint32_t physical = value & 0x1FFFFFFFu;
  return physical >= 0x00001000u && physical + kTraceDumpBytes <= ps2::iop::kRamSize && (value >> 29) <= 5;
}

std::string hex_bytes(std::uint32_t address) {
  std::string text;
  char byte[4];
  for (std::uint32_t i = 0; i < kTraceDumpBytes; ++i) {
    std::snprintf(byte, sizeof byte, "%02x", *ps2::iop::ram_ptr(address + i));
    text += byte;
  }
  return text;
}

int current_thread_id() {
  const kernel::Thread *thread = kernel::current();
  return thread ? thread->id : 0;
}

void trace_line(const char *format, ...) {
  if (++g_trace_lines > kTraceLineLimit) return;
  va_list list;
  va_start(list, format);
  std::vfprintf(stderr, format, list);
  va_end(list);
}

void trace_dump_pointers(const char *when, const std::uint32_t *arguments) {
  for (int i = 0; i < kTraceArguments; ++i) {
    if (!looks_like_iop_pointer(arguments[i])) continue;
    trace_line("[lan-trace]   %s arg%d @%08X: %s\n", when, i, arguments[i], hex_bytes(arguments[i]).c_str());
  }
}

void trace_return(Cpu &c) {
  auto &stack = g_trace_stacks[current_thread_id()];
  if (stack.empty()) {
    kernel::fault("LAN trace return without a pending call");
    return;
  }
  const PendingTraceCall call = stack.back();
  stack.pop_back();
  trace_line("[lan-trace] ret  %s -> %d (0x%08X) thread %d t=%llu\n", call.label.c_str(), static_cast<std::int32_t>(c.r[2]),
             c.r[2], current_thread_id(), static_cast<unsigned long long>(kernel::now()));
  trace_dump_pointers("out", call.arguments);
  c.pc = call.return_address;
  c.npc = call.return_address + 4;
}

void wrap_library_exports(const std::string &library, std::uint32_t table) {
  // Export table layout (as the kernel's import linker reads it): entries start at table + 20, ending with a zero word.
  for (std::uint32_t index = 0; index < 256; ++index) {
    const std::uint32_t slot = table + 20u + index * 4u;
    const std::uint32_t target = ps2::iop::ram32(slot);
    if (target == 0) break;
    if (index < 4) continue;  // module start/stop/reserved entries are not library calls
    const std::string label = library + ":" + std::to_string(index);
    const std::uint32_t stub = kernel::hle_stub([label, target](Cpu &c) {
      ++g_counters.calls;
      PendingTraceCall call{label, c.pc, {}};  // the interpreter already set pc to the caller's return address
      for (int i = 0; i < kTraceArguments; ++i) call.arguments[i] = argument(c, i);
      trace_line("[lan-trace] call %s(%08X, %08X, %08X, %08X | %08X, %08X, %08X) ra 0x%08X thread %d t=%llu\n",
                 label.c_str(), call.arguments[0], call.arguments[1], call.arguments[2], call.arguments[3],
                 call.arguments[4], call.arguments[5], call.arguments[6], call.return_address, current_thread_id(),
                 static_cast<unsigned long long>(kernel::now()));
      trace_dump_pointers("in ", call.arguments);
      g_trace_stacks[current_thread_id()].push_back(call);
      c.r[31] = g_trace_return_stub;
      c.pc = target;
      c.npc = target + 4;
    });
    ps2::iop::set_ram32(slot, stub);
  }
  trace_line("[lan-trace] library %s at 0x%08X wrapped\n", library.c_str(), table);
}

void install_trace() {
  g_trace_stacks.clear();
  g_trace_lines = 0;
  g_trace_return_stub = kernel::hle_stub(trace_return);
  // loadcore #6 RegisterLibraryEntries, with the donor's own behaviour (runtime/src/iop/libs.cpp) plus the wrapping of
  // the traced libraries before any later module links against them.
  ps2::iop::register_hle("loadcore", 6, [](Cpu &c) {
    const std::uint32_t table = argument(c, 0);
    char raw[9] = {};
    std::memcpy(raw, ps2::iop::ram_ptr(table + 12), 8);
    if (kTracedLibraries.count(raw)) wrap_library_exports(raw, table);
    kernel::register_library(raw, table);
    c.r[2] = 0;
  });
  std::fprintf(stderr, "[lan] trace of the guest network libraries on (GT4_LAN_TRACE)\n");
}

}  // namespace

bool options_from_environment(IopOptions &options, std::string &error) {
  options = IopOptions{};
  if (const char *trace = std::getenv("GT4_LAN_TRACE")) options.trace = std::strcmp(trace, "1") == 0;
  const char *path = std::getenv("GT4_LAN_PLAN");
  if (path == nullptr || *path == '\0') return true;
  Plan plan;
  if (!load_plan_file(path, plan, error)) return false;
  options.plan = std::move(plan);
  return true;
}

void install_after_iop_boot() {
  IopOptions options;
  std::string error;
  if (!options_from_environment(options, error)) {
    std::fprintf(stderr, "[lan] LAN start plan refused: %s\n", error.c_str());
    std::fflush(stderr);
    std::exit(3);
  }
  install(options);
}

void install(const IopOptions &options) {
  g_counters = Counters{};
  g_hle_ids.clear();
  if (options.trace) install_trace();
  if (options.plan) {
    std::fprintf(stderr, "[lan] LAN transport requested for %s, but the native inet services are not built yet\n",
                 format_ipv4(options.plan->local_address).c_str());
  }
}

std::uint32_t hle_id(const char *library, std::uint32_t ordinal) {
  const auto found = g_hle_ids.find({library, ordinal});
  return found == g_hle_ids.end() ? UINT32_MAX : found->second;
}

Counters counters() { return g_counters; }

}  // namespace gt4::lan
