//! cascabel_testkit_shell: the test kit an agent uses to test an app it wrote, with no
//! browser and no socket. Rust dialect: tested, not proved. The pure half it calls
//! (`cascabel_testkit`: seeded `Rng`, `Shrink`, schema factories, `expect`) is proved; see
//! ../../PROOF-STATUS.md. What to declare and how: ../../USAGE.md.
//!
//! - `client`: `TestClient` drives a built `Router` in process (`Router::handle`): GET, form
//!   POST, typed procedure calls, as a signed-in principal; `TestResponse` asserts on status,
//!   headers, the HTML tree and JSON.
//! - `html`: a small HTML tree of the bytes a typed `Html` produced, queried with typed
//!   selectors (`Sel::tag(Tag::Form)`), never a regular expression.
//! - `factory`: rows of a `db_schema::EntityDef` from a seed, boundary rows and invalid rows,
//!   and the procedure arguments they make.
//! - `matrix`: every guarded registration × principal × object relation, compared with the
//!   proved decision (`cascabel_authz::decide`).
//! - `widget`: an island run through scripted messages with the server evaluator.
//! - `prop`: seeded property checks that shrink a counterexample by halving.
//! - `report`: every case, outcome and counterexample, as Markdown and JSON; `describe`.

pub mod client;
pub mod error;
pub mod factory;
pub mod html;
pub mod matrix;
pub mod prop;
pub mod report;
pub mod widget;

pub use cascabel_testkit::{Breach, Edge, Expect, Rng, Shrink};
pub use client::{Args, As, Session, SignIn, TestClient, TestResponse};
pub use error::{Failure, KitError};
pub use factory::{Factory, FactoryRow};
pub use html::{Doc, Sel};
pub use matrix::{Matrix, MatrixRow, Principal, Probe, Relation};
pub use prop::{for_all_ints, PropOutcome};
pub use report::{describe, CaseOutcome, Report};
pub use widget::Widget;
