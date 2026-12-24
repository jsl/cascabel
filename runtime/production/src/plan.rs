//! Validated startup declaration (`ProductionPlan`) and deterministic machine-readable manifests.

use cascabel_core::is_clean_path;
use cascabel_deploy::{Ipv4, TrustedProxies, MAX_IN_FLIGHT_CAP};
use cascabel_deploy_shell::DrainCoordinator;
use cascabel_dispatch::listener::{Budgets, Limits};
use cascabel_json::{encode, Json, Member, Number};
use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

/// Transport security mode bound in `ProductionPlan`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportMode {
    PlainTcp,
    Tls,
}

impl TransportMode {
    /// Stable lowercase mode name for manifest output.
    pub fn as_str(self) -> &'static str {
        match self {
            TransportMode::PlainTcp => "plain_tcp",
            TransportMode::Tls => "tls",
        }
    }
}

/// Worker restart budget for external supervision (`supervise.py`). Beyond it, a service that
/// was ready restarts more slowly, and one that never was ready stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestartPolicy {
    pub max_restarts: u32,
    pub restart_window_ms: u64,
}

impl RestartPolicy {
    /// Default supervision restart budget (`3` restarts within `5000 ms`).
    pub fn standard() -> RestartPolicy {
        RestartPolicy {
            max_restarts: 3,
            restart_window_ms: 5000,
        }
    }
}

/// Probe and drain readiness policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadinessPolicy {
    pub livez_path: String,
    pub readyz_path: String,
    pub require_deps_healthy: bool,
    pub fail_closed_on_drain: bool,
}

impl ReadinessPolicy {
    /// Default `/livez` and `/readyz` probe configuration failing closed on drain and critical deps.
    pub fn standard() -> ReadinessPolicy {
        ReadinessPolicy {
            livez_path: "/livez".to_string(),
            readyz_path: "/readyz".to_string(),
            require_deps_healthy: true,
            fail_closed_on_drain: true,
        }
    }
}

/// Unvalidated startup declaration passed to `ProductionPlan::validate`.
#[derive(Clone)]
pub struct ProductionConfig {
    pub transport: TransportMode,
    pub bind_addr: String,
    pub max_connections: usize,
    pub max_per_peer_connections: usize,
    pub max_tls_handshakes: usize,
    pub max_request_bytes: usize,
    pub max_aggregate_request_bytes: usize,
    pub max_response_bytes: usize,
    pub max_pending_requests: usize,
    pub max_pending_bytes: usize,
    pub worker_threads: usize,
    pub max_db_conns: usize,
    pub max_outbound_conns: usize,
    pub max_stream_subscribers: usize,
    pub handshake_timeout_ms: u64,
    pub read_timeout_ms: u64,
    pub handler_timeout_ms: u64,
    pub drain_grace_ms: u64,
    pub restart_policy: RestartPolicy,
    pub trusted_proxies: TrustedProxies,
    pub readiness: ReadinessPolicy,
}

impl ProductionConfig {
    /// Conservative production defaults bound to `bind_addr`.
    pub fn standard(bind_addr: &str) -> ProductionConfig {
        ProductionConfig {
            transport: TransportMode::PlainTcp,
            bind_addr: bind_addr.to_string(),
            max_connections: 128,
            max_per_peer_connections: 32,
            max_tls_handshakes: 32,
            max_request_bytes: 64 * 1024,
            max_aggregate_request_bytes: 4 * 1024 * 1024,
            max_response_bytes: 1024 * 1024,
            max_pending_requests: 64,
            max_pending_bytes: 4 * 1024 * 1024,
            worker_threads: 4,
            max_db_conns: 8,
            max_outbound_conns: 16,
            max_stream_subscribers: 32,
            handshake_timeout_ms: 5000,
            read_timeout_ms: 5000,
            handler_timeout_ms: 5000,
            drain_grace_ms: 10_000,
            restart_policy: RestartPolicy::standard(),
            trusted_proxies: TrustedProxies::empty(),
            readiness: ReadinessPolicy::standard(),
        }
    }

    /// Validates this configuration into an immutable `ProductionPlan`.
    pub fn validate(self) -> Result<ProductionPlan, PlanError> {
        ProductionPlan::validate(self)
    }
}

/// Structured startup validation error refusing zero, impossible, or inconsistent limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    InvalidBindAddress,
    ZeroMaxConnections,
    ConnectionsExceedCap,
    ZeroPerPeerConnections,
    PerPeerExceedsConnections,
    ZeroHandshakes,
    HandshakesExceedConnections,
    ZeroMaxRequestBytes,
    AggregateRequestBytesTooSmall,
    ResponseBytesTooSmall,
    ZeroPendingRequests,
    PendingRequestsLessThanWorkers,
    PendingRequestsExceedCap,
    ZeroPendingBytes,
    PendingBytesTooSmall,
    ZeroWorkerThreads,
    ZeroDbConns,
    ZeroOutboundConns,
    ZeroStreamSubscribers,
    StreamSubscribersExceedConnections,
    ZeroHandshakeTimeout,
    ZeroReadTimeout,
    ZeroHandlerTimeout,
    ZeroDrainGrace,
    ZeroRestartWindow,
    InvalidProbePath,
    DuplicateProbePaths,
    DrainMustFailClosed,
}

impl PlanError {
    /// Stable machine-readable error code.
    pub fn code(self) -> &'static str {
        match self {
            PlanError::InvalidBindAddress => "production.plan.invalid_bind_address",
            PlanError::ZeroMaxConnections => "production.plan.zero_max_connections",
            PlanError::ConnectionsExceedCap => "production.plan.connections_exceed_cap",
            PlanError::ZeroPerPeerConnections => "production.plan.zero_per_peer_connections",
            PlanError::PerPeerExceedsConnections => "production.plan.per_peer_exceeds_connections",
            PlanError::ZeroHandshakes => "production.plan.zero_handshakes",
            PlanError::HandshakesExceedConnections => "production.plan.handshakes_exceed_connections",
            PlanError::ZeroMaxRequestBytes => "production.plan.zero_max_request_bytes",
            PlanError::AggregateRequestBytesTooSmall => "production.plan.aggregate_request_bytes_too_small",
            PlanError::ResponseBytesTooSmall => "production.plan.response_bytes_too_small",
            PlanError::ZeroPendingRequests => "production.plan.zero_pending_requests",
            PlanError::PendingRequestsLessThanWorkers => "production.plan.pending_requests_less_than_workers",
            PlanError::PendingRequestsExceedCap => "production.plan.pending_requests_exceed_cap",
            PlanError::ZeroPendingBytes => "production.plan.zero_pending_bytes",
            PlanError::PendingBytesTooSmall => "production.plan.pending_bytes_too_small",
            PlanError::ZeroWorkerThreads => "production.plan.zero_worker_threads",
            PlanError::ZeroDbConns => "production.plan.zero_db_conns",
            PlanError::ZeroOutboundConns => "production.plan.zero_outbound_conns",
            PlanError::ZeroStreamSubscribers => "production.plan.zero_stream_subscribers",
            PlanError::StreamSubscribersExceedConnections => "production.plan.stream_subscribers_exceed_connections",
            PlanError::ZeroHandshakeTimeout => "production.plan.zero_handshake_timeout",
            PlanError::ZeroReadTimeout => "production.plan.zero_read_timeout",
            PlanError::ZeroHandlerTimeout => "production.plan.zero_handler_timeout",
            PlanError::ZeroDrainGrace => "production.plan.zero_drain_grace",
            PlanError::ZeroRestartWindow => "production.plan.zero_restart_window",
            PlanError::InvalidProbePath => "production.plan.invalid_probe_path",
            PlanError::DuplicateProbePaths => "production.plan.duplicate_probe_paths",
            PlanError::DrainMustFailClosed => "production.plan.drain_must_fail_closed",
        }
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

fn valid_probe_path(path: &str) -> bool {
    if !path.starts_with('/') || path.len() < 2 {
        return false;
    }
    if path.bytes().any(|b| b <= 32 || b >= 127 || b == b'?' || b == b'#') {
        return false;
    }
    is_clean_path(path.as_bytes())
}

/// Validated, immutable production operational plan.
#[derive(Clone)]
pub struct ProductionPlan {
    transport: TransportMode,
    bind_addr: SocketAddr,
    max_connections: usize,
    max_per_peer_connections: usize,
    max_tls_handshakes: usize,
    max_request_bytes: usize,
    max_aggregate_request_bytes: usize,
    max_response_bytes: usize,
    max_pending_requests: usize,
    max_pending_bytes: usize,
    worker_threads: usize,
    max_db_conns: usize,
    max_outbound_conns: usize,
    max_stream_subscribers: usize,
    handshake_timeout_ms: u64,
    read_timeout_ms: u64,
    handler_timeout_ms: u64,
    drain_grace_ms: u64,
    restart_policy: RestartPolicy,
    trusted_proxies: TrustedProxies,
    readiness: ReadinessPolicy,
}

impl ProductionPlan {
    /// Validates every operational budget and policy, refusing zero, impossible, or
    /// inconsistent values with a structured `PlanError`.
    pub fn validate(cfg: ProductionConfig) -> Result<ProductionPlan, PlanError> {
        let bind_addr = SocketAddr::from_str(cfg.bind_addr.trim())
            .map_err(|_| PlanError::InvalidBindAddress)?;
        if cfg.max_connections == 0 {
            return Err(PlanError::ZeroMaxConnections);
        }
        if (cfg.max_connections as u64) > MAX_IN_FLIGHT_CAP {
            return Err(PlanError::ConnectionsExceedCap);
        }
        if cfg.max_per_peer_connections == 0 {
            return Err(PlanError::ZeroPerPeerConnections);
        }
        if cfg.max_per_peer_connections > cfg.max_connections {
            return Err(PlanError::PerPeerExceedsConnections);
        }
        if cfg.max_tls_handshakes == 0 {
            return Err(PlanError::ZeroHandshakes);
        }
        if cfg.max_tls_handshakes > cfg.max_connections {
            return Err(PlanError::HandshakesExceedConnections);
        }
        if cfg.max_request_bytes == 0 {
            return Err(PlanError::ZeroMaxRequestBytes);
        }
        if cfg.max_aggregate_request_bytes < cfg.max_request_bytes {
            return Err(PlanError::AggregateRequestBytesTooSmall);
        }
        if cfg.max_response_bytes < 1024 {
            return Err(PlanError::ResponseBytesTooSmall);
        }
        if cfg.worker_threads == 0 {
            return Err(PlanError::ZeroWorkerThreads);
        }
        if cfg.max_pending_requests == 0 {
            return Err(PlanError::ZeroPendingRequests);
        }
        if cfg.max_pending_requests < cfg.worker_threads {
            return Err(PlanError::PendingRequestsLessThanWorkers);
        }
        if (cfg.max_pending_requests as u64) > MAX_IN_FLIGHT_CAP {
            return Err(PlanError::PendingRequestsExceedCap);
        }
        if cfg.max_pending_bytes == 0 {
            return Err(PlanError::ZeroPendingBytes);
        }
        if cfg.max_pending_bytes < cfg.max_request_bytes {
            return Err(PlanError::PendingBytesTooSmall);
        }
        if cfg.max_db_conns == 0 {
            return Err(PlanError::ZeroDbConns);
        }
        if cfg.max_outbound_conns == 0 {
            return Err(PlanError::ZeroOutboundConns);
        }
        if cfg.max_stream_subscribers == 0 {
            return Err(PlanError::ZeroStreamSubscribers);
        }
        if cfg.max_stream_subscribers > cfg.max_connections {
            return Err(PlanError::StreamSubscribersExceedConnections);
        }
        if cfg.handshake_timeout_ms == 0 {
            return Err(PlanError::ZeroHandshakeTimeout);
        }
        if cfg.read_timeout_ms == 0 {
            return Err(PlanError::ZeroReadTimeout);
        }
        if cfg.handler_timeout_ms == 0 {
            return Err(PlanError::ZeroHandlerTimeout);
        }
        if cfg.drain_grace_ms == 0 {
            return Err(PlanError::ZeroDrainGrace);
        }
        if cfg.restart_policy.restart_window_ms == 0 {
            return Err(PlanError::ZeroRestartWindow);
        }
        if !valid_probe_path(&cfg.readiness.livez_path)
            || !valid_probe_path(&cfg.readiness.readyz_path)
        {
            return Err(PlanError::InvalidProbePath);
        }
        if cfg.readiness.livez_path == cfg.readiness.readyz_path {
            return Err(PlanError::DuplicateProbePaths);
        }
        if !cfg.readiness.fail_closed_on_drain {
            return Err(PlanError::DrainMustFailClosed);
        }

        Ok(ProductionPlan {
            transport: cfg.transport,
            bind_addr,
            max_connections: cfg.max_connections,
            max_per_peer_connections: cfg.max_per_peer_connections,
            max_tls_handshakes: cfg.max_tls_handshakes,
            max_request_bytes: cfg.max_request_bytes,
            max_aggregate_request_bytes: cfg.max_aggregate_request_bytes,
            max_response_bytes: cfg.max_response_bytes,
            max_pending_requests: cfg.max_pending_requests,
            max_pending_bytes: cfg.max_pending_bytes,
            worker_threads: cfg.worker_threads,
            max_db_conns: cfg.max_db_conns,
            max_outbound_conns: cfg.max_outbound_conns,
            max_stream_subscribers: cfg.max_stream_subscribers,
            handshake_timeout_ms: cfg.handshake_timeout_ms,
            read_timeout_ms: cfg.read_timeout_ms,
            handler_timeout_ms: cfg.handler_timeout_ms,
            drain_grace_ms: cfg.drain_grace_ms,
            restart_policy: cfg.restart_policy,
            trusted_proxies: cfg.trusted_proxies,
            readiness: cfg.readiness,
        })
    }

    pub fn transport(&self) -> TransportMode { self.transport }
    pub fn bind_socket_addr(&self) -> SocketAddr { self.bind_addr }
    pub fn max_connections(&self) -> usize { self.max_connections }
    pub fn max_per_peer_connections(&self) -> usize { self.max_per_peer_connections }
    pub fn max_tls_handshakes(&self) -> usize { self.max_tls_handshakes }
    pub fn max_request_bytes(&self) -> usize { self.max_request_bytes }
    pub fn max_aggregate_request_bytes(&self) -> usize { self.max_aggregate_request_bytes }
    pub fn max_response_bytes(&self) -> usize { self.max_response_bytes }
    pub fn max_pending_requests(&self) -> usize { self.max_pending_requests }
    pub fn max_pending_bytes(&self) -> usize { self.max_pending_bytes }
    pub fn worker_threads(&self) -> usize { self.worker_threads }
    pub fn max_db_conns(&self) -> usize { self.max_db_conns }
    pub fn max_outbound_conns(&self) -> usize { self.max_outbound_conns }
    pub fn max_stream_subscribers(&self) -> usize { self.max_stream_subscribers }
    pub fn handshake_timeout_ms(&self) -> u64 { self.handshake_timeout_ms }
    pub fn read_timeout_ms(&self) -> u64 { self.read_timeout_ms }
    pub fn handler_timeout_ms(&self) -> u64 { self.handler_timeout_ms }
    pub fn drain_grace_ms(&self) -> u64 { self.drain_grace_ms }
    pub fn handshake_timeout(&self) -> Duration { Duration::from_millis(self.handshake_timeout_ms) }
    pub fn read_timeout(&self) -> Duration { Duration::from_millis(self.read_timeout_ms) }
    pub fn handler_timeout(&self) -> Duration { Duration::from_millis(self.handler_timeout_ms) }
    pub fn drain_grace(&self) -> Duration { Duration::from_millis(self.drain_grace_ms) }
    pub fn restart_policy(&self) -> RestartPolicy { self.restart_policy }
    pub fn trusted_proxies(&self) -> &TrustedProxies { &self.trusted_proxies }
    pub fn readiness(&self) -> &ReadinessPolicy { &self.readiness }

    /// Converts validated operational budgets into `cascabel_dispatch::listener::Limits`.
    pub fn dispatch_limits(&self) -> Limits {
        Limits {
            connections: self.max_connections,
            handshakes: self.max_tls_handshakes,
            streams: self.max_stream_subscribers,
            workers: self.worker_threads,
            requests: self.max_pending_requests,
            reply_bytes: self.max_response_bytes,
            request_timeout: self.handler_timeout(),
            transport_timeout: self.read_timeout(),
            grace: self.drain_grace(),
        }
    }

    /// Converts per-peer and aggregate request-byte budgets into `cascabel_dispatch::listener::Budgets`.
    pub fn dispatch_budgets(&self) -> Budgets {
        Budgets {
            max_per_peer_connections: self.max_per_peer_connections,
            max_request_bytes: self.max_request_bytes,
            max_aggregate_request_bytes: self.max_aggregate_request_bytes,
        }
    }

    /// Constructs a `DrainCoordinator` bound to `max_pending_requests` and `drain_grace_ms`.
    pub fn drain_coordinator(&self) -> DrainCoordinator {
        match DrainCoordinator::new(self.max_pending_requests as u64, self.drain_grace_ms) {
            Ok(coord) => coord,
            Err(e) => panic!("ProductionPlan invalid drain coordinator: {}", e.code()),
        }
    }

    /// CLI flags matching `runtime/supervision/supervise.py` for this plan's restart/drain policy.
    pub fn supervise_args(&self) -> Vec<String> {
        let window_s = format!("{:.3}", (self.restart_policy.restart_window_ms as f64) / 1000.0);
        // Give the external supervisor a small margin above the worker's own drain_grace_ms.
        let grace_s = format!("{:.3}", ((self.drain_grace_ms.saturating_add(500)) as f64) / 1000.0);
        vec![
            "--restarts".to_string(),
            self.restart_policy.max_restarts.to_string(),
            "--window".to_string(),
            window_s,
            "--grace".to_string(),
            grace_s,
        ]
    }

    /// Deterministic line-oriented manifest binding every validated budget and policy.
    pub fn manifest_lines(&self) -> Vec<String> {
        vec![
            "schema=cascabel-production-plan/1".to_string(),
            format!("transport={}", self.transport.as_str()),
            format!("bind_addr={}", self.bind_addr),
            format!("max_connections={}", self.max_connections),
            format!("max_per_peer_connections={}", self.max_per_peer_connections),
            format!("max_tls_handshakes={}", self.max_tls_handshakes),
            format!("max_request_bytes={}", self.max_request_bytes),
            format!("max_aggregate_request_bytes={}", self.max_aggregate_request_bytes),
            format!("max_response_bytes={}", self.max_response_bytes),
            format!("max_pending_requests={}", self.max_pending_requests),
            format!("max_pending_bytes={}", self.max_pending_bytes),
            format!("worker_threads={}", self.worker_threads),
            format!("max_db_conns={}", self.max_db_conns),
            format!("max_outbound_conns={}", self.max_outbound_conns),
            format!("max_stream_subscribers={}", self.max_stream_subscribers),
            format!("handshake_timeout_ms={}", self.handshake_timeout_ms),
            format!("read_timeout_ms={}", self.read_timeout_ms),
            format!("handler_timeout_ms={}", self.handler_timeout_ms),
            format!("drain_grace_ms={}", self.drain_grace_ms),
            format!("restart_max_restarts={}", self.restart_policy.max_restarts),
            format!("restart_window_ms={}", self.restart_policy.restart_window_ms),
            format!("trusted_proxy_cidrs={}", self.trusted_proxies.len()),
            format!(
                "trusted_proxy_loopback={}",
                self.trusted_proxies.is_trusted(Ipv4::LOCALHOST)
            ),
            format!("livez_path={}", self.readiness.livez_path),
            format!("readyz_path={}", self.readiness.readyz_path),
            format!("require_deps_healthy={}", self.readiness.require_deps_healthy),
            format!("fail_closed_on_drain={}", self.readiness.fail_closed_on_drain),
        ]
    }

    /// Deterministic JSON manifest encoded with `cascabel_json` and parseable by `cascabel_json::decode`.
    pub fn manifest_json(&self) -> Vec<u8> {
        let doc = json_obj(vec![
            ("schema", json_text("cascabel-production-plan/1")),
            ("transport", json_text(self.transport.as_str())),
            ("bind_addr", json_text(&self.bind_addr.to_string())),
            (
                "connection_budgets",
                json_obj(vec![
                    ("max_connections", json_u64(self.max_connections as u64)),
                    (
                        "max_per_peer_connections",
                        json_u64(self.max_per_peer_connections as u64),
                    ),
                    ("max_tls_handshakes", json_u64(self.max_tls_handshakes as u64)),
                ]),
            ),
            (
                "memory_budgets",
                json_obj(vec![
                    ("max_request_bytes", json_u64(self.max_request_bytes as u64)),
                    (
                        "max_aggregate_request_bytes",
                        json_u64(self.max_aggregate_request_bytes as u64),
                    ),
                    ("max_response_bytes", json_u64(self.max_response_bytes as u64)),
                    (
                        "max_pending_requests",
                        json_u64(self.max_pending_requests as u64),
                    ),
                    ("max_pending_bytes", json_u64(self.max_pending_bytes as u64)),
                ]),
            ),
            (
                "execution_budgets",
                json_obj(vec![
                    ("worker_threads", json_u64(self.worker_threads as u64)),
                    ("max_db_conns", json_u64(self.max_db_conns as u64)),
                    ("max_outbound_conns", json_u64(self.max_outbound_conns as u64)),
                    (
                        "max_stream_subscribers",
                        json_u64(self.max_stream_subscribers as u64),
                    ),
                ]),
            ),
            (
                "deadlines_ms",
                json_obj(vec![
                    ("handshake_timeout_ms", json_u64(self.handshake_timeout_ms)),
                    ("read_timeout_ms", json_u64(self.read_timeout_ms)),
                    ("handler_timeout_ms", json_u64(self.handler_timeout_ms)),
                    ("drain_grace_ms", json_u64(self.drain_grace_ms)),
                ]),
            ),
            (
                "restart_policy",
                json_obj(vec![
                    ("max_restarts", json_u64(self.restart_policy.max_restarts as u64)),
                    ("restart_window_ms", json_u64(self.restart_policy.restart_window_ms)),
                ]),
            ),
            (
                "trusted_proxies",
                json_obj(vec![
                    ("cidr_count", json_u64(self.trusted_proxies.len() as u64)),
                    (
                        "trusts_loopback",
                        Json::Bool(self.trusted_proxies.is_trusted(Ipv4::LOCALHOST)),
                    ),
                ]),
            ),
            (
                "readiness_policy",
                json_obj(vec![
                    ("livez_path", json_text(&self.readiness.livez_path)),
                    ("readyz_path", json_text(&self.readiness.readyz_path)),
                    (
                        "require_deps_healthy",
                        Json::Bool(self.readiness.require_deps_healthy),
                    ),
                    (
                        "fail_closed_on_drain",
                        Json::Bool(self.readiness.fail_closed_on_drain),
                    ),
                ]),
            ),
        ]);
        let bytes = encode(&doc);
        cascabel_json::dispose(doc);
        bytes
    }

    /// Convenience UTF-8 wrapper around `manifest_json()`.
    pub fn manifest_json_string(&self) -> String {
        String::from_utf8(self.manifest_json()).expect("cascabel_json encodes UTF-8")
    }
}

fn json_text(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn json_u64(v: u64) -> Json {
    Json::Number(Number::from_u64(v))
}

fn json_obj(members: Vec<(&str, Json)>) -> Json {
    let mut out = Vec::with_capacity(members.len());
    for (k, v) in members {
        out.push(Member {
            key: k.as_bytes().to_vec(),
            value: v,
        });
    }
    Json::Object(out)
}
