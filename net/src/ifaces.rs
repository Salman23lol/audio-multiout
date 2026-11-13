//! Local IPv4 interfaces, for sending discovery adverts out of every one.
//!
//! Windows sends a limited broadcast (`255.255.255.255`) out of a single
//! interface — often a virtual one (VirtualBox, Hyper-V) — so on a PC with
//! several adapters other machines never hear it. Adverts therefore go out of
//! each real interface separately, to that subnet's directed broadcast as well
//! as the limited one.

use std::net::Ipv4Addr;

/// One usable local IPv4 address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Iface {
    pub ip: Ipv4Addr,
    pub prefix: u8,
}

/// The directed broadcast address of `ip`/`prefix`.
pub fn broadcast_of(ip: Ipv4Addr, prefix: u8) -> Ipv4Addr {
    let prefix = prefix.min(32) as u32;
    let mask: u32 = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    Ipv4Addr::from(u32::from(ip) | !mask)
}

/// Whether an adapter address is worth advertising on.
///
/// Loopback and link-local never reach another PC; 100.64/10 (Tailscale and
/// other mesh VPNs) carries no broadcast; /31 and /32 have no broadcast.
pub fn usable(ip: Ipv4Addr, prefix: u8, up: bool) -> bool {
    let o = ip.octets();
    up && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !(o[0] == 100 && (64..128).contains(&o[1]))
        && prefix > 0
        && prefix < 31
}

/// Usable local IPv4 interfaces. Empty if they cannot be listed.
#[cfg(windows)]
pub fn list() -> Vec<Iface> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 32 * 1024;
    let mut out = Vec::new();
    for _ in 0..3 {
        // u64 storage keeps the buffer aligned for the structures inside it.
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let head = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        let rc = unsafe {
            GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(head), &mut size)
        };
        if rc == 111 {
            continue; // ERROR_BUFFER_OVERFLOW: size was updated
        }
        if rc != 0 {
            return out;
        }
        let mut a = head as *const IP_ADAPTER_ADDRESSES_LH;
        while !a.is_null() {
            let ad = unsafe { &*a };
            let up = ad.OperStatus == IfOperStatusUp;
            let mut u = ad.FirstUnicastAddress;
            while !u.is_null() {
                let ua = unsafe { &*u };
                let sa = ua.Address.lpSockaddr;
                if !sa.is_null() && unsafe { (*sa).sa_family } == AF_INET {
                    let sin = unsafe { &*(sa as *const SOCKADDR_IN) };
                    let ip = Ipv4Addr::from(u32::from_be(unsafe { sin.sin_addr.S_un.S_addr }));
                    let prefix = ua.OnLinkPrefixLength;
                    if usable(ip, prefix, up) && !out.iter().any(|i: &Iface| i.ip == ip) {
                        out.push(Iface { ip, prefix });
                    }
                }
                u = ua.Next;
            }
            a = ad.Next;
        }
        return out;
    }
    out
}

#[cfg(not(windows))]
pub fn list() -> Vec<Iface> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_addresses() {
        let b = |s: &str, p| broadcast_of(s.parse().unwrap(), p).to_string();
        assert_eq!(b("192.168.100.10", 24), "192.168.100.255");
        assert_eq!(b("172.23.176.1", 20), "172.23.191.255");
        assert_eq!(b("10.1.2.3", 8), "10.255.255.255");
        assert_eq!(b("192.168.1.130", 25), "192.168.1.255");
        assert_eq!(b("192.168.1.5", 32), "192.168.1.5");
        assert_eq!(b("192.168.1.5", 0), "255.255.255.255");
    }

    #[test]
    fn filter() {
        let u = |s: &str, p, up| usable(s.parse().unwrap(), p, up);
        assert!(u("192.168.100.10", 24, true));
        assert!(u("192.168.56.1", 24, true));
        assert!(!u("192.168.100.10", 24, false));
        assert!(!u("127.0.0.1", 8, true));
        assert!(!u("169.254.3.4", 16, true));
        assert!(!u("100.101.2.3", 32, true));
        assert!(!u("100.64.0.1", 10, true));
        assert!(u("100.20.0.1", 24, true));
        assert!(!u("10.0.0.1", 32, true));
    }
}
