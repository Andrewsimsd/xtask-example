//! Validate strict and paired evidence without consulting the checkout.

use super::{
    CHECKS, Finding, Scan, VERSIONS, array, diagnostics, number, revision, text, validate_site,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Bind the PR gate to both externally supplied revisions before generating files.
///
/// # Errors
///
/// Rejects abbreviated IDs, strict reports, legacy comparisons and stale commit pairs.
///
/// # See also
///
/// - [`decode`]
/// - [`revision`]
pub(super) fn verify_pr(report: &Value, source: &str, target: &str) -> Result<(), String> {
    revision(source)?;
    revision(target)?;
    if report["comparison_version"] != 2 {
        return Err("PR mode requires a fresh paired artifact from collect.sh".into());
    }
    if report["source"] != source || report["target"] != target || source.len() != target.len() {
        return Err("Comparison does not match the expected source and target commits".into());
    }
    Ok(())
}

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
        if version != 1 && version != 2 {
            return Err("Unsupported comparison version".into());
        }
        revision(text(report, "source")?)?;
        revision(text(report, "target")?)?;
        revision(text(tools, "database")?)?;
        for key in VERSIONS {
            text(tools, key)?;
        }
        let metadata = json!({"source":report["source"],"target":report["target"],"tools":tools});
        let mut runs = BTreeSet::new();
        let current = snapshot(&report["candidate"], version == 2, &mut runs)?;
        let baseline = snapshot(&report["baseline"], version == 2, &mut runs)?;
        Ok((metadata, current, Some(baseline)))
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
        let mut scan = strict(report)?;
        if report["dirty"] != false {
            for finding in &mut scan.findings {
                finding.location = None;
            }
        }
        Ok((metadata, scan, None))
    }
}

/// Validate the policy properties assigned by each collector.
///
/// # See also
///
/// - [`snapshot`]
/// - [`diagnostics::audit`]
/// - [`diagnostics::deny`]
fn valid_finding(finding: &Finding, check: &str, current: bool) -> bool {
    let key = &finding.identity;
    if finding.check != check
        || finding.message.trim().is_empty()
        || key.first().is_none_or(|s| s.trim().is_empty())
    {
        return false;
    }
    if let Some(url) = &finding.link {
        let Some(rest) = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
        else {
            return false;
        };
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if host.split('.').any(|part| {
            part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        }) || url.len() > 2000
            || url
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        {
            return false;
        }
    }
    let kind = finding.kind.as_str();
    let blocking = finding.blocking;
    if current && kind == "VULNERABILITY" && !blocking {
        return false;
    }
    match check {
        "audit" => {
            key.len() == 4
                && !key[1].trim().is_empty()
                && !key[2].trim().is_empty()
                && finding.location.is_none()
                && (kind == "VULNERABILITY" || (!blocking && kind == "CODE_SMELL"))
        }
        "deny" => {
            key.len() >= 2
                && !key[1].trim().is_empty()
                && finding.location.is_none()
                && !matches!(
                    key[0].as_str(),
                    "index-failure" | "index-cache-load-failure"
                )
                && matches!(kind, "CODE_SMELL" | "VULNERABILITY")
                && (key[0] != "vulnerability" || (kind == "VULNERABILITY" && blocking))
        }
        "clippy" => blocking && kind == "CODE_SMELL" && key.len() >= 2 && !key[1].trim().is_empty(),
        "nextest" => blocking && kind == "BUG" && key.len() == 1,
        _ => false,
    }
}

/// Match saved process exits to actual findings and require four independent test runs.
///
/// # Errors
///
/// Rejects incomplete tools, missing HTML and reused primary or coverage evidence.
///
/// # See also
///
/// - [`snapshot`]
/// - [`super::comparison`]
fn completed(
    data: &Value,
    findings: &[Finding],
    runs: &mut BTreeSet<String>,
) -> Result<(), String> {
    let blocking = |name: &str| findings.iter().any(|f| f.check == name && f.blocking);
    let deny = number(data, "deny")?;
    if number(data, "release")? != 0
        || number(data, "clippy")? != 0
        || number(data, "coverage")? != 0
        || number(data, "html_bytes")? == 0
        || number(data, "audit")? != usize::from(blocking("audit"))
        || deny > 15
        || (deny != 0) != blocking("deny")
        || number(data, "nextest")? != if blocking("nextest") { 100 } else { 0 }
    {
        return Err("Incomplete comparison or conflicting check statuses".into());
    }
    for key in ["primary_id", "coverage_id"] {
        if !runs.insert(text(data, key)?.to_owned()) {
            return Err("Comparison reused Nextest evidence".into());
        }
    }
    Ok(())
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
fn snapshot(data: &Value, current: bool, runs: &mut BTreeSet<String>) -> Result<Scan, String> {
    if !current && (data["release_checked"] != true || data["coverage_verified"] != true) {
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
            if !valid_finding(&finding, check, current) {
                return Err(format!("Invalid {check} finding"));
            }
            validate_site(finding.location.as_ref())?;
            findings.push(finding);
        }
    }
    if current {
        completed(&data["completion"], &findings, runs)?;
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

    /// Suppress even a saved location when the working tree was modified or unknown.
    ///
    /// # See also
    ///
    /// - [`decode`]
    /// - [`artifact`]
    #[test]
    fn unverifiable_source_has_no_inline_location() {
        for dirty in [json!(true), Value::Null] {
            let mut report = artifact();
            report["dirty"] = dirty;
            let (_, scan, _) = decode(&report).unwrap();
            assert!(scan.findings[0].location.is_none());
        }
    }

    /// Model a successful comparison with independent runs on each revision.
    ///
    /// # See also
    ///
    /// - [`verify_pr`]
    /// - [`completed`]
    fn pair() -> Value {
        let mut tools = json!({"database":"d".repeat(40)});
        for tool in VERSIONS {
            tools[tool] = json!("test version");
        }
        let none = json!({"count":0,"findings":[]});
        let scan = json!({"passed":1,"tests":1,
            "completion":{"release":0,"coverage":0,"clippy":0,"audit":0,"deny":0,"nextest":0,
                "html_bytes":1,"primary_id":"a","coverage_id":"b"},
            "tools":{"audit":none,"deny":none,"clippy":none,"nextest":none}});
        let mut report = json!({"comparison_version":2,"source":"a".repeat(40),
            "target":"b".repeat(40),"tools":tools,"baseline":scan,"candidate":scan});
        report["candidate"]["completion"]["primary_id"] = json!("c");
        report["candidate"]["completion"]["coverage_id"] = json!("d");
        report
    }

    /// A passing gate must belong to the expected pair and contain independent results.
    ///
    /// # See also
    ///
    /// - [`verify_pr`]
    /// - [`pair`]
    #[test]
    fn pr_gate_requires_current_commits_and_complete_statuses() {
        let source = "a".repeat(40);
        let target = "b".repeat(40);
        let report = pair();
        verify_pr(&report, &source, &target).unwrap();
        assert!(decode(&report).is_ok());
        assert!(verify_pr(&artifact(), &source, &target).is_err());
        assert!(verify_pr(&report, &target, &source).is_err());
        assert!(verify_pr(&report, &source, "deadbeef").is_err());
        let mut old = report.clone();
        old["comparison_version"] = json!(1);
        assert!(verify_pr(&old, &source, &target).is_err());
        for (key, value) in [
            ("html_bytes", json!(0)),
            ("release", json!(1)),
            ("coverage", json!(101)),
            ("clippy", Value::Null),
            ("audit", json!(1)),
            ("deny", json!(4)),
            ("nextest", json!(100)),
            ("primary_id", json!("b")),
            ("coverage_id", json!("c")),
        ] {
            let mut incomplete = report.clone();
            incomplete["candidate"]["completion"][key] = value;
            assert!(decode(&incomplete).is_err(), "{key}");
        }
    }

    /// Policy downgrades and unsafe links or coordinates must not yield a passing report.
    ///
    /// # See also
    ///
    /// - [`valid_finding`]
    /// - [`validate_site`]
    #[test]
    fn paired_findings_require_valid_kinds_identities_and_locations() {
        let mut report = pair();
        report["candidate"]["tools"]["clippy"] = json!({"count":1,"findings":[{
            "check":"clippy","kind":"CODE_SMELL","identity":["dead_code","unused"],
            "message":"unused","blocking":true,"location":["src/main.rs",10]
        }]});
        assert!(decode(&report).is_ok());
        for (key, value) in [
            ("identity", json!(["dead_code"])),
            ("kind", json!("BUG")),
            ("blocking", json!(false)),
            ("location", json!(["src/main.rs", 2_147_483_648_u64])),
            ("link", json!("https://")),
            ("link", json!("https://example.org/path with spaces")),
            ("link", json!("file:///tmp/data")),
        ] {
            let mut invalid = report.clone();
            invalid["candidate"]["tools"]["clippy"]["findings"][0][key] = value;
            assert!(decode(&invalid).is_err(), "{key}");
        }
        report["candidate"]["tools"]["audit"] = json!({"count":1,"findings":[{
            "check":"audit","kind":"VULNERABILITY","identity":["RUSTSEC-2024-1234","foo","1",""],
            "message":"vulnerable dependency","blocking":false
        }]});
        assert!(decode(&report).is_err());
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
