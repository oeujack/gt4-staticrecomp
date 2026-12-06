#include "lan_iop.hpp"
#include "lan_iop_files.hpp"
#include "lan_sockets.hpp"
#include "iop/kernel.hpp"
#include <cstdio>
#include <cstring>
#include <functional>
#include <string>
#include <vector>

namespace iop = ps2::iop;
namespace lan = gt4::lan;
namespace kernel = iop::kernel;

#define CHECK(condition)                                                     \
  do {                                                                       \
    if (!(condition)) {                                                      \
      std::fprintf(stderr, "failed at line %d: %s\n", __LINE__, #condition); \
      return 1;                                                              \
    }                                                                        \
  } while (false)

// The NETCNF file bridge (native/lan_iop_files.hpp): a guest driver registered with AddDrv receives the ioman calls for
// its device, including devctl with three arguments on the stack; a path on any other device keeps the donor's answer.
// Each step is an HLE stub that sets its arguments and the next step as the return address, so a call that the bridge
// forwards to a driver function (also HLE stubs here) continues there with the result in v0.
int device_file_checks() {
  iop::reset();
  lan::IopOptions options;
  options.plan.emplace();
  options.plan->local_address = 0x7f000002;
  lan::install(options);
  CHECK(lan::file_hle_id(20) != UINT32_MAX && lan::file_hle_id(31) != UINT32_MAX);
  const std::uint32_t area = kernel::alloc(1024);
  const std::uint32_t device = area, ops = area + 32, name = area + 160, path = area + 176, control = area + 208;
  const std::uint32_t buffer = area + 224, argument = area + 256, missing = area + 272;
  std::memcpy(iop::ram_ptr(name), "fk", 3);
  std::memcpy(iop::ram_ptr(path), "fk0:/dir/file", 14);
  std::memcpy(iop::ram_ptr(control), "fk0:", 5);
  std::memcpy(iop::ram_ptr(missing), "nodev0:/x", 10);
  std::vector<std::string> driver_calls;
  auto driver = [&](const char* label, std::int32_t result, std::function<void(iop::Cpu&)> look = {}) {
    return kernel::hle_stub([&, label, result, look](iop::Cpu& c) {
      driver_calls.push_back(label);
      if (look) look(c);
      c.r[2] = static_cast<std::uint32_t>(result);
    });
  };
  std::string opened_name, devctl_seen;
  std::uint32_t driver_sp = 0;
  iop::set_ram32(device + 0, name);
  iop::set_ram32(device + 4, 0x10000010);  // extended filesystem, as MCMAN's "mc"
  iop::set_ram32(device + 16, ops);
  for (std::uint32_t op = 0; op < 24; ++op) iop::set_ram32(ops + op * 4, driver("unexpected", -1));
  iop::set_ram32(ops + 0 * 4, driver("init", 0));
  iop::set_ram32(ops + 3 * 4, driver("open", 0, [&](iop::Cpu& c) { opened_name = iop::ram_string(c.r[5], 64); }));
  iop::set_ram32(ops + 4 * 4, driver("close", 0));
  iop::set_ram32(ops + 5 * 4, driver("read", 8, [&](iop::Cpu& c) { std::memcpy(iop::ram_ptr(c.r[5]), "BWNETCNF", 8); }));
  iop::set_ram32(ops + 23 * 4, driver("devctl", 1024, [&](iop::Cpu& c) {
    driver_sp = c.r[29];
    devctl_seen = "'" + iop::ram_string(c.r[5], 16) + "' " + std::to_string(c.r[6]) + " " + std::to_string(c.r[7]) + " " +
                  std::to_string(iop::ram32(c.r[29] + 16)) + " " + std::to_string(iop::ram32(c.r[29] + 20)) + " " +
                  std::to_string(iop::ram32(c.r[29] + 24));
  }));
  std::vector<std::int32_t> results;
  std::uint32_t caller_sp = 0, sp_after_devctl = 0;
  std::int32_t fd = -1;
  bool finished = false;
  std::vector<std::uint32_t> steps(8);
  auto step = [&](int index, std::function<void(iop::Cpu&)> body) {
    steps[index] = kernel::hle_stub([&, index, body](iop::Cpu& c) {
      if (index > 0) results.push_back(static_cast<std::int32_t>(c.r[2]));
      body(c);
    });
  };
  auto call_next = [&](iop::Cpu& c, int next, std::uint32_t ordinal) {
    c.pc = steps[next];
    c.npc = steps[next] + 4;
    iop::call_hle(c, lan::file_hle_id(ordinal));
  };
  std::uint32_t thread_exit = 0;  // the bridge points ra at its continuation stub, so step 7 returns here itself
  step(0, [&](iop::Cpu& c) { thread_exit = c.pc; c.r[4] = device; call_next(c, 1, 20); });                      // AddDrv -> init
  step(1, [&](iop::Cpu& c) { c.r[4] = device; call_next(c, 2, 20); });                      // the same name again
  step(2, [&](iop::Cpu& c) { c.r[4] = path; c.r[5] = 1; call_next(c, 3, 4); });             // open
  step(3, [&](iop::Cpu& c) {                                                                 // read 8 bytes
    fd = static_cast<std::int32_t>(c.r[2]);
    c.r[4] = c.r[2]; c.r[5] = buffer; c.r[6] = 8; call_next(c, 4, 6);
  });
  step(4, [&](iop::Cpu& c) {                                                                 // devctl(fk0:, 0x5001, ...)
    caller_sp = c.r[29] - 64;
    c.r[29] = caller_sp;
    iop::set_ram32(caller_sp + 16, buffer);
    iop::set_ram32(caller_sp + 20, 16);
    c.r[4] = control; c.r[5] = 0x5001; c.r[6] = argument; c.r[7] = 4; call_next(c, 5, 31);
  });
  step(5, [&](iop::Cpu& c) { sp_after_devctl = c.r[29]; c.r[4] = static_cast<std::uint32_t>(fd); call_next(c, 6, 5); });
  step(6, [&](iop::Cpu& c) { c.r[4] = missing; c.r[5] = 1; call_next(c, 7, 4); });          // not a guest device
  step(7, [&](iop::Cpu& c) {
    finished = true;
    c.pc = thread_exit;
    c.npc = thread_exit + 4;
  });
  const int thread = kernel::create_thread(steps[0], 4096, 30, 0, 0, 0);
  CHECK(thread > 0);
  kernel::start_thread(thread, 0);
  for (int attempt = 0; attempt < 100 && !finished; ++attempt) iop::run(1000000);
  CHECK(finished && results.size() == 7);
  CHECK(results[0] == 0 && results[1] < 0);   // registered, then the duplicate refused
  CHECK(results[2] >= 64 && fd == results[2]);  // a bridge descriptor, above the donor's 3..63
  CHECK(results[3] == 8 && std::memcmp(iop::ram_ptr(buffer), "BWNETCNF", 8) == 0);
  CHECK(results[4] == 1024 && sp_after_devctl == caller_sp && driver_sp < caller_sp);
  CHECK(results[5] == 0 && results[6] < 0);
  CHECK(opened_name == "/dir/file");
  CHECK(devctl_seen == "'' 20481 " + std::to_string(argument) + " 4 " + std::to_string(buffer) + " 16");
  CHECK((driver_calls == std::vector<std::string>{"init", "open", "read", "devctl", "close"}));
  // Without a plan the bridge is not installed: ioman stays the donor's.
  iop::reset();
  lan::install(lan::IopOptions{});
  CHECK(lan::file_hle_id(4) == UINT32_MAX);
  return 0;
}

int main(int argc, char** argv) {
  if (argc == 2) {
    lan::Plan plan;
    std::string error;
    return lan::load_plan_file(argv[1], plan, error) ? 0 : 1;
  }
  iop::reset();
  lan::IopOptions options;
  lan::install(options);
  CHECK(lan::hle_id("loadcore", 6) == UINT32_MAX);
  options.plan.emplace();
  options.plan->local_address = 0x7f000002;
  options.plan->peers.push_back(lan::PlanPeer{1, "Player1", 0x7f000003, false});
  lan::install(options);
  auto table = kernel::alloc(256);
  std::memcpy(iop::ram_ptr(table + 12), "inet", 5);
  iop::Cpu cpu{};
  cpu.r[4] = table;
  iop::call_hle(cpu, lan::hle_id("loadcore", 6));
  auto mem = kernel::alloc(512);
  auto call = [&](unsigned ordinal, uint32_t a, uint32_t b = 0, uint32_t c = 0, uint32_t d = 0) {
    cpu.r[4] = a;
    cpu.r[5] = b;
    cpu.r[6] = c;
    cpu.r[7] = d;
    cpu.r[29] = mem + 256;
    iop::call_hle(cpu, lan::hle_id("inet", ordinal));
    return static_cast<int32_t>(cpu.r[2]);
  };
  CHECK(call(24, mem, 1) == 1 && iop::ram32(mem) == 1);
  CHECK(call(25, 1, 9, mem, 16) == 0 && iop::ram32(mem + 4) == 0x7f000002);
  CHECK(call(25, 1, 9, iop::kRamSize - 4, 16) < 0);
  CHECK(call(6, iop::kRamSize - 1) < 0);
  // The interface is down until INETCTL brings it up (request 0x10004); bit 0x2 (running) and 0x1 (up) then appear in
  // the flags (request 8), request 11 answers the broadcast address, and INET 39 reports the change once.
  CHECK(call(25, 1, 8, mem, 4) == 0 && iop::ram32(mem) == 0x490);
  CHECK(call(39, 0) == -500);
  CHECK(call(25, 1, 0x10004, 0, 0) == 0);
  CHECK(call(25, 1, 8, mem, 4) == 0 && iop::ram32(mem) == 0x493);
  CHECK(call(25, 1, 11, mem, 16) == 0 && iop::ram32(mem + 4) == 0x7fffffff);
  CHECK(call(39, UINT32_MAX) == 0);
  CHECK(call(39, 0) == -500);
  CHECK(call(25, 1, 0x11001, 0, 0) == -512);  // a request the game sends after 0x10004 and that stays unanswered
  std::memset(iop::ram_ptr(mem), 0, 64);
  iop::set_ram32(mem + 4, UINT32_MAX);
  int id = call(6, mem);
  CHECK(id > 0 && call(7, id) == 0);
  lan::Sockets peer;
  int other = peer.create(false, 0x7f000003, 0);
  CHECK(other > 0);
  sockaddr_in addr{};
  int len = sizeof addr;
  CHECK(getsockname(peer.get(other), reinterpret_cast<sockaddr*>(&addr), &len) == 0);
  auto payload = mem + 64, endpoint = mem + 128, stack = mem + 256;
  iop::set_ram32(payload, 0xdeadbeef);
  iop::set_ram32(endpoint + 4, 0x7f000003);
  iop::set_ram32(stack + 16, endpoint);
  iop::set_ram32(stack + 20, ntohs(addr.sin_port));
  CHECK(call(13, id, payload, 4, 0) == 4);
  uint32_t word = 0;
  fd_set ready;
  FD_ZERO(&ready);
  FD_SET(peer.get(other), &ready);
  timeval limit{1, 0};
  CHECK(select(0, &ready, nullptr, nullptr, &limit) == 1);
  CHECK(recvfrom(peer.get(other), reinterpret_cast<char*>(&word), 4, 0, reinterpret_cast<sockaddr*>(&addr), &len) == 4);
  CHECK(word == 0xdeadbeef && ntohl(addr.sin_addr.s_addr) == 0x7f000002);
  // A datagram to the broadcast address reaches the plan's other player as a unicast copy.
  iop::set_ram32(endpoint + 4, 0x7fffffff);
  iop::set_ram32(payload, 0xb40adca5);
  CHECK(call(13, id, payload, 4, 0) == 4);
  FD_ZERO(&ready);
  FD_SET(peer.get(other), &ready);
  CHECK(select(0, &ready, nullptr, nullptr, &limit) == 1);
  CHECK(recvfrom(peer.get(other), reinterpret_cast<char*>(&word), 4, 0, reinterpret_cast<sockaddr*>(&addr), &len) == 4);
  CHECK(word == 0xb40adca5 && ntohl(addr.sin_addr.s_addr) == 0x7f000002);
  iop::set_ram32(endpoint + 4, 0x7f000003);
  iop::set_ram32(stack + 20, mem + 160);
  CHECK(call(12, id, payload, 4, 0) < 0);
  CHECK(sendto(peer.get(other), "test", 4, 0, reinterpret_cast<sockaddr*>(&addr), len) == 4);
  for (int attempt = 0; attempt < 100 && call(12, id, payload, 4, 0) < 0; ++attempt) Sleep(1);
  CHECK(std::memcmp(iop::ram_ptr(payload), "test", 4) == 0 && iop::ram32(endpoint + 4) == 0x7f000003);
  // Run a higher-priority guest receiver first. The second guest thread sends only
  // after observing the scheduler has suspended the receiver on this socket.
  int receiver_id = 0;
  bool sender_ran = false;
  const auto receiver_entry = kernel::hle_stub([&](iop::Cpu& guest) {
    guest.r[29] -= 32;
    guest.r[4] = id;
    guest.r[5] = payload;
    guest.r[6] = 4;
    guest.r[7] = 0;
    iop::set_ram32(guest.r[29] + 16, endpoint);
    iop::set_ram32(guest.r[29] + 20, mem + 160);
    iop::set_ram32(guest.r[29] + 24, UINT32_MAX);
    iop::call_hle(guest, lan::hle_id("inet", 12));
  });
  const auto sender_entry = kernel::hle_stub([&](iop::Cpu&) {
    sender_ran = kernel::thread(receiver_id)->wait == kernel::kWaitHle;
    sendto(peer.get(other), "wake", 4, 0, reinterpret_cast<sockaddr*>(&addr), len);
  });
  receiver_id = kernel::create_thread(receiver_entry, 2048, 30, 0, 0, 0);
  int sender_id = kernel::create_thread(sender_entry, 2048, 40, 0, 0, 0);
  CHECK(receiver_id > 0 && sender_id > 0);
  kernel::start_thread(receiver_id, 0);
  kernel::start_thread(sender_id, 0);
  for (int attempt = 0; attempt < 100 && std::memcmp(iop::ram_ptr(payload), "wake", 4); ++attempt) iop::run(1000000);
  CHECK(sender_ran && lan::counters().blocked_waits == 1 && std::memcmp(iop::ram_ptr(payload), "wake", 4) == 0);
  // A thread waiting in INET 39 forever is released by INET 40; one waiting 5 ms gets -500 when the time is up.
  std::vector<std::int32_t> event_results;
  const auto record_event = kernel::hle_stub([&](iop::Cpu& guest) {
    event_results.push_back(static_cast<std::int32_t>(guest.r[2]));  // then returns to the thread's exit address
  });
  auto event_waiter = [&](std::uint32_t timeout_ms) {
    return kernel::hle_stub([&, timeout_ms](iop::Cpu& guest) {
      guest.r[4] = timeout_ms;
      guest.pc = record_event;  // where the thread continues with the result in v0
      guest.npc = record_event + 4;
      iop::call_hle(guest, lan::hle_id("inet", 39));
    });
  };
  const int forever = kernel::create_thread(event_waiter(UINT32_MAX), 2048, 30, 0, 0, 0);
  const int briefly = kernel::create_thread(event_waiter(5), 2048, 31, 0, 0, 0);
  CHECK(forever > 0 && briefly > 0);
  kernel::start_thread(forever, 0);
  kernel::start_thread(briefly, 0);
  iop::run(100000);
  CHECK(kernel::thread(forever)->wait == kernel::kWaitHle && kernel::thread(briefly)->wait == kernel::kWaitHle);
  for (int attempt = 0; attempt < 100 && event_results.empty(); ++attempt) iop::run(1000000);
  CHECK(event_results == std::vector<std::int32_t>{-500});
  CHECK(call(40, 0) == 0);
  for (int attempt = 0; attempt < 100 && event_results.size() < 2; ++attempt) iop::run(1000000);
  CHECK((event_results == std::vector<std::int32_t>{-500, 0}));
  CHECK(call(8, id) == 0 && call(8, id) < 0);
  // A TCP listener and an active opener both use nonblocking Winsock sockets.
  int listener = peer.create(2, 0x7f000003, 0);
  CHECK(listener > 0 && peer.open(listener) == -501);
  CHECK(getsockname(peer.get(listener), reinterpret_cast<sockaddr*>(&addr), &len) == 0);
  std::memset(iop::ram_ptr(mem), 0, 64);
  iop::set_ram32(mem, 1);
  iop::set_ram32(mem + 4, UINT32_MAX);
  iop::set_ram32(mem + 12, 0x7f000003);
  iop::set_ram32(mem + 24, ntohs(addr.sin_port));
  int client = call(6, mem);
  CHECK(client > 0);
  int opened = call(7, client);
  for (int attempt = 0; attempt < 100 && opened == -501; ++attempt) {
    Sleep(1);
    opened = call(7, client);
  }
  CHECK(opened == 0 && peer.open(listener) == 0);
  CHECK(call(10, client, payload, 4, 0) == 4);
  char message[4]{};
  FD_ZERO(&ready);
  FD_SET(peer.get(listener), &ready);
  CHECK(select(0, &ready, nullptr, nullptr, &limit) == 1);
  CHECK(recv(peer.get(listener), message, 4, 0) == 4 && std::memcmp(message, "wake", 4) == 0);
  CHECK(call(8, client) == 0);
  return device_file_checks();
}
