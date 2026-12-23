//! tailscale presence without asking tailscale: an interface holds a cgnat address.

use std::net::Ipv4Addr;

use crate::is_cgnat;

pub fn tailscale_up() -> bool {
    match nix::ifaddrs::getifaddrs() {
        Ok(addrs) => any_cgnat(
            addrs.filter_map(|a| a.address.and_then(|s| s.as_sockaddr_in().map(|v4| v4.ip()))),
        ),
        Err(e) => {
            tracing::debug!(error = %e, "getifaddrs failed");
            false
        }
    }
}

fn any_cgnat(mut addrs: impl Iterator<Item = Ipv4Addr>) -> bool {
    addrs.any(is_cgnat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_detection_matches_cgnat_range() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert!(!any_cgnat([ip("127.0.0.1"), ip("192.168.1.5")].into_iter()));
        assert!(any_cgnat([ip("127.0.0.1"), ip("100.101.2.3")].into_iter()));
        assert!(!any_cgnat(
            [ip("100.128.0.1"), ip("100.63.0.1")].into_iter()
        ));
        assert!(!any_cgnat(std::iter::empty()));
    }
}
