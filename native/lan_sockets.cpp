#include "lan_sockets.hpp"
#include <climits>
#include <iphlpapi.h>
#include <mstcpip.h>
#ifndef SIO_UDP_CONNRESET
#define SIO_UDP_CONNRESET _WSAIOW(IOC_VENDOR, 12)  // mstcpip.h of newer SDKs; the value is fixed by the Winsock ABI
#endif
#include <vector>
#pragma comment(lib, "iphlpapi.lib")

namespace gt4::lan {
Sockets::Sockets() {
  WSADATA data{};
  started_ = WSAStartup(MAKEWORD(2, 2), &data) == 0;
}
Sockets::~Sockets() {
  for (auto entry : handles_) closesocket(entry.second.socket);
  if (started_) WSACleanup();
}
int Sockets::create(unsigned kind, uint32_t address, unsigned port, uint32_t peer_ip, unsigned peer_port) {
  const bool tcp = kind != 0;
  if (kind > 2 || peer_port > 65535 || (kind == 1 && (!peer_ip || !peer_port))) return -512;
  if (!started_ || port > 65535 || !address || handles_.size() >= 256 || next_ == INT_MAX) return -512;
  SOCKET sock = socket(AF_INET, tcp ? SOCK_STREAM : SOCK_DGRAM, 0);
  if (sock == INVALID_SOCKET) return -504;
  sockaddr_in local{};
  local.sin_family = AF_INET;
  local.sin_addr.s_addr = htonl(address);
  local.sin_port = htons(static_cast<unsigned short>(port));
  u_long nonblocking = 1;
  BOOL broadcast = TRUE;
  if (ioctlsocket(sock, FIONBIO, &nonblocking) ||
      (!tcp &&
       setsockopt(sock, SOL_SOCKET, SO_BROADCAST, reinterpret_cast<const char*>(&broadcast), sizeof broadcast)) ||
      bind(sock, reinterpret_cast<const sockaddr*>(&local), sizeof local)) {
    closesocket(sock);
    return -507;
  }
  // Windows reports an ICMP "port unreachable" for an earlier UDP send as WSAECONNRESET on the next receive. A PS2 UDP
  // socket has no such error: the room announcements reach ports that are not open yet (a game still in its menus), and
  // every following receive failed with -508 (Confirmed, log_g11: 72 of 147 receives). Turn that report off.
  if (!tcp) {
    BOOL report = FALSE;
    DWORD returned = 0;
    if (WSAIoctl(sock, SIO_UDP_CONNRESET, &report, sizeof report, nullptr, 0, &returned, nullptr, nullptr)) {
      closesocket(sock);
      return -507;
    }
  }
  sockaddr_in peer{};
  peer.sin_family = AF_INET;
  peer.sin_addr.s_addr = htonl(peer_ip);
  peer.sin_port = htons(static_cast<unsigned short>(peer_port));
  handles_.emplace(next_, Entry{sock, kind, peer});
  return next_++;
}
SOCKET Sockets::get(int id) const {
  auto it = handles_.find(id);
  return it == handles_.end() ? INVALID_SOCKET : it->second.socket;
}
bool Sockets::subnet_mask(uint32_t address, uint32_t& mask) const {
  if ((address >> 24) == 127) {
    mask = 0xff000000;
    return true;
  }
  ULONG size = 0;
  if (GetIpAddrTable(nullptr, &size, FALSE) != ERROR_INSUFFICIENT_BUFFER) return false;
  std::vector<DWORD> storage((size + sizeof(DWORD) - 1) / sizeof(DWORD));
  auto* table = reinterpret_cast<MIB_IPADDRTABLE*>(storage.data());
  if (GetIpAddrTable(table, &size, FALSE) != NO_ERROR) return false;
  for (DWORD index = 0; index < table->dwNumEntries; ++index) {
    if (ntohl(table->table[index].dwAddr) == address) {
      mask = ntohl(table->table[index].dwMask);
      return true;
    }
  }
  return false;
}
int Sockets::open(int id) {
  auto it = handles_.find(id);
  if (it == handles_.end()) return -512;
  auto& entry = it->second;
  if (entry.opened) return -507;
  if (entry.kind == 2) {
    if (!entry.pending && listen(entry.socket, 1)) return -508;
    entry.pending = true;
    SOCKET accepted = accept(entry.socket, nullptr, nullptr);
    if (accepted == INVALID_SOCKET) return WSAGetLastError() == WSAEWOULDBLOCK ? -501 : -508;
    closesocket(entry.socket);
    entry.socket = accepted;
  } else if (entry.peer.sin_port && entry.peer.sin_addr.s_addr) {
    if (!entry.pending) {
      if (connect(entry.socket, reinterpret_cast<sockaddr*>(&entry.peer), sizeof entry.peer)) {
        if (WSAGetLastError() != WSAEWOULDBLOCK) return -508;
        entry.pending = true;
      }
    }
    if (entry.pending) {
      WSAPOLLFD descriptor{entry.socket, POLLWRNORM, 0};
      int count = WSAPoll(&descriptor, 1, 0);
      if (!count) return -501;
      if (count < 0 || (descriptor.revents & (POLLERR | POLLHUP | POLLNVAL))) return -508;
    }
  }
  entry.opened = true;
  return 0;
}
int Sockets::close(int id) {
  SOCKET sock = get(id);
  if (sock == INVALID_SOCKET) return -512;
  closesocket(sock);
  handles_.erase(id);
  return 0;
}
}  // namespace gt4::lan
