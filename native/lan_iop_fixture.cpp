#include "lan_iop.hpp"
#include "lan_sockets.hpp"
#include "iop/kernel.hpp"
#include <cstdio>
#include <cstring>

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
  return 0;
}
