//! Single immutable `RequestOrigin` resolved once per request from `TrustedProxies`.
//!
//! Rate limiting, logging, origin checks, and URL generation consume one consistent immutable
//! decision while `transport_peer` remains available for pre-TLS connection admission.

use cascabel::http::parse_host_header;
use cascabel::Request;
use cascabel_deploy_shell::{extract_client_ip, ipv4_to_ip_addr, TrustedProxies};
use std::net::IpAddr;

/// Effective URL scheme observed for the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectiveScheme {
    Http,
    Https,
}

impl EffectiveScheme {
    /// Lowercase scheme text (`"http"` or `"https"`).
    pub fn as_str(self) -> &'static str {
        match self {
            EffectiveScheme::Http => "http",
            EffectiveScheme::Https => "https",
        }
    }
}

/// Immutable per-request origin decision derived from socket peer, TLS state,
/// `TrustedProxies`, and `Host` / `X-Forwarded-*` headers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestOrigin {
    transport_peer: IpAddr,
    resolved_client: IpAddr,
    effective_scheme: EffectiveScheme,
    effective_host: Option<String>,
    via_trusted_proxy: bool,
}

impl RequestOrigin {
    /// Resolves a single immutable `RequestOrigin` for `req` arriving from `peer_ip`.
    pub fn resolve(
        proxies: &TrustedProxies,
        peer_ip: IpAddr,
        req: &Request,
        transport_is_tls: bool,
    ) -> RequestOrigin {
        resolve_request_origin(proxies, peer_ip, req, transport_is_tls)
    }

    /// Raw socket peer address (always available for pre-TLS / per-peer admission).
    pub fn transport_peer(&self) -> IpAddr {
        self.transport_peer
    }

    /// Client IP resolved right-to-left across `TrustedProxies` (equals canonical `transport_peer`
    /// whenever `!via_trusted_proxy`).
    pub fn resolved_client(&self) -> IpAddr {
        self.resolved_client
    }

    /// Effective request scheme (`Https` if TLS transport or trusted `X-Forwarded-Proto: https`).
    pub fn effective_scheme(&self) -> EffectiveScheme {
        self.effective_scheme
    }

    /// Effective validated host (`X-Forwarded-Host` if trusted proxy sent it, else `Host` header).
    pub fn effective_host(&self) -> Option<&str> {
        self.effective_host.as_deref()
    }

    /// True iff `transport_peer` matched `TrustedProxies`.
    pub fn via_trusted_proxy(&self) -> bool {
        self.via_trusted_proxy
    }

    /// Convenience check for `EffectiveScheme::Https`.
    pub fn is_https(&self) -> bool {
        self.effective_scheme == EffectiveScheme::Https
    }

    /// Canonical `scheme://host` origin string when `effective_host` is present.
    pub fn origin_url(&self) -> Option<String> {
        self.effective_host
            .as_ref()
            .map(|h| format!("{}://{}", self.effective_scheme.as_str(), h))
    }
}

fn validated_host_header(req: &Request) -> Option<String> {
    let mut raw_host: Option<&str> = None;
    for (k, v) in req.headers.iter() {
        if k.eq_ignore_ascii_case("host") {
            if raw_host.is_some() {
                return None;
            }
            raw_host = Some(v.as_str());
        }
    }
    let raw = raw_host?;
    let (host, port) = parse_host_header(raw)?;
    Some(match port {
        Some(p) => format!("{}:{}", host, p),
        None => host,
    })
}

fn has_xfh_header(req: &Request) -> bool {
    req.headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("x-forwarded-host"))
}

/// Resolves a single immutable `RequestOrigin` directly from `cascabel_deploy::resolve_forwarded`.
///
/// Never trusts `X-Forwarded-*` headers from untrusted peers.
pub fn resolve_request_origin(
    proxies: &TrustedProxies,
    peer_ip: IpAddr,
    req: &Request,
    transport_is_tls: bool,
) -> RequestOrigin {
    let forwarded = extract_client_ip(proxies, peer_ip, req);
    match forwarded {
        Some(info) if info.via_trusted_proxy() => {
            let resolved_client = ipv4_to_ip_addr(info.client_ip());
            let effective_scheme = if transport_is_tls || info.is_https() {
                EffectiveScheme::Https
            } else {
                EffectiveScheme::Http
            };
            let effective_host = if has_xfh_header(req) {
                info.forwarded_host()
                    .and_then(|h| parse_host_header(h).map(|(host, port)| match port {
                        Some(p) => format!("{}:{}", host, p),
                        None => host,
                    }))
            } else {
                validated_host_header(req)
            };
            RequestOrigin {
                transport_peer: peer_ip,
                resolved_client,
                effective_scheme,
                effective_host,
                via_trusted_proxy: true,
            }
        }
        Some(info) => RequestOrigin {
            transport_peer: peer_ip,
            resolved_client: ipv4_to_ip_addr(info.client_ip()),
            effective_scheme: if transport_is_tls {
                EffectiveScheme::Https
            } else {
                EffectiveScheme::Http
            },
            effective_host: validated_host_header(req),
            via_trusted_proxy: false,
        },
        None => RequestOrigin {
            transport_peer: peer_ip,
            resolved_client: peer_ip,
            effective_scheme: if transport_is_tls {
                EffectiveScheme::Https
            } else {
                EffectiveScheme::Http
            },
            effective_host: validated_host_header(req),
            via_trusted_proxy: false,
        },
    }
}
