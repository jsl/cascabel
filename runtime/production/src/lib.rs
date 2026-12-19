//! Production runtime composition & operational contract.
//!
//! Composes `ProductionPlan`, `RequestOrigin`, `DrainCoordinator` (`/livez` + `/readyz`),
//! `cascabel_dispatch::listener` bounded admission, and `cascabel_worker` process supervision
//! into a single blessed production serving entry point (`serve_production`).

pub mod origin;
pub mod plan;
pub mod serve;

pub use origin::{resolve_request_origin, EffectiveScheme, RequestOrigin};
pub use plan::{
    PlanError, ProductionConfig, ProductionPlan, ReadinessPolicy, RestartPolicy, TransportMode,
};
pub use serve::{
    install_signal_drain, install_stdin_drain, serve_production, serve_production_tcp,
    serve_supervised_production, ProductionHooks,
};
