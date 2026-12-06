// TASK-175: strict reader of the LAN start plan (native/lan_plan.hpp).
#include "lan_plan.hpp"

#include <algorithm>
#include <cstdio>
#include <fstream>
#include <set>

namespace gt4::lan {

namespace {

constexpr int kMaxDepth = 4;

// A minimal JSON value tree: only what the plan needs (objects, arrays, strings, unsigned integers, booleans).
struct Value {
  enum class Kind { Object, Array, String, Number, Boolean, Null } kind = Kind::Null;
  std::vector<std::pair<std::string, Value>> members;  // Object, in file order
  std::vector<Value> items;                            // Array
  std::string text;                                    // String
  std::uint64_t number = 0;                            // Number (non-negative integers only)
  bool boolean = false;
};

class Parser {
 public:
  explicit Parser(std::string_view input) : input_(input) {}

  bool parse_document(Value &value, std::string &error) {
    skip_space();
    if (!parse_value(value, 0)) {
      error = error_;
      return false;
    }
    skip_space();
    if (position_ != input_.size()) {
      error = "trailing characters after the JSON value";
      return false;
    }
    return true;
  }

 private:
  bool fail(const char *message) {
    if (error_.empty()) error_ = std::string(message) + " at byte " + std::to_string(position_);
    return false;
  }

  void skip_space() {
    while (position_ < input_.size()) {
      const char ch = input_[position_];
      if (ch != ' ' && ch != '\t' && ch != '\n' && ch != '\r') break;
      ++position_;
    }
  }

  bool literal(std::string_view word) {
    if (input_.substr(position_, word.size()) != word) return false;
    position_ += word.size();
    return true;
  }

  bool parse_value(Value &value, int depth) {
    if (depth > kMaxDepth) return fail("JSON nested too deeply");
    if (position_ >= input_.size()) return fail("unexpected end of JSON");
    const char ch = input_[position_];
    if (ch == '{') return parse_object(value, depth);
    if (ch == '[') return parse_array(value, depth);
    if (ch == '"') {
      value.kind = Value::Kind::String;
      return parse_string(value.text);
    }
    if (ch >= '0' && ch <= '9') return parse_number(value);
    if (literal("true")) {
      value.kind = Value::Kind::Boolean;
      value.boolean = true;
      return true;
    }
    if (literal("false")) {
      value.kind = Value::Kind::Boolean;
      value.boolean = false;
      return true;
    }
    if (literal("null")) {
      value.kind = Value::Kind::Null;
      return true;
    }
    return fail("unexpected character (negative numbers, fractions and exponents are refused)");
  }

  bool parse_number(Value &value) {
    value.kind = Value::Kind::Number;
    const std::size_t start = position_;
    std::uint64_t result = 0;
    while (position_ < input_.size() && input_[position_] >= '0' && input_[position_] <= '9') {
      const std::uint64_t digit = static_cast<std::uint64_t>(input_[position_] - '0');
      if (result > (UINT64_MAX - digit) / 10) return fail("number larger than 64 bits");
      result = result * 10 + digit;
      ++position_;
    }
    if (position_ - start > 1 && input_[start] == '0') return fail("number with a leading zero");
    if (position_ < input_.size() && (input_[position_] == '.' || input_[position_] == 'e' || input_[position_] == 'E'))
      return fail("only whole numbers are accepted");
    value.number = result;
    return true;
  }

  static void append_utf8(std::string &out, std::uint32_t code) {
    if (code < 0x80) {
      out += static_cast<char>(code);
    } else if (code < 0x800) {
      out += static_cast<char>(0xC0 | (code >> 6));
      out += static_cast<char>(0x80 | (code & 0x3F));
    } else if (code < 0x10000) {
      out += static_cast<char>(0xE0 | (code >> 12));
      out += static_cast<char>(0x80 | ((code >> 6) & 0x3F));
      out += static_cast<char>(0x80 | (code & 0x3F));
    } else {
      out += static_cast<char>(0xF0 | (code >> 18));
      out += static_cast<char>(0x80 | ((code >> 12) & 0x3F));
      out += static_cast<char>(0x80 | ((code >> 6) & 0x3F));
      out += static_cast<char>(0x80 | (code & 0x3F));
    }
  }

  bool parse_hex4(std::uint32_t &code) {
    if (position_ + 4 > input_.size()) return fail("short \\u escape");
    code = 0;
    for (int i = 0; i < 4; ++i) {
      const char ch = input_[position_++];
      code <<= 4;
      if (ch >= '0' && ch <= '9') code |= static_cast<std::uint32_t>(ch - '0');
      else if (ch >= 'a' && ch <= 'f') code |= static_cast<std::uint32_t>(ch - 'a' + 10);
      else if (ch >= 'A' && ch <= 'F') code |= static_cast<std::uint32_t>(ch - 'A' + 10);
      else return fail("bad \\u escape");
    }
    return true;
  }

  bool parse_string(std::string &out) {
    ++position_;  // opening quote
    out.clear();
    while (true) {
      if (position_ >= input_.size()) return fail("unterminated string");
      const unsigned char ch = static_cast<unsigned char>(input_[position_++]);
      if (ch == '"') break;
      if (ch < 0x20) return fail("control character in a string");
      if (ch != '\\') {
        out += static_cast<char>(ch);
        continue;
      }
      if (position_ >= input_.size()) return fail("unterminated escape");
      const char escape = input_[position_++];
      switch (escape) {
        case '"': out += '"'; break;
        case '\\': out += '\\'; break;
        case '/': out += '/'; break;
        case 'b': out += '\b'; break;
        case 'f': out += '\f'; break;
        case 'n': out += '\n'; break;
        case 'r': out += '\r'; break;
        case 't': out += '\t'; break;
        case 'u': {
          std::uint32_t code = 0;
          if (!parse_hex4(code)) return false;
          if (code >= 0xD800 && code < 0xDC00) {
            std::uint32_t low = 0;
            if (!literal("\\u") || !parse_hex4(low) || low < 0xDC00 || low >= 0xE000) return fail("lone surrogate");
            code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
          } else if (code >= 0xDC00 && code < 0xE000) {
            return fail("lone surrogate");
          }
          append_utf8(out, code);
          break;
        }
        default: return fail("unknown escape");
      }
    }
    return true;
  }

  bool parse_object(Value &value, int depth) {
    value.kind = Value::Kind::Object;
    ++position_;
    skip_space();
    if (position_ < input_.size() && input_[position_] == '}') {
      ++position_;
      return true;
    }
    while (true) {
      skip_space();
      if (position_ >= input_.size() || input_[position_] != '"') return fail("expected a member name");
      std::string name;
      if (!parse_string(name)) return false;
      for (const auto &member : value.members)
        if (member.first == name) return fail("duplicate member name");
      skip_space();
      if (position_ >= input_.size() || input_[position_] != ':') return fail("expected ':'");
      ++position_;
      skip_space();
      Value member;
      if (!parse_value(member, depth + 1)) return false;
      value.members.emplace_back(std::move(name), std::move(member));
      skip_space();
      if (position_ < input_.size() && input_[position_] == ',') {
        ++position_;
        continue;
      }
      if (position_ < input_.size() && input_[position_] == '}') {
        ++position_;
        return true;
      }
      return fail("expected ',' or '}'");
    }
  }

  bool parse_array(Value &value, int depth) {
    value.kind = Value::Kind::Array;
    ++position_;
    skip_space();
    if (position_ < input_.size() && input_[position_] == ']') {
      ++position_;
      return true;
    }
    while (true) {
      skip_space();
      Value item;
      if (!parse_value(item, depth + 1)) return false;
      value.items.push_back(std::move(item));
      skip_space();
      if (position_ < input_.size() && input_[position_] == ',') {
        ++position_;
        continue;
      }
      if (position_ < input_.size() && input_[position_] == ']') {
        ++position_;
        return true;
      }
      return fail("expected ',' or ']'");
    }
  }

  std::string_view input_;
  std::size_t position_ = 0;
  std::string error_;
};

// Counts UTF-8 code points; false when the bytes are not valid UTF-8.
bool utf8_length(const std::string &text, std::size_t &length) {
  length = 0;
  for (std::size_t i = 0; i < text.size();) {
    const unsigned char lead = static_cast<unsigned char>(text[i]);
    std::size_t extra = 0;
    if (lead < 0x80) extra = 0;
    else if ((lead & 0xE0) == 0xC0 && lead >= 0xC2) extra = 1;
    else if ((lead & 0xF0) == 0xE0) extra = 2;
    else if ((lead & 0xF8) == 0xF0 && lead <= 0xF4) extra = 3;
    else return false;
    if (i + extra >= text.size()) return false;  // the continuation bytes must all be present
    for (std::size_t k = 1; k <= extra; ++k)
      if ((static_cast<unsigned char>(text[i + k]) & 0xC0) != 0x80) return false;
    i += extra + 1;
    ++length;
  }
  return true;
}

bool valid_player_name(const std::string &name) {
  std::size_t length = 0;
  if (!utf8_length(name, length) || length < 1 || length > kMaxNameCharacters) return false;
  for (const char ch : name)
    if (static_cast<unsigned char>(ch) < 0x20 || ch == 0x7F) return false;
  return name.front() != ' ' && name.back() != ' ';
}

bool valid_setting_text(const std::string &text, std::size_t min_length, std::size_t max_length) {
  if (text.size() < min_length || text.size() > max_length) return false;
  for (const char ch : text)
    if (ch < 0x20 || ch > 0x7E || ch == '"' || ch == '\\') return false;
  return true;
}

class Reader {
 public:
  Reader(const Value &object, std::string context) : object_(object), context_(std::move(context)) {}

  const Value *take(const char *name, Value::Kind kind, std::string &error) {
    for (const auto &member : object_.members) {
      if (member.first != name) continue;
      if (member.second.kind != kind) {
        error = context_ + name + ": wrong type";
        return nullptr;
      }
      used_.insert(member.first);
      return &member.second;
    }
    error = context_ + name + ": missing";
    return nullptr;
  }

  bool number(const char *name, std::uint64_t max, std::uint64_t &out, std::string &error) {
    const Value *value = take(name, Value::Kind::Number, error);
    if (!value) return false;
    if (value->number > max) {
      error = context_ + name + ": out of range";
      return false;
    }
    out = value->number;
    return true;
  }

  bool boolean(const char *name, bool &out, std::string &error) {
    const Value *value = take(name, Value::Kind::Boolean, error);
    if (!value) return false;
    out = value->boolean;
    return true;
  }

  bool address(const char *name, std::uint32_t &out, std::string &error) {
    const Value *value = take(name, Value::Kind::String, error);
    if (!value) return false;
    if (!parse_ipv4(value->text, out)) {
      error = context_ + name + ": not an IPv4 address";
      return false;
    }
    if (!is_unicast(out)) {
      error = context_ + name + ": not a unicast address";
      return false;
    }
    return true;
  }

  bool no_unknown(std::string &error) const {
    for (const auto &member : object_.members) {
      if (!used_.count(member.first)) {
        error = context_ + member.first + ": unknown field";
        return false;
      }
    }
    return true;
  }

 private:
  const Value &object_;
  std::string context_;
  std::set<std::string> used_;
};

bool read_plan(const Value &root, Plan &plan, std::string &error) {
  if (root.kind != Value::Kind::Object) {
    error = "the plan is not a JSON object";
    return false;
  }
  Reader reader(root, "");
  std::uint64_t number = 0;
  if (!reader.number("lobby_id", UINT64_MAX, plan.lobby_id, error)) return false;
  if (!reader.number("start_id", UINT64_MAX, plan.start_id, error)) return false;
  if (!reader.address("local_address", plan.local_address, error)) return false;
  if (!reader.number("local_slot", kMaxPlayers - 1, number, error)) return false;
  plan.local_slot = static_cast<std::uint8_t>(number);
  const Value *name = reader.take("local_name", Value::Kind::String, error);
  if (!name) return false;
  if (!valid_player_name(name->text)) {
    error = "local_name: not a valid player name";
    return false;
  }
  plan.local_name = name->text;
  if (!reader.boolean("is_host", plan.is_host, error)) return false;
  if (!reader.address("host_address", plan.host_address, error)) return false;
  if (!reader.number("game_port", 65535, number, error)) return false;
  if (number == 0) {
    error = "game_port: out of range";
    return false;
  }
  plan.game_port = static_cast<std::uint16_t>(number);

  const Value *peers = reader.take("peers", Value::Kind::Array, error);
  if (!peers) return false;
  if (peers->items.empty() || peers->items.size() > kMaxPlayers - 1) {
    error = "peers: a LAN plan has 1 to 5 other players";
    return false;
  }
  std::set<std::uint8_t> slots{plan.local_slot};
  std::set<std::uint32_t> addresses{plan.local_address};
  std::size_t peer_hosts = 0;
  plan.peers.clear();
  for (std::size_t index = 0; index < peers->items.size(); ++index) {
    const Value &item = peers->items[index];
    const std::string context = "peers[" + std::to_string(index) + "].";
    if (item.kind != Value::Kind::Object) {
      error = context + ": not an object";
      return false;
    }
    Reader peer_reader(item, context);
    PlanPeer peer;
    if (!peer_reader.number("slot", kMaxPlayers - 1, number, error)) return false;
    peer.slot = static_cast<std::uint8_t>(number);
    const Value *peer_name = peer_reader.take("name", Value::Kind::String, error);
    if (!peer_name) return false;
    if (!valid_player_name(peer_name->text)) {
      error = context + "name: not a valid player name";
      return false;
    }
    peer.name = peer_name->text;
    if (!peer_reader.address("address", peer.address, error)) return false;
    if (!peer_reader.boolean("is_host", peer.is_host, error)) return false;
    if (!peer_reader.no_unknown(error)) return false;
    if (!slots.insert(peer.slot).second) {
      error = context + "slot: used twice";
      return false;
    }
    if (!addresses.insert(peer.address).second) {
      error = context + "address: used twice (every player needs its own address)";
      return false;
    }
    if (peer.is_host) ++peer_hosts;
    plan.peers.push_back(std::move(peer));
  }
  std::sort(plan.peers.begin(), plan.peers.end(), [](const PlanPeer &a, const PlanPeer &b) { return a.slot < b.slot; });

  const Value *race = reader.take("race", Value::Kind::Object, error);
  if (!race) return false;
  if (race->members.size() > kMaxRaceEntries) {
    error = "race: more than 8 entries";
    return false;
  }
  plan.race.clear();
  for (const auto &[key, value] : race->members) {
    if (value.kind != Value::Kind::String || !valid_setting_text(key, 1, 32) || !valid_setting_text(value.text, 0, 48)) {
      error = "race: invalid entry";
      return false;
    }
    plan.race.emplace_back(key, value.text);
  }
  std::sort(plan.race.begin(), plan.race.end());
  if (!reader.no_unknown(error)) return false;

  // Host consistency: exactly one host, slot 0, and host_address names it.
  if (plan.is_host) {
    if (peer_hosts != 0 || plan.local_slot != 0 || plan.host_address != plan.local_address) {
      error = "is_host: the host must be slot 0, own host_address and be the only host";
      return false;
    }
  } else {
    const auto host = std::find_if(plan.peers.begin(), plan.peers.end(), [](const PlanPeer &p) { return p.is_host; });
    if (peer_hosts != 1 || host->slot != 0 || host->address != plan.host_address) {
      error = "host_address: exactly one peer must be the host, in slot 0, at host_address";
      return false;
    }
  }
  return true;
}

}  // namespace

bool parse_ipv4(std::string_view text, std::uint32_t &address) {
  std::uint32_t result = 0;
  std::size_t position = 0;
  for (int part = 0; part < 4; ++part) {
    if (part > 0) {
      if (position >= text.size() || text[position] != '.') return false;
      ++position;
    }
    const std::size_t start = position;
    std::uint32_t value = 0;
    while (position < text.size() && text[position] >= '0' && text[position] <= '9' && position - start < 3) {
      value = value * 10 + static_cast<std::uint32_t>(text[position] - '0');
      ++position;
    }
    const std::size_t digits = position - start;
    if (digits == 0 || value > 255 || (digits > 1 && text[start] == '0')) return false;
    result = (result << 8) | value;
  }
  if (position != text.size()) return false;
  address = result;
  return true;
}

std::string format_ipv4(std::uint32_t address) {
  char text[16];
  std::snprintf(text, sizeof text, "%u.%u.%u.%u", (address >> 24) & 0xFFu, (address >> 16) & 0xFFu,
                (address >> 8) & 0xFFu, address & 0xFFu);
  return text;
}

bool is_unicast(std::uint32_t address) {
  return address != 0 && address != 0xFFFFFFFFu && (address & 0xF0000000u) != 0xE0000000u;
}

bool parse_plan(std::string_view json, Plan &plan, std::string &error) {
  if (json.size() > kMaxPlanBytes) {
    error = "the plan is larger than 64 KiB";
    return false;
  }
  if (json.size() >= 3 && static_cast<unsigned char>(json[0]) == 0xEF && static_cast<unsigned char>(json[1]) == 0xBB &&
      static_cast<unsigned char>(json[2]) == 0xBF)
    json.remove_prefix(3);  // a UTF-8 byte order mark from a Windows editor
  Value root;
  Parser parser(json);
  if (!parser.parse_document(root, error)) return false;
  Plan parsed;
  if (!read_plan(root, parsed, error)) return false;
  plan = std::move(parsed);
  return true;
}

bool load_plan_file(const std::string &path, Plan &plan, std::string &error) {
  std::ifstream file(path, std::ios::binary);
  if (!file) {
    error = "cannot open the plan file " + path;
    return false;
  }
  std::string text(kMaxPlanBytes + 1, '\0');
  file.read(text.data(), static_cast<std::streamsize>(text.size()));
  text.resize(static_cast<std::size_t>(file.gcount()));
  return parse_plan(text, plan, error);
}

}  // namespace gt4::lan
