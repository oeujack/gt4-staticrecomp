// TASK-175: LAN play on the IOP side (native/lan_iop.hpp).
#include "lan_sockets.hpp"
#include "lan_iop.hpp"
#include <memory>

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

std::uint32_t argument(const Cpu& c, int index) {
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
  const kernel::Thread* thread = kernel::current();
  return thread ? thread->id : 0;
}

void trace_line(const char* format, ...) {
  if (++g_trace_lines > kTraceLineLimit) return;
  va_list list;
  va_start(list, format);
  std::vfprintf(stderr, format, list);
  va_end(list);
}

void trace_dump_pointers(const char* when, const std::uint32_t* arguments) {
  for (int i = 0; i < kTraceArguments; ++i) {
    if (!looks_like_iop_pointer(arguments[i])) continue;
    trace_line("[lan-trace]   %s arg%d @%08X: %s\n", when, i, arguments[i], hex_bytes(arguments[i]).c_str());
  }
}

void trace_return(Cpu& c) {
  auto& stack = g_trace_stacks[current_thread_id()];
  if (stack.empty()) {
    kernel::fault("LAN trace return without a pending call");
    return;
  }
  const PendingTraceCall call = stack.back();
  stack.pop_back();
  trace_line("[lan-trace] ret  %s -> %d (0x%08X) thread %d t=%llu\n", call.label.c_str(),
             static_cast<std::int32_t>(c.r[2]), c.r[2], current_thread_id(),
             static_cast<unsigned long long>(kernel::now()));
  trace_dump_pointers("out", call.arguments);
  c.pc = call.return_address;
  c.npc = call.return_address + 4;
}

void wrap_library_exports(const std::string& library, std::uint32_t table) {
  // Export table layout (as the kernel's import linker reads it): entries start at table + 20, ending with a zero word.
  for (std::uint32_t index = 0; index < 256; ++index) {
    const std::uint32_t slot = table + 20u + index * 4u;
    if (slot > ps2::iop::kRamSize - 4) break;
    const std::uint32_t target = ps2::iop::ram32(slot);
    if (target == 0) break;
    if (index < 4) continue;  // module start/stop/reserved entries are not library calls
    const std::string label = library + ":" + std::to_string(index);
    const std::uint32_t stub = kernel::hle_stub([label, target](Cpu& c) {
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

std::unique_ptr<Sockets> sockets;
uint32_t local_ip, local_mask;
bool guest_range(uint32_t address, uint32_t length) {
  return address && address < ps2::iop::kRamSize && length <= ps2::iop::kRamSize - address;
}

struct Transfer {
  int id;
  uint32_t data, size, flags, address, port;
  bool receive, addressed;
};

// Return the byte count, or an INET error. -501 is internal to the retry path.
int transfer(const Transfer& t) {
  SOCKET s = sockets->get(t.id);
  if (s == INVALID_SOCKET) return -512;
  auto* data = reinterpret_cast<char*>(ps2::iop::ram_ptr(t.data));
  sockaddr_in peer{};
  peer.sin_family = AF_INET;
  int length = sizeof peer;
  int n;
  if (t.receive) {
    n = t.addressed ? recvfrom(s, data, t.size, 0, reinterpret_cast<sockaddr*>(&peer), &length)
                    : recv(s, data, t.size, 0);
    if (n >= 0 && t.addressed) {
      std::memset(ps2::iop::ram_ptr(t.address), 0, 16);
      ps2::iop::set_ram32(t.address + 4, ntohl(peer.sin_addr.s_addr));
      ps2::iop::set_ram32(t.port, ntohs(peer.sin_port));
    }
  } else if (t.addressed) {
    peer.sin_addr.s_addr = htonl(ps2::iop::ram32(t.address + 4));
    peer.sin_port = htons(static_cast<unsigned short>(t.port));
    n = sendto(s, data, t.size, 0, reinterpret_cast<sockaddr*>(&peer), length);
  } else {
    n = send(s, data, t.size, 0);
  }
  if (n == SOCKET_ERROR) return WSAGetLastError() == WSAEWOULDBLOCK ? -501 : -508;
  if (t.flags) ps2::iop::set_ram32(t.flags, 0);
  if (t.receive) {
    g_counters.bytes_received += n;
    if (t.addressed) ++g_counters.datagrams_received;
  } else {
    g_counters.bytes_sent += n;
    if (t.addressed) ++g_counters.datagrams_sent;
  }
  return n;
}

void retry_operation(int id, int tid, uint64_t deadline, std::function<int()> operation) {
  kernel::schedule(kernel::now() + kernel::usec_to_cycles(1000), [id, tid, deadline, operation] {
    auto* thread = kernel::thread(tid);
    if (!thread || thread->wait != kernel::kWaitHle || thread->wait_id != id) return;
    int result = operation();
    if (result == -501 && kernel::now() < deadline)
      retry_operation(id, tid, deadline, operation);
    else
      kernel::wake(*thread, result);
  });
}

int wait_if_pending(Cpu& c, int id, uint32_t timeout, int result, std::function<int()> operation) {
  if (result == -501 && timeout && kernel::current() && !kernel::in_interrupt()) {
    const auto tid = kernel::current()->id;
    kernel::block(c, kernel::kWaitHle, id);
    retry_operation(id, tid, timeout == UINT32_MAX ? UINT64_MAX : kernel::now() + kernel::usec_to_cycles(timeout),
                    operation);
    ++g_counters.blocked_waits;
  }
  return result;
}

int inet_call(unsigned ordinal, Cpu& c) {
  const auto a = c.r[4], b = c.r[5], d = c.r[6], e = c.r[7];
  switch (ordinal) {
    case 24:
      if (!a) return 1;
      if (!b) return 0;
      if (!guest_range(a, 4)) return -512;
      ps2::iop::set_ram32(a, 1);
      return 1;
    case 25:
      if (a != 1 && a != UINT32_MAX) return -512;
      if (!guest_range(d, e)) return -512;
      if ((b == 9 || b == 10) && e == 16) {
        std::memset(ps2::iop::ram_ptr(d), 0, 16);
        ps2::iop::set_ram32(d + 4, b == 9 ? local_ip : local_mask);
        return 0;
      }
      if (b >= 1 && b <= 3) {
        const char* value = b == 1 ? "smap" : (b == 2 ? "SCE" : "Ethernet (Network Adaptor)");
        const auto bytes = std::strlen(value) + 1;
        if (e < bytes) return -512;
        std::memcpy(ps2::iop::ram_ptr(d), value, bytes);
        return 0;
      }
      if (b == 8 && e == 4) {
        ps2::iop::set_ram32(d, 1168);
        return 0;
      }
      if (b == 0 && e == 9) {
        std::memcpy(ps2::iop::ram_ptr(d), "smap0\0\0\0", 9);
        return 0;
      }
      return -512;
    case 6: {
      if (!guest_range(a, 64)) return -512;
      auto kind = ps2::iop::ram32(a);
      if (kind > 2) return -512;
      auto port = ps2::iop::ram32(a + 4);
      for (unsigned offset : {8u, 16u, 20u, 28u, 32u, 36u, 40u, 44u, 48u, 52u, 56u, 60u})
        if (ps2::iop::ram32(a + offset)) return -512;
      if (!port) return -505;
      return sockets->create(kind, local_ip, port == UINT32_MAX ? 0 : port, ps2::iop::ram32(a + 12),
                             ps2::iop::ram32(a + 24));
    }
    case 7:
      return wait_if_pending(c, a, b, sockets->open(a), [a] { return sockets->open(a); });
    case 8:
      return sockets->close(a);
    default:
      break;
  }
  bool addressed = ordinal == 12 || ordinal == 13;
  bool receive = ordinal == 9 || ordinal == 12;
  if (!guest_range(c.r[29], addressed ? 28 : 20) || !guest_range(b, d) || (e && !guest_range(e, 4))) return -512;
  Transfer t{static_cast<int>(a), b, d, e, 0, 0, receive, addressed};
  if (addressed) {
    t.address = argument(c, 4);
    t.port = argument(c, 5);
    if (!guest_range(t.address, 16) || (receive ? !guest_range(t.port, 4) : t.port > 65535)) return -512;
  }
  int result = transfer(t);
  auto timeout = argument(c, addressed ? 6 : 4);
  return wait_if_pending(c, t.id, timeout, result, [t] { return transfer(t); });
}

void install_network_hooks(bool trace) {
  g_trace_stacks.clear();
  g_trace_lines = 0;
  if (trace) g_trace_return_stub = kernel::hle_stub(trace_return);
  // loadcore #6 RegisterLibraryEntries, with the donor's own behaviour (runtime/src/iop/libs.cpp) plus the wrapping of
  // the traced libraries before any later module links against them.
  g_hle_ids[{"loadcore", 6}] = ps2::iop::register_hle("loadcore", 6, [trace](Cpu& c) {
    const std::uint32_t table = argument(c, 0);
    if (!guest_range(table, 20)) {
      c.r[2] = -512;
      return;
    }
    char raw[9] = {};
    std::memcpy(raw, ps2::iop::ram_ptr(table + 12), 8);
    if (sockets && std::strcmp(raw, "inet") == 0) {
      if (!guest_range(table, 20 + 26 * 4)) {
        c.r[2] = -512;
        return;
      }
      for (unsigned ordinal : {6u, 7u, 8u, 9u, 10u, 12u, 13u, 24u, 25u}) {
        auto stub = kernel::hle_stub([ordinal](Cpu& cpu) {
          ++g_counters.calls;
          cpu.r[2] = inet_call(ordinal, cpu);
        });
        g_hle_ids[{"inet", ordinal}] = ps2::iop::ram32(stub) & 0x03ffffffu;
        ps2::iop::set_ram32(table + 20 + ordinal * 4, stub);
      }
    }
    if (trace && kTracedLibraries.count(raw)) wrap_library_exports(raw, table);
    kernel::register_library(raw, table);
    c.r[2] = 0;
  });
  if (trace) std::fprintf(stderr, "[lan] trace of the guest network libraries on (GT4_LAN_TRACE)\n");
}

}  // namespace

bool options_from_environment(IopOptions& options, std::string& error) {
  options = IopOptions{};
  if (const char* trace = std::getenv("GT4_LAN_TRACE")) options.trace = std::strcmp(trace, "1") == 0;
  const char* path = std::getenv("GT4_LAN_PLAN");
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

void install(const IopOptions& options) {
  g_counters = Counters{};
  g_hle_ids.clear();
  sockets.reset();
  if (options.plan) {
    local_ip = options.plan->local_address;
    sockets = std::make_unique<Sockets>();
    if (!sockets->subnet_mask(local_ip, local_mask)) {
      std::fprintf(stderr, "[lan] selected address %s is unavailable\n", format_ipv4(local_ip).c_str());
      std::exit(3);
    }
  }
  if (sockets || options.trace) install_network_hooks(options.trace);
}

std::uint32_t hle_id(const char* library, std::uint32_t ordinal) {
  const auto found = g_hle_ids.find({library, ordinal});
  return found == g_hle_ids.end() ? UINT32_MAX : found->second;
}

Counters counters() { return g_counters; }

}  // namespace gt4::lan
