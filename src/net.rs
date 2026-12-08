//! Small network helpers shared by the resolver and the proxy.

use std::net::{IpAddr, Ipv4Addr};
use std::str::FromStr;

/// Approximates CPython's `IPv4Address.is_global` plus the extra
/// `is_multicast` / `is_link_local` guards used by `dnsclient.is_public_ipv4`.
///
/// CPython keys off a private-network table; the table below is the practical
/// equivalent for the addresses a public DoH answer can contain. Anything that
/// is not a globally routable unicast IPv4 is rejected.
pub fn is_public_ipv4(text: &str) -> bool {
    let Ok(address) = Ipv4Addr::from_str(text) else {
        return false;
    };
    if address.is_loopback() || address.is_link_local() || address.is_multicast() {
        return false;
    }
    !is_non_global(address)
}

fn is_non_global(address: Ipv4Addr) -> bool {
    let octets = address.octets();
    let [a, b, c, _d] = octets;
    match a {
        0 => true,                                        // 0.0.0.0/8
        10 => true,                                       // 10.0.0.0/8
        100 if (64..=127).contains(&b) => true,           // 100.64.0.0/10
        127 => true,                                      // loopback
        169 if b == 254 => true,                          // link-local
        172 if (16..=31).contains(&b) => true,            // 172.16.0.0/12
        192 if b == 0 && (c <= 2 || c == 88) => true,     // 192.0.0/24, 192.0.2/24, 192.88.99/24
        192 if b == 168 => true,                          // 192.168.0.0/16
        198 if b == 18 || b == 19 => true,                // 198.18.0.0/15
        198 if b == 51 && c == 100 => true,               // 198.51.100.0/24
        203 if b == 0 && c == 113 => true,                // 203.0.113.0/24
        224..=239 => true,                                // multicast
        240..=255 => true,                                // reserved + broadcast
        _ => false,
    }
}

/// True when the text parses as a literal IPv4/IPv6 address.
pub fn is_ip_literal(text: &str) -> bool {
    IpAddr::from_str(text).is_ok()
}

pub fn parse_ip(text: &str) -> Option<IpAddr> {
    IpAddr::from_str(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_github_edge_addresses() {
        for ip in ["185.199.108.133", "140.82.112.3", "20.205.243.166"] {
            assert!(is_public_ipv4(ip), "{ip} should be public");
        }
    }

    #[test]
    fn rejects_private_and_special_ranges() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "172.20.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "198.51.100.7",
            "203.0.113.9",
            "0.0.0.0",
        ] {
            assert!(!is_public_ipv4(ip), "{ip} should be rejected");
        }
    }

    #[test]
    fn rejects_non_ipv4_text() {
        assert!(!is_public_ipv4("2001:4860:4860::8888"));
        assert!(!is_public_ipv4("github.com"));
        assert!(!is_public_ipv4(""));
    }

    #[test]
    fn ip_literal_detection_covers_v6() {
        assert!(is_ip_literal("127.0.0.1"));
        assert!(is_ip_literal("::1"));
        assert!(!is_ip_literal("localhost"));
    }
}
