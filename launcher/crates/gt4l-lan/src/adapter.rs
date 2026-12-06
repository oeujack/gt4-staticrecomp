//! The host's IPv4 network adapters, Radmin VPN detection and the adapter choice.
//!
//! The lobby (and later the game's sockets, TASK-175) work on one adapter the player picks. Radmin VPN installs a
//! layer-3 virtual adapter ("Famatech Radmin VPN Ethernet Adapter", friendly name "Radmin VPN") whose address is in
//! 26.0.0.0/8. Detection prefers the name; the address range alone is only a hint, because 26.0.0.0/8 is a public
//! block that another network could use.
//!
//! The choice is stored by the launcher's normal settings model as the text [`AdapterChoice::as_setting`] returns
//! (`auto` or the adapter's stable id); this module stores nothing itself.

use std::net::Ipv4Addr;

/// How an adapter is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterKind {
    Loopback,
    Ethernet,
    Wireless,
    /// Tunnels, PPP and anything else.
    Other,
}

/// One IPv4 address of a network adapter (an adapter with two IPv4 addresses appears twice).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    /// Stable id: the Windows adapter name (a GUID such as `{4D36E972-...}`). Survives renames and reboots.
    pub id: String,
    /// The name Windows shows ("Ethernet", "Radmin VPN").
    pub friendly_name: String,
    /// The driver description ("Famatech Radmin VPN Ethernet Adapter").
    pub description: String,
    pub address: Ipv4Addr,
    /// On-link prefix length (8 for Radmin's 26.0.0.0/8).
    pub prefix_len: u8,
    pub is_up: bool,
    pub kind: AdapterKind,
}

/// How sure the Radmin VPN detection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RadminMatch {
    No,
    /// Address in 26.0.0.0/8 but the name does not say Radmin.
    RangeOnly,
    /// The friendly name or description says Radmin.
    Name,
}

impl Adapter {
    /// The loopback adapter (127.0.0.1/8): for tests and for several launchers on one PC.
    pub fn loopback() -> Adapter {
        Adapter {
            id: "loopback".into(),
            friendly_name: "Loopback".into(),
            description: "Software Loopback Interface".into(),
            address: Ipv4Addr::LOCALHOST,
            prefix_len: 8,
            is_up: true,
            kind: AdapterKind::Loopback,
        }
    }

    pub fn netmask(&self) -> Ipv4Addr {
        let bits = u32::from(self.prefix_len.min(32));
        let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
        Ipv4Addr::from(mask)
    }

    /// The subnet's directed broadcast address (26.255.255.255 for Radmin). Discovery sends to it.
    pub fn broadcast(&self) -> Ipv4Addr {
        let mask = u32::from(self.netmask());
        Ipv4Addr::from(u32::from(self.address) | !mask)
    }

    /// `true` when `other` is on this adapter's subnet.
    pub fn same_subnet(&self, other: Ipv4Addr) -> bool {
        let mask = u32::from(self.netmask());
        u32::from(self.address) & mask == u32::from(other) & mask
    }

    pub fn radmin_match(&self) -> RadminMatch {
        let named = self.friendly_name.to_ascii_lowercase().contains("radmin")
            || self.description.to_ascii_lowercase().contains("radmin");
        if named {
            RadminMatch::Name
        } else if self.address.octets()[0] == 26 {
            RadminMatch::RangeOnly
        } else {
            RadminMatch::No
        }
    }

    /// A label for lists: `Radmin VPN — 26.1.2.3`.
    pub fn label(&self) -> String {
        format!("{} \u{2014} {}", self.friendly_name, self.address)
    }
}

/// The adapter the player picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterChoice {
    /// Radmin VPN when present, otherwise the first connected non-loopback adapter.
    Auto,
    /// A specific adapter by [`Adapter::id`].
    Id(String),
}

impl AdapterChoice {
    pub const AUTO: &'static str = "auto";

    /// Parses the stored setting. Empty or `auto` mean [`AdapterChoice::Auto`].
    pub fn from_setting(value: &str) -> AdapterChoice {
        let value = value.trim();
        if value.is_empty() || value.eq_ignore_ascii_case(Self::AUTO) {
            AdapterChoice::Auto
        } else {
            AdapterChoice::Id(value.to_string())
        }
    }

    pub fn as_setting(&self) -> &str {
        match self {
            AdapterChoice::Auto => Self::AUTO,
            AdapterChoice::Id(id) => id,
        }
    }

    /// Picks the adapter for this choice. A specific adapter must be up; when it is gone or down there is no fallback
    /// (the UI asks the player again rather than silently using another network).
    pub fn resolve<'a>(&self, adapters: &'a [Adapter]) -> Option<&'a Adapter> {
        match self {
            AdapterChoice::Auto => radmin_adapter(adapters).or_else(|| {
                adapters.iter().find(|a| a.is_up && a.kind != AdapterKind::Loopback && !a.address.is_link_local())
            }),
            AdapterChoice::Id(id) => adapters.iter().find(|a| a.is_up && &a.id == id),
        }
    }
}

/// The Radmin VPN adapter when one is up: a name match first, then a 26.0.0.0/8 address.
pub fn radmin_adapter(adapters: &[Adapter]) -> Option<&Adapter> {
    adapters
        .iter()
        .filter(|a| a.is_up && a.radmin_match() != RadminMatch::No)
        .max_by_key(|a| (a.radmin_match(), std::cmp::Reverse(a.address.is_link_local())))
}

/// Lists every IPv4 address of every adapter (up or down), loopback included, in the system's order.
#[cfg(windows)]
pub fn list_adapters() -> std::io::Result<Vec<Adapter>> {
    windows_impl::list_adapters()
}

/// Adapter listing is Windows-only for now (Phase 3 adds Linux).
#[cfg(not(windows))]
pub fn list_adapters() -> std::io::Result<Vec<Adapter>> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "adapter listing is implemented for Windows only"))
}

#[cfg(windows)]
mod windows_impl {
    use super::{Adapter, AdapterKind};
    use std::net::Ipv4Addr;
    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, ERROR_SUCCESS};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    const IF_TYPE_IEEE80211: u32 = 71;

    pub fn list_adapters() -> std::io::Result<Vec<Adapter>> {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        // Microsoft recommends starting with 15 KB and retrying with the size the call reports.
        let mut size: u32 = 15 * 1024;
        let mut buffer: Vec<u64> = Vec::new();
        for _attempt in 0..4 {
            buffer.resize((size as usize).div_ceil(8), 0);
            let first = buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
            // SAFETY: `buffer` is 8-byte aligned, at least `size` bytes long and lives across the call.
            let result = unsafe { GetAdaptersAddresses(u32::from(AF_INET.0), flags, None, Some(first), &mut size) };
            if result == ERROR_BUFFER_OVERFLOW.0 {
                continue;
            }
            if result == ERROR_NO_DATA.0 {
                return Ok(Vec::new());
            }
            if result != ERROR_SUCCESS.0 {
                return Err(std::io::Error::from_raw_os_error(result as i32));
            }
            // SAFETY: on success the buffer holds a linked list of adapter records owned by `buffer`.
            return Ok(unsafe { walk(first) });
        }
        Err(std::io::Error::other("GetAdaptersAddresses kept asking for a larger buffer"))
    }

    unsafe fn walk(mut node: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<Adapter> {
        let mut adapters = Vec::new();
        while let Some(adapter) = node.as_ref() {
            let id = adapter.AdapterName.to_string().unwrap_or_default();
            let friendly_name = adapter.FriendlyName.to_string().unwrap_or_default();
            let description = adapter.Description.to_string().unwrap_or_default();
            let is_up = adapter.OperStatus == IfOperStatusUp;
            let kind = match adapter.IfType {
                IF_TYPE_SOFTWARE_LOOPBACK => AdapterKind::Loopback,
                IF_TYPE_ETHERNET_CSMACD => AdapterKind::Ethernet,
                IF_TYPE_IEEE80211 => AdapterKind::Wireless,
                _ => AdapterKind::Other,
            };
            let mut unicast = adapter.FirstUnicastAddress;
            while let Some(entry) = unicast.as_ref() {
                let sockaddr = entry.Address.lpSockaddr;
                if !sockaddr.is_null() && (*sockaddr).sa_family == AF_INET {
                    let sin = &*(sockaddr as *const SOCKADDR_IN);
                    // `S_addr` is in network byte order: its memory bytes are the address octets.
                    let address = Ipv4Addr::from(sin.sin_addr.S_un.S_addr.to_ne_bytes());
                    adapters.push(Adapter {
                        id: id.clone(),
                        friendly_name: friendly_name.clone(),
                        description: description.clone(),
                        address,
                        prefix_len: entry.OnLinkPrefixLength,
                        is_up,
                        kind,
                    });
                }
                unicast = entry.Next;
            }
            node = adapter.Next;
        }
        adapters
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(id: &str, name: &str, description: &str, address: [u8; 4], prefix: u8, kind: AdapterKind) -> Adapter {
        Adapter {
            id: id.into(),
            friendly_name: name.into(),
            description: description.into(),
            address: Ipv4Addr::from(address),
            prefix_len: prefix,
            is_up: true,
            kind,
        }
    }

    fn sample() -> Vec<Adapter> {
        vec![
            adapter("{LO}", "Loopback Pseudo-Interface 1", "Software Loopback Interface 1", [127, 0, 0, 1], 8, AdapterKind::Loopback),
            adapter("{ETH}", "Ethernet", "Realtek PCIe 2.5GbE", [192, 168, 0, 10], 24, AdapterKind::Ethernet),
            adapter("{RAD}", "Radmin VPN", "Famatech Radmin VPN Ethernet Adapter", [26, 12, 34, 56], 8, AdapterKind::Ethernet),
        ]
    }

    #[test]
    fn netmask_and_broadcast() {
        let list = sample();
        assert_eq!(list[2].netmask(), Ipv4Addr::new(255, 0, 0, 0));
        assert_eq!(list[2].broadcast(), Ipv4Addr::new(26, 255, 255, 255));
        assert_eq!(list[1].broadcast(), Ipv4Addr::new(192, 168, 0, 255));
        assert!(list[2].same_subnet(Ipv4Addr::new(26, 200, 1, 1)));
        assert!(!list[1].same_subnet(Ipv4Addr::new(192, 168, 1, 1)));
        let mut zero = list[1].clone();
        zero.prefix_len = 0;
        assert_eq!(zero.broadcast(), Ipv4Addr::BROADCAST);
    }

    #[test]
    fn radmin_is_detected_by_name_then_range() {
        let list = sample();
        assert_eq!(list[2].radmin_match(), RadminMatch::Name);
        assert_eq!(list[1].radmin_match(), RadminMatch::No);
        let unnamed = adapter("{X}", "Ethernet 3", "TAP", [26, 1, 1, 1], 8, AdapterKind::Other);
        assert_eq!(unnamed.radmin_match(), RadminMatch::RangeOnly);
        assert_eq!(radmin_adapter(&list).map(|a| a.id.as_str()), Some("{RAD}"));
        let mut both = vec![unnamed.clone()];
        both.extend(sample());
        assert_eq!(radmin_adapter(&both).map(|a| a.id.as_str()), Some("{RAD}"));
        let mut down = sample();
        down[2].is_up = false;
        assert_eq!(radmin_adapter(&down), None);
    }

    #[test]
    fn choice_round_trip_and_resolution() {
        assert_eq!(AdapterChoice::from_setting(""), AdapterChoice::Auto);
        assert_eq!(AdapterChoice::from_setting("AUTO"), AdapterChoice::Auto);
        assert_eq!(AdapterChoice::from_setting("{ETH}").as_setting(), "{ETH}");
        let list = sample();
        assert_eq!(AdapterChoice::Auto.resolve(&list).map(|a| a.id.as_str()), Some("{RAD}"));
        assert_eq!(AdapterChoice::Auto.resolve(&list[..2]).map(|a| a.id.as_str()), Some("{ETH}"));
        assert_eq!(AdapterChoice::Id("{ETH}".into()).resolve(&list).map(|a| a.id.as_str()), Some("{ETH}"));
        assert_eq!(AdapterChoice::Id("{GONE}".into()).resolve(&list), None);
    }

    #[cfg(windows)]
    #[test]
    fn listing_works_and_includes_loopback() {
        let list = list_adapters().expect("GetAdaptersAddresses");
        assert!(list.iter().any(|a| a.address == Ipv4Addr::LOCALHOST), "{list:?}");
    }
}
