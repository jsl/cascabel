//! The client's IP address: the TCP peer, unless the peer is a proxy the app declared
//! (`SecureBuilder::trusted_proxies`). Only then is `X-Forwarded-For` read, from the right:
//! each hop a trusted proxy appended is skipped, and the first address that a trusted proxy
//! did not add is the client. A router with no trusted proxy never reads the header, so a
//! client cannot choose the address that rate limits and logs see.

use std::net::IpAddr;
use std::str::FromStr;

/// The client of a request whose TCP peer is `peer` and whose `X-Forwarded-For` header
/// values are `forwarded` (in order). With no `trusted` proxy, `peer`.
pub fn client_ip(peer: Option<IpAddr>, forwarded: &[&str], trusted: &[IpAddr]) -> Option<IpAddr> {
    let mut client = peer?;
    if trusted.is_empty() {
        return Some(client);
    }
    let mut hops: Vec<&str> = Vec::new();
    for value in forwarded.iter() {
        for hop in value.split(',') {
            hops.push(hop.trim());
        }
    }
    let mut i = hops.len();
    while i > 0 && is_trusted(&client, trusted) {
        i -= 1;
        match parse_hop(hops[i]) {
            Some(ip) => client = ip,
            // A hop that is not an address: stop at the last proxy we trust.
            None => break,
        }
    }
    Some(client)
}

fn is_trusted(ip: &IpAddr, trusted: &[IpAddr]) -> bool {
    let ip = canonical(ip);
    trusted.iter().any(|t| canonical(t) == ip)
}

/// IPv4-mapped IPv6 (`::ffff:a.b.c.d`) compares equal to its IPv4 address.
fn canonical(ip: &IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => *ip,
        },
        IpAddr::V4(_) => *ip,
    }
}

fn parse_hop(hop: &str) -> Option<IpAddr> {
    if let Ok(ip) = IpAddr::from_str(hop) {
        return Some(ip);
    }
    // `[v6]` or `[v6]:port` or `v4:port`.
    let inner = if hop.starts_with('[') {
        match hop.find(']') {
            Some(end) => &hop[1..end],
            None => return None,
        }
    } else {
        match hop.rfind(':') {
            Some(at) if hop[..at].find(':').is_none() => &hop[..at],
            _ => return None,
        }
    };
    IpAddr::from_str(inner).ok()
}

/// Parses the declared proxies; the ones that are not IP addresses are returned as issues.
pub fn parse_trusted(proxies: &[&str]) -> (Vec<IpAddr>, Vec<String>) {
    let mut ips = Vec::new();
    let mut issues = Vec::new();
    for p in proxies.iter() {
        match IpAddr::from_str(p.trim()) {
            Ok(ip) => ips.push(ip),
            Err(_) => issues.push(format!("trusted_proxies: `{}` is not an IP address", p)),
        }
    }
    (ips, issues)
}
