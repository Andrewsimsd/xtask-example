//! Convert individual tool records into line-independent [`Finding`] values.

use super::{Finding, array, number, revision, text, validate_site};
use serde_json::Value;
use std::collections::BTreeSet;

/// Recognize `RustSec` identifiers before using them in links.
///
/// # See also
///
/// - [`link`]
/// - [`policy_finding`]
fn advisory(id: &str) -> bool {
    id.strip_prefix("RUSTSEC-")
        .and_then(|id| id.split_once('-'))
        .is_some_and(|(year, index)| {
            year.len() == 4
                && !index.is_empty()
                && year
                    .bytes()
                    .chain(index.bytes())
                    .all(|c| c.is_ascii_digit())
        })
}

/// Link advisories to `RustSec` without copying arbitrary URLs from diagnostics.
///
/// # See also
///
/// - [`advisory`]
/// - [`audit`]
fn link(id: &str) -> Option<String> {
    advisory(id).then(|| format!("https://rustsec.org/advisories/{id}.html"))
}

/// Validate the advisory database, package count and vulnerability verdict.
///
/// # Errors
///
/// Rejects incomplete scans and mismatches with the pinned database or exit code.
///
/// # See also
///
/// - [`policy_finding`]
/// - [`super::input::decode`]
pub(super) fn audit(
    data: &Value,
    status: usize,
    database: Option<&str>,
) -> Result<Vec<Finding>, String> {
    let db = &data["database"];
    let vulnerabilities = &data["vulnerabilities"];
    let list = array(vulnerabilities, "list")?;
    if number(db, "advisory-count")? == 0
        || number(&data["lockfile"], "dependency-count")? == 0
        || number(vulnerabilities, "count")? != list.len()
        || vulnerabilities["found"] != !list.is_empty()
        || status != usize::from(!list.is_empty())
    {
        return Err("Incomplete or inconsistent cargo audit report".into());
    }
    if db.get("last-commit") != Some(&Value::Null) {
        let commit = text(db, "last-commit")?;
        revision(commit)?;
        if database.is_some_and(|expected| expected != commit) {
            return Err("Advisory revision changed".into());
        }
    }
    let warnings = data["warnings"]
        .as_object()
        .ok_or("Missing audit warnings")?;
    let mut findings = Vec::new();
    for (category, records) in std::iter::once(("vulnerability", &vulnerabilities["list"]))
        .chain(warnings.iter().map(|(k, v)| (k.as_str(), v)))
    {
        for record in records.as_array().ok_or("Invalid audit records")? {
            let package = &record["package"];
            let (name, version) = (text(package, "name")?, text(package, "version")?);
            let info = &record["advisory"];
            let blocking = category == "vulnerability";
            let (id, title) = if info.is_null() && !blocking {
                (category, category)
            } else {
                (text(info, "id")?, text(info, "title")?)
            };
            findings.push(Finding {
                check: "audit".into(),
                kind: if blocking {
                    "VULNERABILITY"
                } else {
                    "CODE_SMELL"
                }
                .into(),
                blocking,
                identity: vec![
                    id.into(),
                    name.into(),
                    version.into(),
                    package["source"].as_str().unwrap_or_default().into(),
                ],
                message: format!("{id} — {name} {version}: {title}"),
                link: link(id),
                location: None,
            });
        }
    }
    Ok(findings)
}

/// Distinguish rejected licenses of one crate using SPDX spans or license notes.
///
/// # Errors
///
/// Rejects missing or malformed license evidence.
///
/// # See also
///
/// - [`policy_finding`]
/// - [`deny`]
fn rejected(fields: &Value) -> Result<String, String> {
    let mut ids = BTreeSet::new();
    if fields.get("labels").is_some() {
        for label in array(fields, "labels")? {
            if !label.is_object() {
                return Err("Invalid license label".into());
            }
            if label["message"]
                .as_str()
                .is_some_and(|s| s.starts_with("rejected:"))
            {
                ids.insert(text(label, "span")?.trim());
            }
        }
    }
    if ids.is_empty() && fields.get("notes").is_some() {
        for note in array(fields, "notes")? {
            if let Some((id, _)) = note
                .as_str()
                .and_then(|n| n.strip_suffix(':'))
                .and_then(|n| n.split_once(" - "))
                && !id.is_empty()
                && !id.contains(char::is_whitespace)
            {
                ids.insert(id);
            }
        }
    }
    if ids.is_empty() {
        return Err("Missing rejected SPDX identifiers".into());
    }
    Ok(ids.into_iter().collect::<Vec<_>>().join(", "))
}

/// Match policy diagnostics by code, advisory or license details and affected crates.
///
/// # Errors
///
/// Rejects missing diagnostics, malformed crate records or ambiguous licenses.
///
/// # See also
///
/// - [`deny`]
/// - [`rejected`]
fn policy_finding(fields: &Value) -> Result<Finding, String> {
    let code = text(fields, "code")?;
    let raw = text(fields, "message")?;
    let mut id = raw
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .find(|s| advisory(s));
    if fields.get("notes").is_some() {
        for note in array(fields, "notes")? {
            if let Some(value) = note
                .as_str()
                .and_then(|n| n.strip_prefix("ID:"))
                .map(str::trim)
                .filter(|s| advisory(s))
            {
                id = Some(value);
                break;
            }
        }
    }
    let mut message = raw.to_owned();
    if let Some(id) = id
        && !raw.contains(id)
    {
        message = format!("{id} — {raw}");
    }
    if code == "rejected" {
        message.push_str(" — ");
        message.push_str(&rejected(fields)?);
    }
    let mut crates = Vec::new();
    if fields.get("graphs").is_some() {
        for node in array(fields, "graphs")? {
            if let Some(krate) = node.get("Krate") {
                crates.push((text(krate, "name")?, text(krate, "version")?));
            }
        }
    }
    crates.sort_unstable();
    let mut identity = vec![code.into(), id.unwrap_or(&message).to_owned()];
    identity.extend(
        crates
            .iter()
            .map(|(name, version)| format!("{name}@{version}")),
    );
    if !crates.is_empty() && (code == "rejected" || id.is_some()) {
        let affected = crates
            .iter()
            .map(|(name, version)| format!("{name} {version}"))
            .collect::<Vec<_>>()
            .join(", ");
        message = format!("{affected}: {message}");
    }
    Ok(Finding {
        check: "deny".into(),
        identity,
        message: format!("{code}: {message}"),
        kind: if id.is_some() && fields["severity"] == "error" {
            "VULNERABILITY"
        } else {
            "CODE_SMELL"
        }
        .into(),
        blocking: fields["severity"] == "error",
        link: id.and_then(link),
        location: None,
    })
}

/// Account for every cargo-deny warning and error in all four summary categories.
///
/// # Errors
///
/// Rejects incomplete index checks, invalid records and inconsistent status bits.
///
/// # See also
///
/// - [`policy_finding`]
/// - [`crate::evidence::Evidence`]
pub(super) fn deny(records: &[Value], status: usize) -> Result<Vec<Finding>, String> {
    let (last, diagnostics) = records.split_last().ok_or("Missing cargo deny results")?;
    if last["type"] != "summary" {
        return Err("Missing cargo deny summary".into());
    }
    let mut findings = Vec::new();
    for record in diagnostics {
        let fields = &record["fields"];
        match text(record, "type")? {
            "log" if text(fields, "level")? != "ERROR" => continue,
            "diagnostic" => {}
            _ => return Err("Invalid cargo deny stream".into()),
        }
        if matches!(
            fields["code"].as_str(),
            Some("index-failure" | "index-cache-load-failure")
        ) {
            return Err("Incomplete registry index analysis".into());
        }
        match text(fields, "severity")? {
            "help" | "note" => {}
            "warning" | "error" => findings.push(policy_finding(fields)?),
            _ => return Err("Invalid policy severity".into()),
        }
    }
    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut mask = 0;
    for (bit, name) in ["advisories", "bans", "licenses", "sources"]
        .into_iter()
        .enumerate()
    {
        let counts = &last["fields"][name];
        let n = number(counts, "errors")?;
        if n != 0 {
            mask |= 1 << bit;
        }
        errors = errors
            .checked_add(n)
            .ok_or("Invalid cargo deny error count")?;
        warnings = warnings
            .checked_add(number(counts, "warnings")?)
            .ok_or("Invalid cargo deny warning count")?;
    }
    if mask != status
        || errors != findings.iter().filter(|f| f.blocking).count()
        || warnings != findings.len() - errors
    {
        return Err("Inconsistent cargo deny summary".into());
    }
    Ok(findings)
}

/// Preserve the lint rule and source context independently of display locations.
///
/// # Errors
///
/// Rejects compiler errors and incomplete or duplicate build completion messages.
///
/// # See also
///
/// - [`super::input::decode`]
/// - [`validate_site`]
pub(super) fn clippy(records: &[Value]) -> Result<Vec<Finding>, String> {
    let (last, diagnostics) = records.split_last().ok_or("Missing Clippy results")?;
    if last["reason"] != "build-finished" || last["success"] != true {
        return Err("Clippy compilation did not finish successfully".into());
    }
    let mut findings = Vec::new();
    for record in diagnostics {
        if record["reason"] != "compiler-message" {
            return Err("Invalid Clippy record".into());
        }
        let message = &record["message"];
        match text(message, "level")? {
            "warning" => {}
            "note" | "help" | "failure-note" => continue,
            _ => return Err("Clippy reported a compiler error".into()),
        }
        let rule = if message["code"].is_null() {
            "rustc"
        } else {
            text(&message["code"], "code")?
        };
        let description = text(message, "message")?;
        let location: Option<(String, usize)> =
            serde_json::from_value(message["location"].clone()).map_err(|e| e.to_string())?;
        validate_site(location.as_ref())?;
        let mut identity = vec![rule.into(), description.into()];
        if let Some(context) = message["context"].as_str() {
            identity.push(location.as_ref().map_or_else(String::new, |l| l.0.clone()));
            identity.push(context.into());
        } else {
            identity.extend(
                serde_json::from_value::<Vec<String>>(message["context"].clone())
                    .map_err(|e| e.to_string())?,
            );
        }
        let link = rule
            .strip_prefix("clippy::")
            .filter(|r| r.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .map(|r| format!("https://rust-lang.github.io/rust-clippy/master/index.html#{r}"));
        findings.push(Finding {
            check: "clippy".into(),
            identity,
            message: format!("{rule}: {description}"),
            kind: "CODE_SMELL".into(),
            blocking: true,
            link,
            location,
        });
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Recognize a shared advisory and reject inconsistent database or process status.
    ///
    /// # See also
    ///
    /// - [`audit`]
    /// - [`link`]
    #[test]
    fn audit_matches_advisories_by_package_and_version() {
        let db = "1".repeat(40);
        let raw = json!({
            "database":{"advisory-count":1,"last-commit":db},
            "lockfile":{"dependency-count":1},
            "warnings":{"yanked":[{"package":{"name":"other","version":"2"}}]},
            "vulnerabilities":{"found":true,"count":1,"list":[{
                "advisory":{"id":"RUSTSEC-2024-1234","title":"Unsafe dependency"},
                "package":{"name":"example","version":"1.0"}
            }]}
        });
        let findings = audit(&raw, 1, Some(&db)).unwrap();
        assert_eq!(
            findings[0].identity,
            ["RUSTSEC-2024-1234", "example", "1.0", ""]
        );
        assert!(findings[0].blocking);
        assert!(!findings[1].blocking);
        assert!(audit(&raw, 0, Some(&db)).is_err());
        assert!(audit(&raw, 1, Some("other")).is_err());
    }

    /// Preserve the affected crate and distinguish changed SPDX requirements.
    ///
    /// # See also
    ///
    /// - [`rejected`]
    /// - [`policy_finding`]
    #[test]
    fn rejected_licenses_use_only_rejected_spans_or_notes() {
        let mut item = json!({"code":"rejected","severity":"error","message":"failed to satisfy license requirements",
            "graphs":[{"Krate":{"name":"example","version":"1.0"}}],
            "labels":[{"message":"","span":"MIT OR Apache-2.0"},
                {"message":"rejected: license is not explicitly allowed","span":"MIT"}]});
        let first = policy_finding(&item).unwrap();
        assert!(first.message.contains("example 1.0"));
        assert!(!first.message.contains("Apache"));
        item["labels"] = json!([]);
        item["notes"] = json!(["MIT - MIT License:"]);
        assert_eq!(policy_finding(&item).unwrap().identity, first.identity);
        item["notes"] = json!(["Apache-2.0 - Apache License:"]);
        assert_ne!(policy_finding(&item).unwrap().identity, first.identity);
        item["labels"] = json!([null]);
        assert!(policy_finding(&item).is_err());
    }

    /// Require note-provided advisory IDs and reject incomplete index checks.
    ///
    /// # See also
    ///
    /// - [`deny`]
    /// - [`policy_finding`]
    #[test]
    fn deny_requires_a_complete_summary_and_distinct_advisories() {
        let mut item = json!({"type":"diagnostic","fields":{"code":"vulnerability","severity":"error",
            "message":"same title","notes":["ID: RUSTSEC-2024-1234"],
            "graphs":[{"Krate":{"name":"sample","version":"2.0"}}]}});
        let clear = json!({"errors":0,"warnings":0});
        let summary = json!({"type":"summary","fields":{"advisories":{"errors":1,"warnings":0},
                        "bans":clear,"licenses":clear,"sources":clear}});
        let input = [item.clone(), summary.clone()];
        let findings = deny(&input, 1).unwrap();
        assert!(findings[0].message.contains("sample 2.0"));
        assert_eq!(findings[0].kind, "VULNERABILITY");
        assert_eq!(
            findings[0].link.as_deref(),
            Some("https://rustsec.org/advisories/RUSTSEC-2024-1234.html")
        );
        item["fields"]["notes"] = json!(["ID: RUSTSEC-2024-4321"]);
        assert_ne!(
            policy_finding(&item["fields"]).unwrap().identity,
            findings[0].identity
        );
        assert!(deny(&input, 0).is_err());
        assert!(deny(&input[..1], 1).is_err());
        assert!(deny(&input[1..], 1).is_err());
        for code in ["index-failure", "index-cache-load-failure"] {
            item["fields"]["code"] = json!(code);
            assert!(deny(&[item.clone(), summary.clone()], 1).is_err());
        }
    }

    /// Reject compiler errors and incomplete analysis, even with a successful exit.
    ///
    /// # See also
    ///
    /// - [`clippy`]
    /// - [`validate_site`]
    #[test]
    fn clippy_rejects_incomplete_and_untrusted_locations() {
        let mut item = json!({"reason":"compiler-message","message":{"level":"warning",
            "code":{"code":"clippy::clone_on_copy"},"message":"redundant clone",
            "location":["lib.rs",2],"context":"value.clone()"}});
        let done = json!({"reason":"build-finished","success":true});
        let findings = clippy(&[item.clone(), done.clone()]).unwrap();
        item["message"]["location"] = json!(["lib.rs", 20]);
        let moved = clippy(&[item.clone(), done.clone()]).unwrap();
        assert_eq!(findings[0].identity, moved[0].identity);
        for path in ["../lib.rs", "/lib.rs", "C:/lib.rs"] {
            item["message"]["location"] = json!([path, 2]);
            assert!(clippy(&[item.clone(), done.clone()]).is_err());
        }
        item["message"]["location"] = Value::Null;
        item["message"]["level"] = json!("error");
        assert!(clippy(&[item, done.clone()]).is_err());
        assert!(clippy(&[done.clone(), done]).is_err());
        assert!(clippy(&[]).is_err());
    }
}
