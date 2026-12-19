//! Offline catalog triage only. This is intentionally a subset of SPDX.
use crate::format::json_quote;
use crate::lockfile::SourceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Review {
    Standard,
    Additional,
    Manual,
    Deferred,
    Rejected,
}
use Review::*;

impl Review {
    fn label(self) -> &'static str {
        match self {
            Standard => "standard",
            Additional => "additional",
            Manual => "manual",
            Deferred => "deferred",
            Rejected => "rejected",
        }
    }
}

fn classify(expression: &str) -> Review {
    // Only flat, homogeneous operators. Mixed alternatives require a human
    // to record the actual license choice before proceeding.
    let mut words = expression.split_ascii_whitespace();
    let mut result: Option<Review> = None;
    let mut operator = None;
    loop {
        let Some(word) = words.next() else {
            return if result.is_none() { Rejected } else { Manual };
        };
        let next = match word {
            "MIT" | "Apache-2.0" | "BSD-2-Clause" | "BSD-3-Clause" | "ISC" | "Zlib" => Standard,
            "MPL-2.0" => Additional,
            "NONE" | "NOASSERTION" | "UNLICENSED" => return Rejected,
            s if ["GPL-", "LGPL-", "AGPL-"].iter().any(|p| s.starts_with(p)) => Deferred,
            _ => Manual,
        };
        result = Some(match result {
            None => next,
            Some(prev) if operator == Some("OR") && prev != next => Manual,
            Some(prev) => prev.max(next),
        });
        match words.next() {
            None => return result.unwrap(),
            Some(op @ ("AND" | "OR")) if operator.is_none() || operator == Some(op) => {
                operator = Some(op)
            }
            _ => return Manual,
        }
    }
}

/// Report every package in the exact dry-run closure, including transitive dependencies.
pub fn report(lock: &SourceLock, json: bool) -> (String, bool) {
    let mut overall = Standard;
    let mut rows = Vec::new();
    for pkg in &lock.packages {
        let review = classify(&pkg.license);
        overall = overall.max(review);
        rows.push(if json {
            format!(
                r#"{{"id":{},"version":{},"license":{},"review":"{}"}}"#,
                json_quote(&pkg.id),
                json_quote(&pkg.version.to_string()),
                json_quote(&pkg.license),
                review.label()
            )
        } else {
            format!(
                "{} {} {} {}",
                pkg.id,
                pkg.version,
                review.label(),
                json_quote(&pkg.license)
            )
        });
    }
    if rows.is_empty() {
        overall = Rejected;
    }
    let output = if json {
        format!(
            "{{\"review\":\"{}\",\"authorizes_publish\":false,\"packages\":[{}]}}\n",
            overall.label(),
            rows.join(",")
        )
    } else {
        format!(
            "{}\nlicense review: {} (authorizes_publish=false)\n",
            rows.join("\n"),
            overall.label()
        )
    };
    (output, overall == Standard)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rollout() {
        for (expression, expected) in [
            ("MIT OR Apache-2.0", Standard),
            ("BSD-2-Clause AND BSD-3-Clause AND ISC AND Zlib", Standard),
            ("MPL-2.0 AND MIT", Additional),
            ("GPL-3.0-only", Deferred),
            ("LGPL-2.1-or-later", Deferred),
            ("MIT AND AGPL-3.0-only", Deferred),
            ("MIT OR GPL-3.0-only", Manual),
            ("MIT OR LicenseRef-Custom", Manual),
            ("MIT WITH exception", Manual),
            ("MIT OR Apache-2.0 AND ISC", Manual),
            ("MIT OR", Manual),
            ("mit", Manual),
            ("", Rejected),
            ("NONE", Rejected),
            ("NOASSERTION", Rejected),
            ("UNLICENSED", Rejected),
        ] {
            assert_eq!(classify(expression), expected, "{expression}");
        }
    }
}
