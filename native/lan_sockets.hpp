#pragma once
#include <winsock2.h>
#include <cstdint>
#include <map>

namespace gt4::lan {
class Sockets {
 public:
  Sockets();
  ~Sockets();
  Sockets(const Sockets&) = delete;
  Sockets& operator=(const Sockets&) = delete;
  int create(unsigned kind, uint32_t address, unsigned port, uint32_t peer_ip = 0, unsigned peer_port = 0);
  int open(int id);
  bool subnet_mask(uint32_t address, uint32_t& mask) const;
  int close(int id);
  SOCKET get(int id) const;

 private:
  bool started_;
  int next_ = 1;
  struct Entry {
    SOCKET socket;
    unsigned kind;
    sockaddr_in peer;
    bool pending = false;
    bool opened = false;
  };
  std::map<int, Entry> handles_;
};
}  // namespace gt4::lan
