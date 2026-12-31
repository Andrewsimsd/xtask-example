//! Read evidence version 1 without consulting any files beyond the selected JSON.

use super::{
    CHECKS, Finding, Scan, VERSIONS, array, diagnostics, number, revision, text, validate_site,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Decode a saved CI report or a paired comparison artifact.
///
/// # Errors
///
/// Rejects unsupported versions, missing provenance or inconsistent results.
///
/// # See also
///
/// - [`strict`]
/// - [`snapshot`]
/// - [`super::render`]
pub(super) fn decode(report: &Value) -> Result<(Value, Scan, Option<Scan>), String> {
    let tools = &report["tools"];
    if !tools.is_object() {
        return Err("Missing tool versions".into());
    }
    if let Some(version) = report.get("comparison_version") {
        if version != 1 {
            return Err("Unsupported comparison version".into());
        }
        revision(text(report, "source")?)?;
        revision(text(report, "target")?)?;
        revision(text(tools, "database")?)?;
        for key in VERSIONS {
            text(tools, key)?;
        }
        let metadata = json!({"source":report["source"],"target":report["target"],"tools":tools});
        Ok((
            metadata,
            snapshot(&report["candidate"])?,
            Some(snapshot(&report["baseline"])?),
        ))
    } else {
        revision(text(report, "commit")?)?;
        if !report
            .get("dirty")
            .is_some_and(|v| v.is_boolean() || v.is_null())
        {
            return Err("Missing working tree status".into());
        }
        let metadata = json!({"source":report["commit"], "target":null, "tools":tools,
            "dirty":report["dirty"],"run_id":report["nextest"]["run_id"]});
        Ok((metadata, strict(report)?, None))
    }
}

/// Decode one side of a frozen comparison, including checks with no findings.
///
/// # Errors
///
/// Rejects missing checks, invalid locations and contradictory counts.
///
/// # See also
///
/// - [`decode`]
/// - [`super::comparison`]
fn snapshot(data: &Value) -> Result<Scan, String> {
    if data["release_checked"] != true || data["coverage_verified"] != true {
        return Err("Incomplete comparison checks".into());
    }
    let mut findings = Vec::new();
    for check in CHECKS {
        let section = &data["tools"][check];
        let records = array(section, "findings")?;
        if records.len() != number(section, "count")? {
            return Err(format!("Incomplete {check} findings"));
        }
        for record in records {
            let finding: Finding =
                serde_json::from_value(record.clone()).map_err(|e| e.to_string())?;
            if finding.check != check
                || finding.identity.first().is_none_or(|s| s.trim().is_empty())
                || finding.message.trim().is_empty()
                || !matches!(
                    finding.kind.as_str(),
                    "VULNERABILITY" | "CODE_SMELL" | "BUG"
                )
                || (matches!(check, "clippy" | "nextest") && !finding.blocking)
                || finding
                    .link
                    .as_deref()
                    .is_some_and(|s| !s.starts_with("https://") && !s.starts_with("http://"))
            {
                return Err(format!("Invalid {check} finding"));
            }
            validate_site(finding.location.as_ref())?;
            findings.push(finding);
        }
    }
    let total = number(data, "tests")?;
    let passed = number(data, "passed")?;
    if total == 0 || passed.checked_add(number(&data["tools"]["nextest"], "count")?) != Some(total)
    {
        return Err("Inconsistent comparison test counts".into());
    }
    Ok(Scan {
        findings,
        passed,
        total,
    })
}

/// Require complete and consistent primary and coverage outcomes.
///
/// # Errors
///
/// Rejects stale run IDs, malformed failures and unexpected process exits.
///
/// # See also
///
/// - [`strict`]
/// - [`crate::nextest::read`]
pub(super) fn tests(
    primary: &Value,
    coverage: &Value,
    sites: &Value,
    code: usize,
) -> Result<Scan, String> {
    let sites = sites.as_object().ok_or("Invalid panic locations")?;
    let total = number(primary, "total")?;
    let passed = number(primary, "passed")?;
    let failed = number(primary, "failed")?;
    let mut ids = Vec::new();
    for run in [primary, coverage] {
        if number(run, "failed")? != failed
            || number(run, "passed")? != passed
            || number(run, "total")? != total
            || array(run, "tests")?.len() != failed
        {
            return Err("Inconsistent test totals".into());
        }
        let mut names = Vec::new();
        for case in array(run, "tests")? {
            if case["status"] != "FAILED" || number(case, "attempts")? == 0 {
                return Err("Malformed failed test".into());
            }
            names.push(text(case, "id")?);
        }
        names.sort_unstable();
        ids.push(names);
    }
    if total == 0
        || passed.checked_add(failed) != Some(total)
        || ids[0] != ids[1]
        || text(primary, "run_id")? == text(coverage, "run_id")?
        || number(primary, "reported_skipped")? != number(coverage, "reported_skipped")?
        || code != if failed == 0 { 0 } else { 100 }
        || sites
            .keys()
            .any(|name| ids[0].binary_search(&name.as_str()).is_err())
    {
        return Err("Incomplete or inconsistent Nextest results".into());
    }
    let mut findings = Vec::new();
    for &id in &ids[0] {
        let location = sites
            .get(id)
            .map(|s| serde_json::from_value(s.clone()))
            .transpose()
            .map_err(|e| e.to_string())?;
        validate_site(location.as_ref())?;
        findings.push(Finding {
            check: "nextest".into(),
            identity: vec![id.into()],
            message: format!("Failed test: {id}"),
            kind: "BUG".into(),
            blocking: true,
            location,
            link: None,
        });
    }
    Ok(Scan {
        findings,
        passed,
        total,
    })
}

/// Validate command outcomes against machine evidence before producing a verdict.
///
/// # Errors
///
/// Rejects old summaries, failed builds, missing evidence and contradictory status lists.
///
/// # See also
///
/// - [`diagnostics::audit`]
/// - [`diagnostics::deny`]
/// - [`diagnostics::clippy`]
/// - [`tests`]
fn strict(report: &Value) -> Result<Scan, String> {
    let evidence = &report["evidence"];
    if evidence["version"] != 1 {
        return Err("Expected evidence version 1 from cargo xtask ci".into());
    }
    let checks = array(report, "checks")?;
    let names = ["audit", "deny", "check", "clippy", "nextest", "llvm-cov"];
    if !checks
        .iter()
        .map(|c| c["name"].as_str())
        .eq(names.map(Some))
    {
        return Err("Missing, duplicate or unordered CI checks".into());
    }
    let mut codes = BTreeMap::new();
    for check in checks {
        codes.insert(text(check, "name")?, number(check, "exit_code")?);
    }
    if codes["check"] != 0 || codes["llvm-cov"] != 0 || codes["clippy"] != 0 {
        return Err("Release check, Clippy compilation or coverage failed".into());
    }
    let mut scan = tests(
        &report["nextest"],
        &evidence["coverage"],
        &evidence["panic_sites"],
        codes["nextest"],
    )?;
    scan.findings.extend(diagnostics::audit(
        &evidence["audit"],
        codes["audit"],
        None,
    )?);
    scan.findings
        .extend(diagnostics::deny(array(evidence, "deny")?, codes["deny"])?);
    scan.findings
        .extend(diagnostics::clippy(array(evidence, "clippy")?)?);
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    for (check, name) in checks.iter().zip(names) {
        let tool = if name == "llvm-cov" { "nextest" } else { name };
        if scan.findings.iter().any(|f| f.check == tool && f.blocking) {
            if check["status"] != "FAILED" || text(check, "error").is_err() {
                return Err(format!("Expected failed {name} check"));
            }
            failed.push(name);
        } else {
            if check["status"] != "PASSED" || check.get("error") != Some(&Value::Null) {
                return Err(format!("Unexpected {name} failure"));
            }
            passed.push(name);
        }
    }
    if report["passed"] != json!(passed)
        || report["failed"] != json!(failed)
        || report["status"]
            != if failed.is_empty() {
                "PASSED"
            } else {
                "FAILED"
            }
    {
        return Err("CI summary disagrees with saved evidence".into());
    }
    Ok(scan)
}

#[cfg(test)]
mod fixtures {
    use super::*;

    /// Reproduce a legitimate failing test and successful coverage process.
    ///
    /// # See also
    ///
    /// - [`strict`]
    /// - [`tests`]
    fn artifact() -> Value {
        let totals = json!({"total":2,"failed":1,"passed":1,"reported_skipped":0,
            "tests":[{"id":"lib assertion","status":"FAILED","attempts":1}],"run_id":"primary"});
        let clear = json!({"errors":0,"warnings":0});
        let mut report = json!({
            "commit":"a".repeat(40),"tools":{},"dirty":false,
            "status":"FAILED","passed":["audit","deny","check","clippy"],"failed":["nextest","llvm-cov"],
            "checks":[
                {"name":"audit","exit_code":0,"status":"PASSED","error":null},
                {"name":"deny","exit_code":0,"status":"PASSED","error":null},
                {"name":"check","exit_code":0,"status":"PASSED","error":null},
                {"name":"clippy","exit_code":0,"status":"PASSED","error":null},
                {"name":"nextest","exit_code":100,"status":"FAILED","error":"test failed"},
                {"name":"llvm-cov","exit_code":0,"status":"FAILED","error":"test failed"}
            ],
            "nextest":totals,
            "evidence":{"version":1,"coverage":totals,"panic_sites":{"lib assertion":["src/main.rs",15]},
                "audit":{"database":{"advisory-count":1,"last-commit":null},"lockfile":{"dependency-count":1},
                    "warnings":{},"vulnerabilities":{"count":0,"list":[],"found":false}},
                "deny":[{"type":"summary","fields":{"advisories":clear,"bans":clear,"licenses":clear,"sources":clear}}],
                "clippy":[{"reason":"build-finished","success":true}]}
        });
        report["evidence"]["coverage"]["run_id"] = json!("coverage");
        report
    }

    /// Read the archived panic location without requiring the referenced source.
    ///
    /// # See also
    ///
    /// - [`decode`]
    /// - [`artifact`]
    #[test]
    fn complete_failures_keep_the_saved_location_and_run_id() {
        let (metadata, scan, target) = decode(&artifact()).unwrap();
        assert_eq!(metadata["run_id"], "primary");
        assert_eq!(metadata["dirty"], false);
        assert!(target.is_none());
        assert_eq!(
            scan.findings[0].location,
            Some(("src/main.rs".to_owned(), 15))
        );
    }

    /// Reject incomplete, stale, older and internally inconsistent CI artifacts.
    ///
    /// # See also
    ///
    /// - [`artifact`]
    /// - [`decode`]
    #[test]
    fn no_report_can_pass_without_all_checks_and_matching_test_evidence() {
        for (key, value) in [
            ("/evidence", Value::Null),
            ("/evidence/version", json!(2)),
            ("/evidence/coverage/run_id", json!("primary")),
            ("/evidence/coverage/tests/0/id", json!("different")),
            ("/checks/2/exit_code", json!(101)),
            ("/checks/3/exit_code", json!(101)),
            ("/checks/4/exit_code", json!(0)),
            ("/checks/5/exit_code", json!(1)),
            ("/checks/1/name", json!("audit")),
            ("/status", json!("PASSED")),
            ("/nextest/tests/0/status", json!("PASSED")),
            ("/evidence/panic_sites/lib assertion/0", json!("../lib.rs")),
        ] {
            let mut report = artifact();
            *report.pointer_mut(key).unwrap() = value;
            assert!(decode(&report).is_err(), "{key}");
        }
    }

    /// A missing or incomplete baseline cannot fall back to a strict build verdict.
    ///
    /// # See also
    ///
    /// - [`snapshot`]
    /// - [`decode`]
    #[test]
    fn paired_artifact_needs_both_complete_snapshots() {
        let mut tools = json!({"database":"d".repeat(40)});
        for tool in VERSIONS {
            tools[tool] = json!("test version");
        }
        let empty = json!({"count":0,"findings":[]});
        let scan = json!({"release_checked":true,"coverage_verified":true,"passed":1,"tests":1,
                "tools":{"nextest":empty,"audit":empty,"deny":empty,"clippy":empty}});
        let mut report = json!({"comparison_version":1,"source":"a".repeat(64),
            "target":"b".repeat(64),"tools":tools,"candidate":scan});
        assert!(decode(&report).is_err());
        report["baseline"] = scan;
        assert!(decode(&report).unwrap().2.is_some());
        report["baseline"]["coverage_verified"] = json!(false);
        assert!(decode(&report).is_err());
    }
}
