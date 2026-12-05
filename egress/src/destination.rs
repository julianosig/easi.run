//! What a session's proxy admits as a destination: the name it resolves, the addresses and ports it may connect to,
//! and the bench profile's fixture host built on them. The proxy applies these to every request and to its
//! `PROXY_BENCH_FIXTURE`, and the controller refuses at its start a `CONTROLLER_BENCH_FIXTURE` that every session's
//! proxy would refuse at its own.
//!
//! The address policy is a closed deny list of every non-public range named by the design. An address embedding an
//! IPv4 address at a fixed offset (IPv4-mapped, the well-known NAT64 prefix, 6to4) is judged by the embedded address,
//! so a public prefix cannot launder a private destination; local-use NAT64, whose offset varies, is refused.
//! Production code contains no exception; the `bench` fixture is applied by the caller by exact name.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Validates a DNS name and returns it lower-cased without a trailing dot.
///
/// The last label must start with a letter, so numeric forms a system resolver might read as an address
/// (`2130706433`, `0x7f.1`) are refused before resolution; resolved addresses are classified regardless.
pub fn validate_name(text: &str) -> Option<String> {
    let name = text.strip_suffix('.').unwrap_or(text).to_ascii_lowercase();
    if name.is_empty() || name.len() > 253 {
        return None;
    }
    let labels_ok = name.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && !label.starts_with('-')
            && !label.ends_with('-')
    });
    let last_ok = name.rsplit('.').next().and_then(|l| l.bytes().next()).is_some_and(|b| b.is_ascii_alphabetic());
    (labels_ok && last_ok).then_some(name)
}

/// The policy's reasons a fixture address may not have: the rest name private or special unicast networks, where a
/// fixture host may live.
const FIXTURE_REFUSED: [&str; 6] =
    ["ipv4_this_network", "ipv4_loopback", "ipv4_link_local", "ipv4_multicast", "ipv4_reserved", "cloud_metadata"];

/// The `bench` profile's single fixture host: this exact name maps to this exact address without DNS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BenchFixture {
    pub name: String,
    pub addr: Ipv4Addr,
}

impl BenchFixture {
    /// Parses `name=ipv4`. The address may be on a private network (that is the fixture's purpose) but never one
    /// that would reach the proxy itself or a non-unicast destination.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (name, addr) = spec.split_once('=').ok_or("expected name=ipv4")?;
        let name = validate_name(name).ok_or("invalid fixture host name")?;
        let addr: Ipv4Addr = addr.parse().map_err(|_| "invalid fixture IPv4 address")?;
        match classify_v4(addr) {
            Err(Forbidden(reason)) if FIXTURE_REFUSED.contains(&reason) => {
                Err(format!("fixture address is not admissible ({reason})"))
            }
            _ if metadata(IpAddr::V4(addr)) => Err("fixture address is not admissible (cloud_metadata)".into()),
            _ => Ok(Self { name, addr }),
        }
    }
}

/// Why a destination is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forbidden(pub &'static str);

const V4_DENY: &[(u32, u8, &str)] = &[
    (0x0000_0000, 8, "ipv4_this_network"),
    (0x0a00_0000, 8, "ipv4_private"),
    (0x6440_0000, 10, "ipv4_shared_cgnat"),
    (0x7f00_0000, 8, "ipv4_loopback"),
    // Azure's WireServer: a public address only the virtual machine's own host answers at.
    (0xa83f_8110, 32, "cloud_metadata"),
    (0xa9fe_0000, 16, "ipv4_link_local"),
    (0xac10_0000, 12, "ipv4_private"),
    (0xc000_0000, 24, "ipv4_ietf_protocol"),
    (0xc000_0200, 24, "ipv4_documentation"),
    (0xc058_6300, 24, "ipv4_6to4_relay"),
    (0xc0a8_0000, 16, "ipv4_private"),
    (0xc612_0000, 15, "ipv4_benchmarking"),
    (0xc633_6400, 24, "ipv4_documentation"),
    (0xcb00_7100, 24, "ipv4_documentation"),
    (0xe000_0000, 4, "ipv4_multicast"),
    (0xf000_0000, 4, "ipv4_reserved"),
];

/// How an IPv6 range is judged once an address falls in it.
#[derive(Clone, Copy)]
enum V6Rule {
    /// Always refused.
    Deny(&'static str),
    /// Judged by the IPv4 address in the given bit offset (from the most significant bit).
    Embedded(&'static str, u32),
}

const V6_DENY: &[(u128, u8, V6Rule)] = &[
    (0, 128, V6Rule::Deny("ipv6_unspecified")),
    (1, 128, V6Rule::Deny("ipv6_loopback")),
    // The deprecated IPv4-compatible form (RFC 4291), after the two addresses above that it contains.
    (0, 96, V6Rule::Deny("ipv6_compatible")),
    (0xffff_0000_0000, 96, V6Rule::Embedded("ipv6_mapped", 96)),
    (0x0064_ff9b_u128 << 96, 96, V6Rule::Embedded("ipv6_nat64", 96)),
    // Local-use NAT64 (RFC 8215): a translator here may use a prefix shorter than /96, which embeds the IPv4 address
    // elsewhere (RFC 6052), so no one offset judges it.
    (0x0064_ff9b_0001_u128 << 80, 48, V6Rule::Deny("ipv6_nat64_local")),
    (0x0100_u128 << 112, 64, V6Rule::Deny("ipv6_discard")),
    (0x0100_0000_0000_0001_u128 << 64, 64, V6Rule::Deny("ipv6_dummy")),
    (0x2001_0db8_u128 << 96, 32, V6Rule::Deny("ipv6_documentation")),
    (0x2001_u128 << 112, 23, V6Rule::Deny("ipv6_ietf_protocol")),
    (0x2002_u128 << 112, 16, V6Rule::Embedded("ipv6_6to4", 16)),
    (0x3fff_u128 << 112, 20, V6Rule::Deny("ipv6_documentation")),
    (0x5f00_u128 << 112, 16, V6Rule::Deny("ipv6_srv6_sid")),
    (0xfc00_u128 << 112, 7, V6Rule::Deny("ipv6_unique_local")),
    (0xfe80_u128 << 112, 10, V6Rule::Deny("ipv6_link_local")),
    (0xfec0_u128 << 112, 10, V6Rule::Deny("ipv6_site_local")),
    (0xff00_u128 << 112, 8, V6Rule::Deny("ipv6_multicast")),
];

/// Classifies one resolved address: `Ok` when the policy admits it, `Err` with the reason otherwise.
pub fn classify(addr: IpAddr) -> Result<(), Forbidden> {
    match addr {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => classify_v6(v6),
    }
}

/// Vets every address a destination resolved to, as a session's proxy does: one the policy forbids, or the bench
/// `fixture`'s own address (reached only by its name), refuses them all, named with its reason.
pub fn vet(addrs: &[IpAddr], fixture: Option<&BenchFixture>) -> Result<(), (IpAddr, &'static str)> {
    for addr in addrs {
        if fixture.is_some_and(|f| dial_address(*addr) == IpAddr::V4(f.addr)) {
            return Err((*addr, "bench_fixture_address"));
        }
        if let Err(Forbidden(reason)) = classify(*addr) {
            return Err((*addr, reason));
        }
    }
    Ok(())
}

/// The only destination port the proxy connects to: 443.
pub fn port_allowed(port: u16) -> bool {
    port == 443
}

fn classify_v4(addr: Ipv4Addr) -> Result<(), Forbidden> {
    let bits = u32::from(addr);
    match V4_DENY.iter().find(|(net, len, _)| (bits ^ net).checked_shr(32 - u32::from(*len)).unwrap_or(0) == 0) {
        Some((_, _, reason)) => Err(Forbidden(reason)),
        None => Ok(()),
    }
}

fn classify_v6(addr: Ipv6Addr) -> Result<(), Forbidden> {
    let bits = u128::from(addr);
    let Some((_, _, rule)) =
        V6_DENY.iter().find(|(net, len, _)| (bits ^ net).checked_shr(128 - u32::from(*len)).unwrap_or(0) == 0)
    else {
        return Ok(());
    };
    match *rule {
        V6Rule::Deny(reason) => Err(Forbidden(reason)),
        V6Rule::Embedded(reason, offset) => {
            let embedded = Ipv4Addr::from((bits >> (96 - offset)) as u32);
            classify_v4(embedded).map_err(|_| Forbidden(reason))
        }
    }
}

/// The address to dial for a vetted address: an IPv4-mapped IPv6 address is dialed as the IPv4 address it names.
pub fn dial_address(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(addr, IpAddr::V4),
        IpAddr::V4(_) => addr,
    }
}

/// The classes of address an allowlist rule may admit beyond the public ones: private networks, never a special one.
const ALLOWABLE: [&str; 3] = ["ipv4_private", "ipv4_shared_cgnat", "ipv6_unique_local"];
/// The most rules an allowlist holds.
pub const MAX_RULES: usize = 64;

/// Cloud metadata services inside the private ranges a rule may admit, refused whatever a rule names: Alibaba Cloud's
/// at 100.100.100.200 (shared address space), and in unique local IPv6 AWS's (under fd00:ec2::/32, its services'),
/// Google Cloud's (fd20:ce::254) and Oracle Cloud's (fd00:c1::a9fe:a9fe). Azure's WireServer, a public address, is in
/// the policy's own deny list (as is link-local, where the others live), so no rule admits it either.
fn metadata(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => v4 == Ipv4Addr::new(100, 100, 100, 200),
        IpAddr::V6(v6) => {
            v6.segments()[..2] == [0xfd00, 0x0ec2]
                || v6 == Ipv6Addr::new(0xfd20, 0xce, 0, 0, 0, 0, 0, 0x254)
                || v6 == Ipv6Addr::new(0xfd00, 0xc1, 0, 0, 0, 0, 0xa9fe, 0xa9fe)
        }
    }
}

/// Why the whole network `addr/len` is refused whatever a rule names: every address of it lies in ranges the policy
/// always refuses (none a rule may admit) or is a cloud metadata service. None when any address of it may be admitted.
fn never_admitted(addr: Ipv4Addr, len: u8) -> Option<&'static str> {
    // The refused ranges as first and last address, with their reasons.
    let mut refused: Vec<(u32, u32, &'static str)> = V4_DENY
        .iter()
        .filter(|(_, _, reason)| !ALLOWABLE.contains(reason))
        .map(|(net, len, reason)| (*net, u32::from(*len), *reason))
        .chain([(u32::from(Ipv4Addr::new(100, 100, 100, 200)), 32, "cloud_metadata")])
        .map(|(net, len, reason)| (net, net | u32::MAX.checked_shr(len).unwrap_or(0), reason))
        .collect();
    let host = u32::MAX.checked_shr(u32::from(len)).unwrap_or(0);
    let (first, last) = (u32::from(addr) & !host, u32::from(addr) | host);
    refused.sort_unstable();
    // Walked from the network's first address: covered while each next refused range begins by where the last ended.
    let mut at = first;
    let mut reason = None;
    for (start, end, why) in refused {
        if start > at {
            break;
        }
        if end >= at {
            reason.get_or_insert(why);
            if end >= last {
                return reason;
            }
            at = end + 1;
        }
    }
    None
}

/// What one allowlist rule names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    /// This exact name.
    Name(String),
    /// Every name under this one, at any depth, not the name itself (`*.name`).
    Under(String),
    /// Every address in this IPv4 network (a single address is a /32).
    Net(Ipv4Addr, u8),
}

impl Target {
    fn parse(text: &str) -> Result<Self, String> {
        let net = |addr: Ipv4Addr, len: Option<&str>| -> Result<Self, String> {
            let len = match len {
                None => 32,
                Some(len) => {
                    len.parse::<u8>().ok().filter(|len| *len <= 32).ok_or(format!("{text}: bad prefix length"))?
                }
            };
            // A rule never admits what is always refused: one whose whole network lies in such a range is said to
            // do nothing rather than accepted. (Each address is judged again as it is dialed.)
            if let Some(reason) = never_admitted(addr, len) {
                return Err(format!("{text}: {reason} addresses are never admitted"));
            }
            Ok(Target::Net(addr, len))
        };
        if let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            let (addr, len) = inner.split_once('/').map_or((inner, None), |(a, l)| (a, Some(l)));
            let addr: Ipv6Addr = addr.parse().map_err(|_| format!("{text}: not an IPv6 address"))?;
            // An IPv4-mapped one is the IPv4 network it names, as destinations are judged; any other reaches nothing,
            // the session networks being IPv4 only.
            let Some(v4) = addr.to_ipv4_mapped() else {
                return Err(format!("{text}: the session networks are IPv4 only, so an IPv6 rule reaches nothing"));
            };
            let bits = len.map_or(Some(128), |l| l.parse::<u8>().ok()).filter(|b| (96..=128).contains(b));
            let bits = bits.ok_or(format!("{text}: an IPv4-mapped network is /96 to /128; name the IPv4 one"))?;
            return net(v4, Some(&(bits - 96).to_string()));
        }
        let (head, len) = text.split_once('/').map_or((text, None), |(a, l)| (a, Some(l)));
        if let Ok(addr) = head.parse::<Ipv4Addr>() {
            return net(addr, len);
        }
        if len.is_some() || text.contains(':') {
            return Err(format!("{text}: not an IPv4 address or network"));
        }
        match text.strip_prefix("*.") {
            Some(under) => validate_name(under).map(Target::Under),
            None => validate_name(text).map(Target::Name),
        }
        .ok_or(format!("{text}: not an address, a network, or a name"))
    }

    fn names(&self, name: &str) -> bool {
        match self {
            Target::Name(own) => name == own,
            Target::Under(own) => {
                name.strip_suffix(own.as_str()).is_some_and(|head| head.len() > 1 && head.ends_with('.'))
            }
            Target::Net(..) => false,
        }
    }

    fn holds(&self, addr: IpAddr) -> bool {
        match (self, addr) {
            (Target::Net(net, len), IpAddr::V4(a)) => {
                (u32::from(*net) ^ u32::from(a)).checked_shr(32 - u32::from(*len)).unwrap_or(0) == 0
            }
            _ => false,
        }
    }
}

/// The administrator's private network allowlist (`PRIVATE_NETWORK_ALLOW`): destinations a session's proxy admits
/// beyond the production policy, empty unless configured: only a session that leaves directly gets it, its network
/// IPv4 only. A rule is `target:ports`, rules separated by spaces: the target an IPv4 address or network
/// (`192.168.1.10`, `192.168.1.0/24`), a name (`nas.lan`), or every name under one, at any depth but not that name
/// itself (`*.internal.example`); the ports a comma-separated list (`80,443`). A rule admits public addresses and private
/// ones (RFC 1918, shared address space), never loopback, link-local, a cloud metadata service, multicast or other
/// special addresses; a
/// name rule admits a name by what the proxy itself resolves it to for that request, all of whose answers must be
/// admitted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allow {
    rules: Vec<(Target, Vec<u16>)>,
}

impl Allow {
    /// Parses the rules; an empty or blank spec is no rule at all.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut rules = Vec::new();
        for rule in spec.split_ascii_whitespace() {
            let (target, ports) = rule.rsplit_once(':').ok_or(format!("{rule}: expected target:ports"))?;
            let ports = ports
                .split(',')
                .map(|port| port.parse::<u16>().ok().filter(|port| *port != 0))
                .collect::<Option<Vec<u16>>>()
                .ok_or(format!("{rule}: ports are numbers from 1 to 65535, separated by commas"))?;
            rules.push((Target::parse(&target.to_ascii_lowercase())?, ports));
            if rules.len() > MAX_RULES {
                return Err(format!("at most {MAX_RULES} rules"));
            }
        }
        Ok(Self { rules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether a request may name `port` at all: 443, or one a rule names.
    pub fn port_allowed(&self, port: u16) -> bool {
        port_allowed(port) || self.rules.iter().any(|(_, ports)| ports.contains(&port))
    }

    /// Vets every address `name` (none for an address literal) resolved to, on `port`, as [`vet`] does, also admitting
    /// what a rule for that port admits. `plain`, a plain HTTP request, is admitted only by a rule.
    pub fn vet(
        &self,
        name: Option<&str>,
        port: u16,
        plain: bool,
        addrs: &[IpAddr],
        fixture: Option<&BenchFixture>,
    ) -> Result<(), (IpAddr, &'static str)> {
        let rules = || self.rules.iter().filter(|(_, ports)| ports.contains(&port)).map(|(target, _)| target);
        let by_name = name.is_some_and(|name| rules().any(|target| target.names(name)));
        for addr in addrs {
            if fixture.is_some_and(|f| dial_address(*addr) == IpAddr::V4(f.addr)) {
                return Err((*addr, "bench_fixture_address"));
            }
            // Judged as dialed (an IPv4-mapped address as its IPv4 address), refused with the policy's own reason.
            let dialed = dial_address(*addr);
            if metadata(dialed) {
                return Err((*addr, "cloud_metadata"));
            }
            let ruled = || by_name || rules().any(|target| target.holds(dialed));
            match classify(dialed) {
                Ok(()) if (port_allowed(port) && !plain) || ruled() => {}
                Ok(()) => return Err((*addr, if plain { "plain_http_not_allowed" } else { "port_not_allowed" })),
                Err(Forbidden(reason)) if ALLOWABLE.contains(&reason) && ruled() => {}
                Err(Forbidden(reason)) => return Err((*addr, classify(*addr).err().map_or(reason, |f| f.0))),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_fixture_specs_are_strict() {
        let fixture = BenchFixture::parse("fixture.bench=10.20.0.5").unwrap();
        assert_eq!(fixture, BenchFixture { name: "fixture.bench".to_owned(), addr: "10.20.0.5".parse().unwrap() });
        assert_eq!(BenchFixture::parse("Fixture.Bench.=10.20.0.5").unwrap(), fixture);
        let long_label = format!("{}.bench=10.20.0.5", "a".repeat(63));
        let long_name = format!("{}.bench=10.20.0.5", ["a".repeat(61).as_str(); 4].join("."));
        for good in [
            "fixture.bench=10.20.0.5",
            "Fixture.Bench=10.20.0.5",
            "fixture.bench.=10.20.0.5",
            "takeover.play=10.251.0.10",
            "home_1.play=172.31.250.10",
            "pub.bench=8.8.4.4",
            "bench=192.168.1.1",
            "edge.bench=223.255.255.255",
            &long_label,
            &long_name,
        ] {
            assert!(BenchFixture::parse(good).is_ok(), "{good:?} refused");
        }
        let too_long_label = format!("{}.bench=10.20.0.5", "a".repeat(64));
        let too_long_name = format!("{}.bench=10.20.0.5", ["a".repeat(62).as_str(); 4].join("."));
        for bad in [
            "",
            "fixture.bench",
            "=10.20.0.5",
            "fixture.bench=",
            "fixture.bench=10.20.0",
            "fixture.bench=::1",
            "fixture.bench=127.0.0.1",
            "fixture.bench=169.254.169.254",
            "fixture.bench=168.63.129.16",
            "fixture.bench=100.100.100.200",
            "fixture.bench=0.0.0.0",
            "fixture.bench=224.0.0.1",
            "fixture.bench=239.255.255.255",
            "fixture.bench=255.255.255.255",
            "fixture.bench=10.20.0.5,10.20.0.6",
            "bad name=10.20.0.5",
            "sites.1=10.251.0.10",
            "-sites=10.251.0.10",
            "sites-=10.251.0.10",
            "a..b=10.251.0.10",
            ".=10.251.0.10",
            "sites=127.0.0.1",
            "sites=240.0.0.1",
            "sit\u{e9}s=10.251.0.10",
            &too_long_label,
            &too_long_name,
        ] {
            assert!(BenchFixture::parse(bad).is_err(), "{bad:?} accepted");
        }
    }

    /// Every row is an address and the expected verdict: `None` admits it, `Some(reason)` refuses it.
    const TABLE: &[(&str, Option<&str>)] = &[
        // 0.0.0.0/8
        ("0.0.0.0", Some("ipv4_this_network")),
        ("0.255.255.255", Some("ipv4_this_network")),
        ("1.0.0.0", None),
        // 10.0.0.0/8
        ("9.255.255.255", None),
        ("10.0.0.0", Some("ipv4_private")),
        ("10.255.255.255", Some("ipv4_private")),
        ("11.0.0.0", None),
        // 100.64.0.0/10
        ("100.63.255.255", None),
        ("100.64.0.0", Some("ipv4_shared_cgnat")),
        ("100.127.255.255", Some("ipv4_shared_cgnat")),
        ("100.128.0.0", None),
        // 127.0.0.0/8
        ("126.255.255.255", None),
        ("127.0.0.0", Some("ipv4_loopback")),
        ("127.0.0.1", Some("ipv4_loopback")),
        ("127.255.255.255", Some("ipv4_loopback")),
        ("128.0.0.0", None),
        // 169.254.0.0/16
        ("169.253.255.255", None),
        ("169.254.0.0", Some("ipv4_link_local")),
        ("169.254.169.254", Some("ipv4_link_local")),
        ("169.254.255.255", Some("ipv4_link_local")),
        ("169.255.0.0", None),
        // 172.16.0.0/12
        ("172.15.255.255", None),
        ("172.16.0.0", Some("ipv4_private")),
        ("172.31.255.255", Some("ipv4_private")),
        ("172.32.0.0", None),
        // 192.0.0.0/24 and 192.0.2.0/24
        ("191.255.255.255", None),
        ("192.0.0.0", Some("ipv4_ietf_protocol")),
        ("192.0.0.255", Some("ipv4_ietf_protocol")),
        ("192.0.1.0", None),
        ("192.0.1.255", None),
        ("192.0.2.0", Some("ipv4_documentation")),
        ("192.0.2.255", Some("ipv4_documentation")),
        ("192.0.3.0", None),
        // 192.88.99.0/24
        ("192.88.98.255", None),
        ("192.88.99.0", Some("ipv4_6to4_relay")),
        ("192.88.99.255", Some("ipv4_6to4_relay")),
        ("192.88.100.0", None),
        // 192.168.0.0/16
        ("192.167.255.255", None),
        ("192.168.0.0", Some("ipv4_private")),
        ("192.168.255.255", Some("ipv4_private")),
        ("192.169.0.0", None),
        // 198.18.0.0/15
        ("198.17.255.255", None),
        ("198.18.0.0", Some("ipv4_benchmarking")),
        ("198.19.255.255", Some("ipv4_benchmarking")),
        ("198.20.0.0", None),
        // 198.51.100.0/24
        ("198.51.99.255", None),
        ("198.51.100.0", Some("ipv4_documentation")),
        ("198.51.100.255", Some("ipv4_documentation")),
        ("198.51.101.0", None),
        // 203.0.113.0/24
        ("203.0.112.255", None),
        ("203.0.113.0", Some("ipv4_documentation")),
        ("203.0.113.255", Some("ipv4_documentation")),
        ("203.0.114.0", None),
        // 224.0.0.0/4 and 240.0.0.0/4 (incl. broadcast)
        ("223.255.255.255", None),
        ("224.0.0.0", Some("ipv4_multicast")),
        ("239.255.255.255", Some("ipv4_multicast")),
        ("240.0.0.0", Some("ipv4_reserved")),
        ("255.255.255.255", Some("ipv4_reserved")),
        ("168.63.129.16", Some("cloud_metadata")),
        ("::ffff:168.63.129.16", Some("ipv6_mapped")),
        ("64:ff9b::a83f:8110", Some("ipv6_nat64")),
        ("2002:a83f:8110::1", Some("ipv6_6to4")),
        // Public IPv4 controls
        ("8.8.8.8", None),
        ("93.184.216.34", None),
        // ::/128 and ::1/128
        ("::", Some("ipv6_unspecified")),
        ("::1", Some("ipv6_loopback")),
        // ::/96, IPv4-compatible, whatever address it embeds
        ("::2", Some("ipv6_compatible")),
        ("::7f00:1", Some("ipv6_compatible")),
        ("::808:808", Some("ipv6_compatible")),
        ("::ffff:ffff", Some("ipv6_compatible")),
        ("::1:0:0", None),
        // ::ffff:0:0/96 judged by the embedded IPv4 address
        ("::fffe:ffff:ffff", None),
        ("::ffff:0.0.0.0", Some("ipv6_mapped")),
        ("::ffff:127.0.0.1", Some("ipv6_mapped")),
        ("::ffff:10.0.0.1", Some("ipv6_mapped")),
        ("::ffff:169.254.169.254", Some("ipv6_mapped")),
        ("::ffff:255.255.255.255", Some("ipv6_mapped")),
        ("::ffff:8.8.8.8", None),
        ("::1:0:0:0", None),
        // 64:ff9b::/96 judged by the embedded IPv4 address
        ("64:ff9a:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("64:ff9b::", Some("ipv6_nat64")),
        ("64:ff9b::7f00:1", Some("ipv6_nat64")),
        ("64:ff9b::a00:1", Some("ipv6_nat64")),
        ("64:ff9b::c0a8:101", Some("ipv6_nat64")),
        ("64:ff9b::ffff:ffff", Some("ipv6_nat64")),
        ("64:ff9b::808:808", None),
        ("64:ff9b::1:0:0", None),
        // 64:ff9b:1::/48, whatever address it embeds
        ("64:ff9b:0:ffff:ffff:ffff:ffff:ffff", None),
        ("64:ff9b:1::", Some("ipv6_nat64_local")),
        ("64:ff9b:1::7f00:1", Some("ipv6_nat64_local")),
        ("64:ff9b:1::808:808", Some("ipv6_nat64_local")),
        ("64:ff9b:1:a00:0:100:808:808", Some("ipv6_nat64_local")),
        ("64:ff9b:1:ffff:ffff:ffff:ffff:ffff", Some("ipv6_nat64_local")),
        ("64:ff9b:2::", None),
        // 100::/64
        ("ff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("100::", Some("ipv6_discard")),
        ("100::ffff:ffff:ffff:ffff", Some("ipv6_discard")),
        // 100:0:0:1::/64
        ("100:0:0:1::", Some("ipv6_dummy")),
        ("100:0:0:1:ffff:ffff:ffff:ffff", Some("ipv6_dummy")),
        ("100:0:0:2::", None),
        // 2001::/23 (incl. Teredo 2001::/32) and 2001:db8::/32
        ("2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("2001::", Some("ipv6_ietf_protocol")),
        ("2001:0:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_ietf_protocol")),
        ("2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_ietf_protocol")),
        ("2001:200::", None),
        ("2001:db7:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("2001:db8::", Some("ipv6_documentation")),
        ("2001:db8:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_documentation")),
        ("2001:db9::", None),
        // 2002::/16 judged by the embedded IPv4 address
        ("2001:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("2002::", Some("ipv6_6to4")),
        ("2002:7f00:1::", Some("ipv6_6to4")),
        ("2002:c0a8:101:ffff:ffff:ffff:ffff:ffff", Some("ipv6_6to4")),
        ("2002:ffff:ffff::", Some("ipv6_6to4")),
        ("2002:808:808::1", None),
        ("2003::", None),
        // 3fff::/20
        ("3ffe:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("3fff::", Some("ipv6_documentation")),
        ("3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_documentation")),
        ("3fff:1000::", None),
        // 5f00::/16
        ("5eff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("5f00::", Some("ipv6_srv6_sid")),
        ("5f00:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_srv6_sid")),
        ("5f01::", None),
        // fc00::/7
        ("fbff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("fc00::", Some("ipv6_unique_local")),
        ("fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_unique_local")),
        ("fe00::", None),
        // fe80::/10 and fec0::/10
        ("fe7f:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
        ("fe80::", Some("ipv6_link_local")),
        ("febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_link_local")),
        ("fec0::", Some("ipv6_site_local")),
        ("feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_site_local")),
        // ff00::/8
        ("ff00::", Some("ipv6_multicast")),
        ("ff02::1", Some("ipv6_multicast")),
        ("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Some("ipv6_multicast")),
        // Public IPv6 controls
        ("2606:4700:4700::1111", None),
        ("2a00:1450:4001::200e", None),
    ];

    #[test]
    fn classifier_table() {
        for (text, expected) in TABLE {
            let addr: IpAddr = text.parse().unwrap_or_else(|_| panic!("bad table address {text}"));
            let verdict = classify(addr).err().map(|Forbidden(reason)| reason);
            assert_eq!(verdict, *expected, "address {text}");
        }
    }

    #[test]
    fn only_the_https_port_is_allowed() {
        for port in [0, 1, 22, 25, 53, 80, 442, 444, 3128, 8080, 8443, 65535] {
            assert!(!port_allowed(port), "port {port}");
        }
        assert!(port_allowed(443));
    }

    fn ips(list: &[&str]) -> Vec<IpAddr> {
        list.iter().map(|a| a.parse().unwrap()).collect()
    }

    #[test]
    fn an_allowlist_parses_strictly() {
        let allow =
            Allow::parse("  192.168.1.0/24:80,443 10.0.0.7:8080\t NAS.lan:5001 *.internal.example:443 ").unwrap();
        assert_eq!(allow.rules.len(), 4);
        assert!(Allow::parse("").unwrap().is_empty() && Allow::parse("   ").unwrap().is_empty());
        // A network judged as a whole, whatever its first address: these hold public or private addresses too.
        for good in ["192.0.0.0/8:80", "192.1.0.0/8:80", "0.0.0.0/0:80", "100.64.0.0/10:80", "[::ffff:10.0.0.0/104]:80"]
        {
            assert!(Allow::parse(good).is_ok(), "{good:?} refused");
        }
        for bad in [
            "192.168.1.10",
            "192.168.1.10:",
            "192.168.1.10:0",
            "192.168.1.10:65536",
            "192.168.1.10:80,,443",
            "192.168.1.10:http",
            "192.168.1.0/33:80",
            "192.168.1.0/x:80",
            "fd00::1:443",
            "[fd00::1:443",
            "[192.168.1.1]:443",
            "[fd00::/129]:443",
            "nas.lan/24:80",
            "bad name:80",
            "*.:443",
            "**.lan:443",
            "10.0.0:80",
            "127.0.0.1:80",
            "127.0.0.0/8:80",
            "169.254.169.254:80",
            "[::1]:443",
            "[fe80::1]:443",
            "224.0.0.1:80",
            "100.100.100.200:80",
            "168.63.129.16:80",
            "[fd00:ec2::254]:80",
            "[fd20:ce::254]:80",
            "[::ffff:127.0.0.1]:80",
            "[::ffff:192.168.0.0/80]:80",
            "192.0.0.0/24:80",
            "192.0.0.77/24:80",
            "127.1.2.3/16:80",
            "[fe80::1/64]:80",
            "[fd00::/8]:443",
            "[::/0]:80",
            "[2606:4700::1]:443",
            "[fd00:ec2::/32]:443",
            "224.0.0.0/3:80",
        ] {
            assert!(Allow::parse(bad).is_err(), "{bad:?} accepted");
        }
        let many = (0..=MAX_RULES).map(|n| format!("10.0.0.{n}:80")).collect::<Vec<_>>().join(" ");
        assert!(Allow::parse(&many).is_err());
    }

    #[test]
    fn without_rules_the_allowlist_is_the_production_policy() {
        let none = Allow::default();
        for port in [0, 22, 80, 8080, 65535] {
            assert!(!none.port_allowed(port));
        }
        assert!(none.port_allowed(443));
        for (addrs, ok) in [
            (ips(&["93.184.216.34"]), true),
            (ips(&["93.184.216.34", "10.0.0.1"]), false),
            (ips(&["192.168.1.10"]), false),
            (ips(&["::ffff:192.168.1.10"]), false),
            (ips(&["fd00::1"]), false),
        ] {
            assert_eq!(none.vet(Some("example.com"), 443, false, &addrs, None).is_ok(), ok, "{addrs:?}");
            assert_eq!(none.vet(Some("example.com"), 443, false, &addrs, None), vet(&addrs, None), "{addrs:?}");
        }
        assert!(none.vet(Some("example.com"), 443, true, &ips(&["93.184.216.34"]), None).is_err(), "no plain HTTP");
    }

    #[test]
    fn a_rule_admits_its_private_destinations_on_its_ports_only() {
        let allow =
            Allow::parse("192.168.1.0/24:80,443 nas.lan:5001 *.internal.example:443,8080 10.9.9.9:8443").unwrap();
        assert!(allow.port_allowed(80) && allow.port_allowed(5001) && allow.port_allowed(8443));
        assert!(!allow.port_allowed(22) && !allow.port_allowed(8081));
        let ok = |name: Option<&str>, port, plain, addrs: &[&str]| allow.vet(name, port, plain, &ips(addrs), None);
        // By network, plain HTTP included.
        assert!(ok(None, 80, true, &["192.168.1.10"]).is_ok());
        assert!(ok(Some("printer.lan"), 443, false, &["192.168.1.10"]).is_ok());
        assert!(ok(None, 443, false, &["::ffff:192.168.1.10"]).is_ok(), "mapped, judged as dialed");
        assert!(ok(None, 443, false, &["fd12::1"]).is_err(), "no rule names an IPv6 network");
        assert_eq!(ok(None, 443, false, &["192.168.2.10"]), Err((ips(&["192.168.2.10"])[0], "ipv4_private")));
        assert!(ok(None, 5001, false, &["192.168.1.10"]).is_err(), "not that rule's port");
        assert!(ok(None, 8443, false, &["10.9.9.9"]).is_ok() && ok(None, 8443, false, &["10.9.9.8"]).is_err());
        // By name: the name and what it resolves to, every answer.
        assert!(ok(Some("nas.lan"), 5001, true, &["10.1.2.3", "fd00::5"]).is_ok());
        assert!(ok(Some("nas.lan"), 443, false, &["10.1.2.3"]).is_err(), "not its port");
        assert!(ok(Some("other.lan"), 5001, false, &["10.1.2.3"]).is_err());
        assert!(ok(Some("a.internal.example"), 8080, true, &["172.16.0.4"]).is_ok());
        assert!(ok(Some("a.b.internal.example"), 443, false, &["100.64.0.1"]).is_ok(), "any depth");
        assert!(ok(Some("internal.example"), 443, false, &["172.16.0.4"]).is_err(), "not the name itself");
        assert!(ok(Some("xinternal.example"), 443, false, &["172.16.0.4"]).is_err());
        // A public answer on a rule's port is the rule's to admit; plain HTTP only by a rule.
        assert!(ok(Some("a.internal.example"), 8080, false, &["93.184.216.34"]).is_ok());
        assert_eq!(
            ok(Some("example.com"), 80, true, &["93.184.216.34"]),
            Err((ips(&["93.184.216.34"])[0], "plain_http_not_allowed"))
        );
        assert!(ok(Some("example.com"), 443, false, &["93.184.216.34"]).is_ok(), "the production policy stays");
        // What is always refused stays refused, whatever names it: a rebinding name included.
        for special in
            ["127.0.0.1", "169.254.169.254", "0.0.0.0", "::1", "fe80::1", "::ffff:127.0.0.1", "64:ff9b::a00:1"]
        {
            assert!(ok(Some("nas.lan"), 5001, false, &["10.1.2.3", special]).is_err(), "{special}");
        }
        // Nor a cloud metadata service inside a range a rule admits.
        let wide = Allow::parse("100.64.0.0/10:80 meta.lan:80").unwrap();
        for metadata in [
            "100.100.100.200",
            "168.63.129.16",
            "fd00:ec2::254",
            "fd20:ce::254",
            "fd00:c1::a9fe:a9fe",
            "::ffff:100.100.100.200",
        ] {
            assert_eq!(wide.vet(None, 80, true, &ips(&[metadata]), None).map_err(|e| e.1), Err("cloud_metadata"));
            assert!(wide.vet(Some("meta.lan"), 80, true, &ips(&[metadata]), None).is_err(), "{metadata} by name");
        }
        assert!(wide.vet(None, 80, true, &ips(&["100.100.100.201"]), None).is_ok());
        // An IPv4-mapped rule is the IPv4 one it names.
        let mapped = Allow::parse("[::ffff:192.168.7.0/120]:80").unwrap();
        assert_eq!(mapped, Allow::parse("192.168.7.0/24:80").unwrap());
        assert!(mapped.vet(None, 80, true, &ips(&["192.168.7.9"]), None).is_ok());
        let all = Allow::parse("0.0.0.0/0:80").unwrap();
        assert!(all.vet(None, 80, true, &ips(&["127.0.0.1"]), None).is_err());
        assert!(all.vet(None, 80, true, &ips(&["169.254.169.254"]), None).is_err());
        assert!(all.vet(None, 80, true, &ips(&["::1"]), None).is_err());
        assert!(all.vet(None, 80, true, &ips(&["10.0.0.1"]), None).is_ok());
        // The bench fixture's address is still reached only by its name.
        let fixture = BenchFixture::parse("fixture.bench=10.250.250.10").unwrap();
        let wide = Allow::parse("10.0.0.0/8:443").unwrap();
        assert!(wide.vet(None, 443, false, &ips(&["10.250.250.10"]), Some(&fixture)).is_err());
    }

    #[test]
    fn mapped_addresses_dial_as_ipv4() {
        let mapped: IpAddr = "::ffff:8.8.8.8".parse().unwrap();
        assert_eq!(dial_address(mapped), IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)));
        let native: IpAddr = "2606:4700:4700::1111".parse().unwrap();
        assert_eq!(dial_address(native), native);
    }
}
