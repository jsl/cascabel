//! Typed failures with stable machine-readable codes. A test case fails with a `Failure`:
//! one `KitError` (its `code()` never changes once published) and a detail for people,
//! usually the counterexample.

/// Why a test case failed. `code()` is the stable name tooling matches on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KitError {
    /// The response status was not the one expected.
    Status,
    /// A response header was missing or had another value.
    Header,
    /// The body is not the HTML the kit can read (unbalanced, or not markup).
    NotHtml,
    /// No element matched a selector, or a different number did.
    Element,
    /// An element's text or attribute differed.
    Content,
    /// The body is not JSON.
    NotJson,
    /// A JSON body or a procedure result differed.
    Json,
    /// A procedure answered with an error where a result was expected (or the reverse).
    Procedure,
    /// Arguments do not conform to the procedure's declared argument shape (not sent).
    ArgsShape,
    /// Signing in through the app's own sign-in route gave no session.
    SignIn,
    /// The factory found no row for this entity and seed.
    NoRow,
    /// A registration's observed outcome disagrees with the policy's decision.
    Policy,
    /// A registration has no probe, so the matrix did not test it.
    Unprobed,
    /// The policy table and the compiled policy disagree.
    PolicyTable,
    /// A widget message name is not declared by the island, or its payload is the wrong kind.
    Message,
    /// A widget's model or rendered view differed.
    Widget,
    /// A property was falsified; the detail is the shrunk counterexample.
    Property,
}

impl KitError {
    pub fn code(self) -> &'static str {
        match self {
            KitError::Status => "status",
            KitError::Header => "header",
            KitError::NotHtml => "not_html",
            KitError::Element => "element",
            KitError::Content => "content",
            KitError::NotJson => "not_json",
            KitError::Json => "json",
            KitError::Procedure => "procedure",
            KitError::ArgsShape => "args_shape",
            KitError::SignIn => "sign_in",
            KitError::NoRow => "no_row",
            KitError::Policy => "policy",
            KitError::Unprobed => "unprobed",
            KitError::PolicyTable => "policy_table",
            KitError::Message => "message",
            KitError::Widget => "widget",
            KitError::Property => "property",
        }
    }

    /// Every code, for documentation and for tools that list them.
    pub const ALL: [KitError; 17] = [
        KitError::Status, KitError::Header, KitError::NotHtml, KitError::Element, KitError::Content,
        KitError::NotJson, KitError::Json, KitError::Procedure, KitError::ArgsShape, KitError::SignIn,
        KitError::NoRow, KitError::Policy, KitError::Unprobed, KitError::PolicyTable, KitError::Message,
        KitError::Widget, KitError::Property,
    ];
}

/// A failed expectation: what kind, and the counterexample.
#[derive(Clone, Debug)]
pub struct Failure {
    pub error: KitError,
    pub detail: String,
}

impl Failure {
    pub fn new(error: KitError, detail: String) -> Failure {
        Failure { error, detail }
    }
}

/// `Ok(())` when `ok`, else a failure of kind `error`.
pub fn ensure(ok: bool, error: KitError, detail: impl FnOnce() -> String) -> Result<(), Failure> {
    if ok { Ok(()) } else { Err(Failure::new(error, detail())) }
}
