//! Thin typed adapter delegating all 10 catalog operations directly to `shed::catalog::*`.
//!
//! Zero duplicated query logic: all ranking, filtering, verdict lookup, non-inheritance,
//! blocker discovery, contract coverage queries, cursor binding, and JSON rendering are
//! performed by `shed::catalog`.

use shed::catalog::{
    query_compare, query_compare_contracts_with_snapshot_digest,
    query_contracts_with_snapshot_digest, query_evidence, query_example, query_explain,
    query_gaps_with_snapshot_digest, query_inspect, query_plan, query_search_with_snapshot_digest,
    render_query_response_json, CompareContractsQuery, CompareEndpoint, CompareQuery,
    ContractsQuery, EvidenceQuery, ExampleQuery, ExplainQuery, GapsQuery, InspectQuery, JsonValue,
    PlanQuery, QueryNextAction, QueryOperation, QueryOutcome, QueryProofScope, QueryReason,
    QueryResponse, SearchQuery, CATALOG_QUERY_KIND, CATALOG_QUERY_SCHEMA,
};

use crate::snapshot::LoadedSnapshot;
use crate::validate::{
    sanitize_text, validate_cursor, validate_impl_id, validate_limit, validate_package_id,
    validate_query, validate_token, validate_version, ValidationError,
};

pub const QUERY_SCHEMA: u32 = CATALOG_QUERY_SCHEMA;
pub const QUERY_KIND: &str = CATALOG_QUERY_KIND;

#[derive(Debug, Default)]
pub struct SearchParams {
    pub query: Option<String>,
    pub capability: Option<String>,
    pub target_platform: Option<String>,
    pub impl_id: Option<String>,
    pub include_synthetic: Option<bool>,
    pub include_unavailable: Option<bool>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

#[derive(Debug)]
pub struct InspectParams {
    pub package_id: String,
    pub version: Option<String>,
    pub include_synthetic: Option<bool>,
}

#[derive(Debug)]
pub struct ExampleParams {
    pub package_id: String,
    pub version: Option<String>,
    pub export: Option<String>,
    pub include_synthetic: Option<bool>,
}

#[derive(Debug)]
pub struct EvidenceParams {
    pub package_id: String,
    pub version: Option<String>,
    pub target_platform: Option<String>,
    pub impl_id: Option<String>,
    pub include_synthetic: Option<bool>,
}

#[derive(Debug)]
pub struct CompareParams {
    pub package_id: String,
    pub package_b: Option<String>,
    pub version: Option<String>,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub impl_a: Option<String>,
    pub impl_b: Option<String>,
    pub target_platform: Option<String>,
    pub include_synthetic: Option<bool>,
}

#[derive(Debug)]
pub struct PlanParams {
    pub package_id: String,
    pub version: Option<String>,
    pub target_platform: Option<String>,
    pub impl_id: Option<String>,
    pub include_synthetic: Option<bool>,
}

#[derive(Debug)]
pub struct ExplainParams {
    pub package_id: String,
    pub version: Option<String>,
    pub target_platform: Option<String>,
    pub impl_id: Option<String>,
    pub include_synthetic: Option<bool>,
}

#[derive(Debug)]
pub struct ContractsParams {
    pub package_id: String,
    pub version: Option<String>,
    pub impl_id: Option<String>,
    pub target_platform: Option<String>,
    pub bucket: Option<String>,
    pub include_synthetic: Option<bool>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

#[derive(Debug)]
pub struct GapsParams {
    pub package_id: String,
    pub version: Option<String>,
    pub impl_id: Option<String>,
    pub target_platform: Option<String>,
    pub include_synthetic: Option<bool>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

#[derive(Debug)]
pub struct CompareContractsParams {
    pub package_id: String,
    pub from_version: String,
    pub to_version: String,
    pub include_synthetic: Option<bool>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

pub fn render_response_json(resp: &QueryResponse) -> String {
    render_query_response_json(resp)
}

pub fn invalid_input_response(
    loaded: &LoadedSnapshot,
    operation: QueryOperation,
    err: &ValidationError,
) -> QueryResponse {
    let mut data = JsonValue::obj();
    data.insert("field".into(), JsonValue::from_str(err.field));
    data.insert(
        "message".into(),
        JsonValue::from_str(&sanitize_text(&err.message, false)),
    );
    QueryResponse {
        schema: CATALOG_QUERY_SCHEMA,
        kind: CATALOG_QUERY_KIND,
        operation,
        catalog_schema: loaded.snapshot.schema,
        catalog_mode: loaded.snapshot.catalog_mode,
        admission_authoritative: loaded.snapshot.catalog_mode.admission_authoritative(),
        snapshot_id: loaded.snapshot.snapshot_id.clone(),
        ok: false,
        outcome: QueryOutcome::InvalidRequest,
        reason: QueryReason::InvalidArgument,
        synthetic_included: false,
        proof_scope: QueryProofScope::conservative(false),
        next_action: QueryNextAction {
            kind: "fix_query_arguments",
            target: Some(err.field.to_string()),
            requires_human: false,
            summary: sanitize_text(&err.message, false),
        },
        data: JsonValue::Obj(data),
    }
}

pub fn run_search(loaded: &LoadedSnapshot, params: SearchParams) -> QueryResponse {
    let query = match params.query.as_deref() {
        Some(q) => match validate_query("query", q) {
            Ok(v) => Some(v),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Search, &e),
        },
        None => None,
    };
    let capability = match params.capability.as_deref() {
        Some(c) => match validate_token("capability", c) {
            Ok(v) => Some(v),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Search, &e),
        },
        None => None,
    };
    let target_platform = match params.target_platform.as_deref() {
        Some(t) => match validate_token("target_platform", t) {
            Ok(v) => Some(v),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Search, &e),
        },
        None => None,
    };
    let impl_id = match params.impl_id.as_deref() {
        Some(i) => match validate_impl_id("impl_id", i) {
            Ok(v) => Some(v),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Search, &e),
        },
        None => None,
    };
    let limit = match params.limit {
        Some(n) => match validate_limit(Some(n)) {
            Ok(v) => Some(v),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Search, &e),
        },
        None => None,
    };
    let cursor = match validate_cursor(params.cursor.as_deref()) {
        Ok(c) => c,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Search, &e),
    };

    query_search_with_snapshot_digest(
        &loaded.snapshot,
        &loaded.sha256,
        &SearchQuery {
            query,
            capability,
            target_platform,
            impl_id,
            include_synthetic: params.include_synthetic.unwrap_or(false),
            include_unavailable: params.include_unavailable.unwrap_or(false),
            limit,
            cursor,
        },
    )
}

pub fn run_inspect(loaded: &LoadedSnapshot, params: InspectParams) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Inspect, &e),
    };
    let version = match params.version.as_deref() {
        Some(v) => match validate_version("version", v) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Inspect, &e),
        },
        None => None,
    };

    query_inspect(
        &loaded.snapshot,
        &InspectQuery {
            package_id,
            version,
            include_synthetic: params.include_synthetic.unwrap_or(false),
        },
    )
}

pub fn run_example(loaded: &LoadedSnapshot, params: ExampleParams) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Example, &e),
    };
    let version = match params.version.as_deref() {
        Some(v) => match validate_version("version", v) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Example, &e),
        },
        None => None,
    };
    let export = match params.export.as_deref() {
        Some(e) => match validate_token("export", e) {
            Ok(s) => Some(s),
            Err(err) => return invalid_input_response(loaded, QueryOperation::Example, &err),
        },
        None => None,
    };

    query_example(
        &loaded.snapshot,
        &ExampleQuery {
            package_id,
            version,
            export,
            include_synthetic: params.include_synthetic.unwrap_or(false),
        },
    )
}

pub fn run_evidence(loaded: &LoadedSnapshot, params: EvidenceParams) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Evidence, &e),
    };
    let version = match params.version.as_deref() {
        Some(v) => match validate_version("version", v) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Evidence, &e),
        },
        None => None,
    };
    let target_platform = match params.target_platform.as_deref() {
        Some(t) => match validate_token("target_platform", t) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Evidence, &e),
        },
        None => None,
    };
    let impl_id = match params.impl_id.as_deref() {
        Some(i) => match validate_impl_id("impl_id", i) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Evidence, &e),
        },
        None => None,
    };

    query_evidence(
        &loaded.snapshot,
        &EvidenceQuery {
            package_id,
            version,
            impl_id,
            target_platform,
            include_synthetic: params.include_synthetic.unwrap_or(false),
        },
    )
}

pub fn run_compare(loaded: &LoadedSnapshot, params: CompareParams) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Compare, &e),
    };
    let target_platform = match params.target_platform.as_deref() {
        Some(t) => match validate_token("target_platform", t) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Compare, &e),
        },
        None => None,
    };

    let req = if params.impl_a.is_some() || params.impl_b.is_some() {
        let package_b = match params.package_b.as_deref() {
            Some(pb) => match validate_package_id("package_b", pb) {
                Ok(v) => v,
                Err(e) => return invalid_input_response(loaded, QueryOperation::Compare, &e),
            },
            None => package_id.clone(),
        };
        let impl_a = match params.impl_a.as_deref() {
            Some(i) => match validate_impl_id("impl_a", i) {
                Ok(s) => Some(s),
                Err(e) => return invalid_input_response(loaded, QueryOperation::Compare, &e),
            },
            None => None,
        };
        let impl_b = match params.impl_b.as_deref() {
            Some(i) => match validate_impl_id("impl_b", i) {
                Ok(s) => Some(s),
                Err(e) => return invalid_input_response(loaded, QueryOperation::Compare, &e),
            },
            None => {
                return invalid_input_response(
                    loaded,
                    QueryOperation::Compare,
                    &ValidationError::new(
                        "impl_b",
                        "impl_b is required for cross-implementation compare",
                    ),
                )
            }
        };
        let version = match params
            .version
            .as_deref()
            .or(params.from_version.as_deref())
            .or(params.to_version.as_deref())
        {
            Some(v) => match validate_version("version", v) {
                Ok(s) => Some(s),
                Err(e) => return invalid_input_response(loaded, QueryOperation::Compare, &e),
            },
            None => None,
        };
        CompareQuery::ImplDiff {
            left: CompareEndpoint {
                package_id,
                version: version.clone(),
                impl_id: impl_a,
                target_platform: target_platform.clone(),
            },
            right: CompareEndpoint {
                package_id: package_b,
                version,
                impl_id: impl_b,
                target_platform,
            },
            include_synthetic: params.include_synthetic.unwrap_or(false),
        }
    } else {
        let from_version = match params.from_version.as_deref() {
            Some(v) => match validate_version("from_version", v) {
                Ok(s) => s,
                Err(e) => return invalid_input_response(loaded, QueryOperation::Compare, &e),
            },
            None => {
                return invalid_input_response(
                    loaded,
                    QueryOperation::Compare,
                    &ValidationError::new(
                        "from_version",
                        "from_version is required for upgrade compare",
                    ),
                )
            }
        };
        let to_version = match params.to_version.as_deref() {
            Some(v) => match validate_version("to_version", v) {
                Ok(s) => s,
                Err(e) => return invalid_input_response(loaded, QueryOperation::Compare, &e),
            },
            None => {
                return invalid_input_response(
                    loaded,
                    QueryOperation::Compare,
                    &ValidationError::new(
                        "to_version",
                        "to_version is required for upgrade compare",
                    ),
                )
            }
        };
        CompareQuery::VersionDiff {
            package_id,
            from_version,
            to_version,
            include_synthetic: params.include_synthetic.unwrap_or(false),
        }
    };

    query_compare(&loaded.snapshot, &req)
}

pub fn run_plan(loaded: &LoadedSnapshot, params: PlanParams) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Plan, &e),
    };
    let version = match params.version.as_deref() {
        Some(v) => match validate_version("version", v) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Plan, &e),
        },
        None => None,
    };
    let target_platform = match params.target_platform.as_deref() {
        Some(t) => match validate_token("target_platform", t) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Plan, &e),
        },
        None => None,
    };
    let impl_id = match params.impl_id.as_deref() {
        Some(i) => match validate_impl_id("impl_id", i) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Plan, &e),
        },
        None => None,
    };

    query_plan(
        &loaded.snapshot,
        &PlanQuery {
            package_id,
            version,
            target_platform,
            impl_id,
            include_synthetic: params.include_synthetic.unwrap_or(false),
        },
    )
}

pub fn run_explain(loaded: &LoadedSnapshot, params: ExplainParams) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Explain, &e),
    };
    let version = match params.version.as_deref() {
        Some(v) => match validate_version("version", v) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Explain, &e),
        },
        None => None,
    };
    let target_platform = match params.target_platform.as_deref() {
        Some(t) => match validate_token("target_platform", t) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Explain, &e),
        },
        None => None,
    };
    let impl_id = match params.impl_id.as_deref() {
        Some(i) => match validate_impl_id("impl_id", i) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Explain, &e),
        },
        None => None,
    };

    query_explain(
        &loaded.snapshot,
        &ExplainQuery {
            package_id,
            version,
            target_platform,
            impl_id,
            include_synthetic: params.include_synthetic.unwrap_or(false),
        },
    )
}

pub fn run_contracts(loaded: &LoadedSnapshot, params: ContractsParams) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Contracts, &e),
    };
    let version = match params.version.as_deref() {
        Some(v) => match validate_version("version", v) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Contracts, &e),
        },
        None => None,
    };
    let target_platform = match params.target_platform.as_deref() {
        Some(t) => match validate_token("target_platform", t) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Contracts, &e),
        },
        None => None,
    };
    let impl_id = match params.impl_id.as_deref() {
        Some(i) => match validate_impl_id("impl_id", i) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Contracts, &e),
        },
        None => None,
    };
    let bucket = match params.bucket.as_deref() {
        Some(b) => match validate_token("bucket", b) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Contracts, &e),
        },
        None => None,
    };
    let limit = match params.limit {
        Some(n) => match validate_limit(Some(n)) {
            Ok(v) => Some(v),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Contracts, &e),
        },
        None => None,
    };
    let cursor = match validate_cursor(params.cursor.as_deref()) {
        Ok(c) => c,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Contracts, &e),
    };

    query_contracts_with_snapshot_digest(
        &loaded.snapshot,
        &loaded.sha256,
        &ContractsQuery {
            package_id,
            version,
            impl_id,
            target_platform,
            bucket,
            include_synthetic: params.include_synthetic.unwrap_or(false),
            limit,
            cursor,
        },
    )
}

pub fn run_gaps(loaded: &LoadedSnapshot, params: GapsParams) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Gaps, &e),
    };
    let version = match params.version.as_deref() {
        Some(v) => match validate_version("version", v) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Gaps, &e),
        },
        None => None,
    };
    let target_platform = match params.target_platform.as_deref() {
        Some(t) => match validate_token("target_platform", t) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Gaps, &e),
        },
        None => None,
    };
    let impl_id = match params.impl_id.as_deref() {
        Some(i) => match validate_impl_id("impl_id", i) {
            Ok(s) => Some(s),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Gaps, &e),
        },
        None => None,
    };
    let limit = match params.limit {
        Some(n) => match validate_limit(Some(n)) {
            Ok(v) => Some(v),
            Err(e) => return invalid_input_response(loaded, QueryOperation::Gaps, &e),
        },
        None => None,
    };
    let cursor = match validate_cursor(params.cursor.as_deref()) {
        Ok(c) => c,
        Err(e) => return invalid_input_response(loaded, QueryOperation::Gaps, &e),
    };

    query_gaps_with_snapshot_digest(
        &loaded.snapshot,
        &loaded.sha256,
        &GapsQuery {
            package_id,
            version,
            impl_id,
            target_platform,
            include_synthetic: params.include_synthetic.unwrap_or(false),
            limit,
            cursor,
        },
    )
}

pub fn run_compare_contracts(
    loaded: &LoadedSnapshot,
    params: CompareContractsParams,
) -> QueryResponse {
    let package_id = match validate_package_id("package_id", &params.package_id) {
        Ok(v) => v,
        Err(e) => return invalid_input_response(loaded, QueryOperation::CompareContracts, &e),
    };
    let from_version = match validate_version("from_version", &params.from_version) {
        Ok(s) => s,
        Err(e) => return invalid_input_response(loaded, QueryOperation::CompareContracts, &e),
    };
    let to_version = match validate_version("to_version", &params.to_version) {
        Ok(s) => s,
        Err(e) => return invalid_input_response(loaded, QueryOperation::CompareContracts, &e),
    };
    let limit = match params.limit {
        Some(n) => match validate_limit(Some(n)) {
            Ok(v) => Some(v),
            Err(e) => return invalid_input_response(loaded, QueryOperation::CompareContracts, &e),
        },
        None => None,
    };
    let cursor = match validate_cursor(params.cursor.as_deref()) {
        Ok(c) => c,
        Err(e) => return invalid_input_response(loaded, QueryOperation::CompareContracts, &e),
    };

    query_compare_contracts_with_snapshot_digest(
        &loaded.snapshot,
        &loaded.sha256,
        &CompareContractsQuery {
            package_id,
            from_version,
            to_version,
            include_synthetic: params.include_synthetic.unwrap_or(false),
            limit,
            cursor,
        },
    )
}
