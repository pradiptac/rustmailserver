//! Which addresses a customer may lead us to: only public ones, and none of our own.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use url::Host;

use crate::error::AddressProblem;

const fn v4(a: u8, b: u8, c: u8, d: u8, length: u8) -> Ipv4Net {
    Ipv4Net::new_assert(Ipv4Addr::new(a, b, c, d), length)
}

const fn v6(a: u16, b: u16, length: u8) -> Ipv6Net {
    Ipv6Net::new_assert(Ipv6Addr::new(a, b, 0, 0, 0, 0, 0, 0), length)
}

/// What is not public, from the registry of special addresses at IANA.
const NOT_PUBLIC_V4: [Ipv4Net; 16] = [
    v4(0, 0, 0, 0, 8),
    v4(10, 0, 0, 0, 8),
    // Between a provider and its customers.
    v4(100, 64, 0, 0, 10),
    v4(127, 0, 0, 0, 8),
    // Also where cloud providers hand out keys.
    v4(169, 254, 0, 0, 16),
    v4(172, 16, 0, 0, 12),
    v4(192, 0, 0, 0, 24),
    v4(192, 0, 2, 0, 24),
    v4(192, 88, 99, 0, 24),
    v4(192, 168, 0, 0, 16),
    v4(198, 18, 0, 0, 15),
    v4(198, 51, 100, 0, 24),
    v4(203, 0, 113, 0, 24),
    // Belongs to a cloud provider and leads into its machines.
    v4(168, 63, 129, 16, 32),
    // To many at once.
    v4(224, 0, 0, 0, 4),
    v4(240, 0, 0, 0, 4),
];

/// Everything public is in here. So IPv4 in IPv6, link-local, private and multicast are not.
const PUBLIC_V6: Ipv6Net = v6(0x2000, 0, 3);
const NOT_PUBLIC_V6: [Ipv6Net; 4] = [
    // Teredo, which holds an IPv4 address, and other special ones.
    v6(0x2001, 0, 23),
    v6(0x2001, 0xdb8, 32),
    // Holds an IPv4 address.
    v6(0x2002, 0, 16),
    v6(0x3fff, 0, 20),
];

pub(crate) fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => !NOT_PUBLIC_V4.iter().any(|net| net.contains(&address)),
        IpAddr::V6(address) => {
            PUBLIC_V6.contains(&address) && !NOT_PUBLIC_V6.iter().any(|net| net.contains(&address))
        }
    }
}

/// Where a name that somebody entered leads. Refuses all if one of them is wrong: a name that
/// leads to both was made for that. `own`: of our servers, `allowed`: for development only.
pub fn check(
    found: &[IpAddr],
    own: &[IpAddr],
    allowed: &[IpNet],
) -> Result<(), AddressProblem> {
    if found.is_empty() {
        return Err(AddressProblem::Unknown);
    }
    for address in found {
        if own.contains(&address.to_canonical()) {
            return Err(AddressProblem::Own);
        }
        if !is_public(*address) && !allowed.iter().any(|net| net.contains(address)) {
            return Err(AddressProblem::Internal);
        }
    }
    Ok(())
}

/// The name of a server as we store it: small letters, and other scripts as DNS writes them.
/// `None` for addresses in numbers, however they are written, and for names without a dot,
/// which only exist inside of a network.
pub fn host_name(text: &str) -> Option<String> {
    // It would be decoded.
    if text.contains('%') {
        return None;
    }
    let Host::Domain(name) = Host::parse(text.trim().trim_end_matches('.')).ok()? else {
        return None;
    };
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    };
    (name.len() <= 253 && name.contains('.') && name.split('.').all(label)).then_some(name)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn only_public_addresses_are_public() {
        for text in [
            "8.8.8.8",
            "142.250.1.108",
            "100.63.255.255",
            "100.128.0.0",
            "172.32.0.1",
            "2a00:1450::1",
            "2606:4700::1111",
        ] {
            assert!(is_public(ip(text)), "{text}");
        }
        for text in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.0.1",
            "169.254.169.254",
            "168.63.129.16",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.8",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.1",
            "203.0.113.9",
            "224.0.0.1",
            "239.1.1.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:8.8.8.8",
            "::ffff:127.0.0.1",
            "::8.8.8.8",
            "64:ff9b::808:808",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:10::1",
            "2001:20::1",
            "2001:db8::1",
            "2002:7f00:1::1",
            "3fff::1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "5f00::1",
        ] {
            assert!(!is_public(ip(text)), "{text}");
        }
    }

    #[test]
    fn one_wrong_address_refuses_all() {
        let good = ip("8.8.8.8");
        assert_eq!(check(&[good], &[], &[]), Ok(()));
        assert_eq!(check(&[], &[], &[]), Err(AddressProblem::Unknown));
        assert_eq!(
            check(&[good, ip("10.0.0.1")], &[], &[]),
            Err(AddressProblem::Internal)
        );
        assert_eq!(
            check(&[ip("8.8.4.4"), good], &[good], &[]),
            Err(AddressProblem::Own)
        );
        // Our own one stays refused, in whatever form, also where a network is allowed.
        let (own, net) = (ip("10.0.0.1"), "10.0.0.0/8".parse().unwrap());
        assert_eq!(check(&[own], &[own], &[net]), Err(AddressProblem::Own));
        assert_eq!(
            check(&[ip("::ffff:10.0.0.1")], &[own], &[net]),
            Err(AddressProblem::Own)
        );
        assert_eq!(check(&[ip("10.0.0.2")], &[own], &[net]), Ok(()));
        assert_eq!(
            check(&[ip("11.0.0.2"), ip("127.0.0.1")], &[], &[net]),
            Err(AddressProblem::Internal)
        );
    }

    #[test]
    fn names_of_servers() {
        for (text, name) in [
            ("imap.gmail.com", "imap.gmail.com"),
            (" IMAP.Example.COM. ", "imap.example.com"),
            ("m\u{fc}nchen.example", "xn--mnchen-3ya.example"),
            ("mail_1.example.com", "mail_1.example.com"),
        ] {
            assert_eq!(host_name(text).as_deref(), Some(name), "{text}");
        }
        for text in [
            "",
            ".",
            "localhost",
            "postgres",
            "127.0.0.1",
            "127.1",
            "0x7f.1",
            "2130706433",
            "[::1]",
            "::1",
            "a..b",
            "-a.example",
            "a-.example",
            "a b.example",
            "imap.example.com:993",
            "user@example.com",
            "https://imap.example.com",
            "imap.example.com/x",
            "a\r\nb.example",
            "a%2eb",
            "\u{ff11}27.0.0.1",
        ] {
            assert_eq!(host_name(text), None, "{text:?}");
        }
        assert_eq!(host_name(&format!("{}example.com", "a.".repeat(130))), None);
    }

    proptest! {
        #[test]
        fn no_address_with_an_ipv4_inside_gets_through(inner in any::<u32>()) {
            let [a, b, c, d] = inner.to_be_bytes().map(u16::from);
            let (high, low) = (a << 8 | b, c << 8 | d);
            for address in [
                Ipv4Addr::from(inner).to_ipv6_mapped(),
                Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, high, low),
                Ipv6Addr::new(0x2002, high, low, 0, 0, 0, 0, 1),
                Ipv6Addr::new(0, 0, 0, 0, 0, 0, high, low),
            ] {
                prop_assert!(!is_public(address.into()));
            }
        }

        #[test]
        fn a_name_stays_the_same(text in "\\PC{0,40}") {
            if let Some(name) = host_name(&text) {
                prop_assert_eq!(host_name(&name), Some(name.clone()));
                prop_assert!(name.parse::<IpAddr>().is_err());
            }
        }
    }
}
