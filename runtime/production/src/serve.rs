//! Single blessed production serving entry point (`serve_production`).
//!
//! Composes `ProductionPlan`, `DrainCoordinator` (`/livez`, `/readyz`, monotone drain),
//! `cascabel_dispatch::listener::serve_bounded_with_gate`, `RequestOrigin`, and
//! `cascabel_worker::run` process supervision.

use crate::origin::resolve_request_origin;
use crate::plan::{ProductionPlan, TransportMode};
use cascabel::server::Transport;
use cascabel::{Method, Request, Response, Router};
use cascabel_deploy_shell::DrainCoordinator;
use cascabel_dispatch::listener::{serve_bounded_with_gate, RequestGate};
use cascabel_observe_shell::Health;
use std::io::{self, Read};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::signal::{Signal, Signals};
use std::sync::Arc;
use std::thread;

/// Hooks for production readiness notification and external drain triggers.
pub struct ProductionHooks {
    on_ready: Option<Box<dyn FnOnce(u16) + Send>>,
    drain_on_signals: bool,
    drain_on_stdin: bool,
}

impl ProductionHooks {
    /// Default hooks with no signal/stdin watchers and no ready callback.
    pub fn new() -> ProductionHooks {
        ProductionHooks {
            on_ready: None,
            drain_on_signals: false,
            drain_on_stdin: false,
        }
    }

    /// Invoked with the bound local port immediately after `DrainCoordinator::mark_ready`.
    pub fn with_on_ready<F: FnOnce(u16) + Send + 'static>(mut self, f: F) -> ProductionHooks {
        self.on_ready = Some(Box::new(f));
        self
    }

    /// Subscribes to `SIGTERM`/`SIGINT` before spawning worker threads (must be called
    /// before any thread is spawned in the process).
    pub fn with_signal_drain(mut self, enabled: bool) -> ProductionHooks {
        self.drain_on_signals = enabled;
        self
    }

    /// Spawns a watcher reading stdin; triggers `begin_drain` on EOF or `"drain"`/`"stop"`.
    pub fn with_stdin_drain(mut self, enabled: bool) -> ProductionHooks {
        self.drain_on_stdin = enabled;
        self
    }
}

impl Default for ProductionHooks {
    fn default() -> ProductionHooks {
        ProductionHooks::new()
    }
}

/// Installs a `SIGTERM`/`SIGINT` watcher that calls `coord.begin_drain()`.
///
/// Must be called on the main thread before spawning any threads (`std::signal::Signals::new`).
pub fn install_signal_drain(coord: DrainCoordinator) -> io::Result<()> {
    let signals = Signals::new(&[Signal::Terminate, Signal::Interrupt])?;
    thread::Builder::new().spawn(move || {
        let _ = signals.wait();
        coord.begin_drain();
    })?;
    Ok(())
}

/// Installs a stdin watcher that calls `coord.begin_drain()` on EOF or `"drain"`/`"stop"`.
pub fn install_stdin_drain(coord: DrainCoordinator) -> io::Result<()> {
    thread::Builder::new().spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 64];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => {
                    coord.begin_drain();
                    break;
                }
                Ok(n) => {
                    let s = String::from_utf8_lossy(&buf[..n]);
                    if s.contains("drain") || s.contains("stop") {
                        coord.begin_drain();
                        break;
                    }
                }
                Err(_) => {
                    coord.begin_drain();
                    break;
                }
            }
        }
    })?;
    Ok(())
}

struct ProductionGate {
    coord: DrainCoordinator,
    health: Option<Arc<Health>>,
    livez_path: String,
    readyz_path: String,
    require_deps_healthy: bool,
}

impl RequestGate for ProductionGate {
    fn probe(&self, req: &Request) -> Option<Response> {
        if req.method != Method::Get && req.method != Method::Head {
            return None;
        }
        if req.path == self.livez_path {
            return Some(self.coord.livez());
        }
        if req.path == self.readyz_path {
            let resp = match &self.health {
                Some(h) if self.require_deps_healthy => self.coord.readyz(h),
                _ => self.coord.readyz_flag(true),
            };
            return Some(resp);
        }
        None
    }

    fn execute(&self, dispatch_fn: &mut dyn FnMut() -> Option<Response>) -> Option<Response> {
        // Linear `InFlightToken` guarantees every admitted request finishes or is counted
        // before `DrainCoordinator::mark_stopped()` can succeed.
        let token = match self.coord.admit() {
            Some(t) => t,
            None => return Some(Response::new(503)),
        };
        let result = dispatch_fn();
        self.coord.finish(token);
        result
    }
}

/// Blessed production serving entry point composing `ProductionPlan`, `DrainCoordinator`
/// (`/livez` + `/readyz`), `RequestOrigin`, and bounded `listener::serve_bounded_with_gate`.
///
/// Returns `Ok(true)` if graceful drain completed within `plan.drain_grace_ms()`, or
/// `Ok(false)` if the `drain_grace_ms` upper bound expired before all work finished.
pub fn serve_production<S, T, F>(
    plan: &ProductionPlan,
    listener: TcpListener,
    router: Router<S>,
    state: S,
    coord: DrainCoordinator,
    health: Option<Arc<Health>>,
    mut hooks: ProductionHooks,
    wrap: F,
) -> io::Result<bool>
where
    S: Send + Sync + 'static,
    T: Transport + Send + 'static,
    F: Fn(TcpStream) -> Option<T> + Send + Sync + 'static,
{
    if hooks.drain_on_signals {
        install_signal_drain(coord.clone())?;
    }
    if hooks.drain_on_stdin {
        install_stdin_drain(coord.clone())?;
    }

    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let _ = coord.mark_ready();
    if let Some(on_ready) = hooks.on_ready.take() {
        on_ready(port);
    }

    let gate = Arc::new(ProductionGate {
        coord: coord.clone(),
        health,
        livez_path: plan.readiness().livez_path.clone(),
        readyz_path: plan.readiness().readyz_path.clone(),
        require_deps_healthy: plan.readiness().require_deps_healthy,
    });

    let proxies = plan.trusted_proxies().clone();
    let transport_is_tls = plan.transport() == TransportMode::Tls;
    let prepare = move |mut req: Request, peer_ip: IpAddr| -> Request {
        let origin = resolve_request_origin(&proxies, peer_ip, &req, transport_is_tls);
        req.peer = Some(origin.resolved_client());
        req
    };

    let stop = coord.shutdown_signal();
    let limits = plan.dispatch_limits();
    let budgets = plan.dispatch_budgets();
    let res = serve_bounded_with_gate(
        listener,
        router,
        state,
        limits,
        budgets,
        stop,
        wrap,
        prepare,
        gate,
    );
    if matches!(res, Ok(true)) {
        let _ = coord.mark_stopped();
    }
    res
}

/// Plain-TCP specialization of `serve_production`, refusing plans configured for `TransportMode::Tls`.
pub fn serve_production_tcp<S>(
    plan: &ProductionPlan,
    listener: TcpListener,
    router: Router<S>,
    state: S,
    coord: DrainCoordinator,
    health: Option<Arc<Health>>,
    hooks: ProductionHooks,
) -> io::Result<bool>
where
    S: Send + Sync + 'static,
{
    if plan.transport() != TransportMode::PlainTcp {
        return Err(io::Error::other(
            "serve_production_tcp requires TransportMode::PlainTcp",
        ));
    }
    serve_production(plan, listener, router, state, coord, health, hooks, Some)
}

/// Supervised worker entry point composing `cascabel_worker::run` with `serve_production`.
///
/// # Safety
/// Must be called once at startup under `runtime/supervision/supervise.py` (which passes owned
/// `CASCABEL_LISTENER` and `CASCABEL_CONTROL` file descriptors).
pub unsafe fn serve_supervised_production<S, T, I, F>(
    plan: &ProductionPlan,
    coord: DrainCoordinator,
    init: I,
    health: Option<Arc<Health>>,
    install_signals: bool,
    wrap: F,
) -> io::Result<()>
where
    S: Send + Sync + 'static,
    T: Transport + Send + 'static,
    I: FnOnce() -> io::Result<(Router<S>, S)>,
    F: Fn(TcpStream) -> Option<T> + Send + Sync + 'static,
{
    if install_signals {
        install_signal_drain(coord.clone())?;
    }
    let stop = coord.shutdown_signal();
    let plan_cloned = plan.clone();
    unsafe {
        cascabel_worker::run(stop, init, move |listener, (router, state), _stop| {
            let drained = serve_production(
                &plan_cloned,
                listener,
                router,
                state,
                coord.clone(),
                health,
                ProductionHooks::new(),
                wrap,
            )?;
            if drained {
                Ok(())
            } else {
                Err(io::Error::other("drain grace expired"))
            }
        })
    }
}
