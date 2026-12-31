//! Convert saved Nextest or CI results to a Bitbucket Data Center Code Insights report.
//!
//! [`write()`] reads an existing file without running tests. The caller owns
//! file replacement and publication. The [report API] allows six data
//! fields and up to 2,000 characters in the details.
//!
//! [report API]: https://developer.atlassian.com/server/bitbucket/rest/v1002/api-group-builds-and-deployments/

mod ci;

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::TaskResult;
use crate::cli::InsightKind;
use crate::nextest::{self, NextestRun, TestOutcome};

/// Bound UTF-8 bytes conservatively so the text also fits the character limit.
const DETAILS_LIMIT: usize = 2_000;

/// Summarize final outcomes without including captured test output.
/// Keep failure identifiers intact when possible and label a shortened list.
///
/// # See also
///
/// - [`NextestRun::summary`]
/// - [`NextestRun::tests`]
/// - [`DETAILS_LIMIT`]
fn details(run: &NextestRun) -> String {
    const TRUNCATED: &str = "\n... failure list truncated";
    if run.total == 0 {
        return "No tests ran.".into();
    }
    let mut text = run.summary();
    if !run.tests.is_empty() {
        text.push_str("\nFailed tests");
    }
    for test in &run.tests {
        let remaining = DETAILS_LIMIT - TRUNCATED.len() - text.len();
        if test.id.len() + 3 > remaining {
            if remaining > 3 {
                text.push_str("\n- ");
                text.push_str(&test.id[..test.id.floor_char_boundary(remaining - 3)]);
            }
            text.push_str(TRUNCATED);
            break;
        }
        text.push_str("\n- ");
        text.push_str(&test.id);
    }
    text
}

/// Build a commit report for the test run alone. An empty run omits the
/// optional verdict because it provides no evidence of a pass or failure.
///
/// # Errors
///
/// Rejects a duration that cannot be expressed in integer milliseconds.
///
/// # See also
///
/// - [`details`]
/// - [`NextestRun`]
/// - [`write()`]
fn payload(run: &NextestRun) -> Result<Value, String> {
    let duration = Duration::try_from_secs_f64(run.duration_seconds)
        .map_err(|e| format!("Invalid Nextest duration: {e}"))?;
    let millis = i64::try_from(duration.as_millis())
        .map_err(|_| "Nextest duration exceeds the Code Insights range")?;
    let mut report = json!({
        "title": "Nextest results",
        "reporter": "cargo-nextest",
        "details": details(run),
        "data": [
            {"title": "Total", "type": "NUMBER", "value": run.total},
            {"title": "Passed", "type": "NUMBER", "value": run.passed},
            {"title": "Failed", "type": "NUMBER", "value": run.failed},
            {"title": "Reported skips", "type": "NUMBER", "value": run.reported_skipped},
            {"title": "Duration", "type": "DURATION", "value": millis},
            {"title": "Run ID", "type": "TEXT", "value": run.run_id}
        ]
    });
    if run.total > 0 {
        report["result"] = if run.failed > 0 { "FAIL" } else { "PASS" }.into();
    }
    Ok(report)
}

/// Validate Nextest `JUnit` XML or a saved CI report and write the JSON request body.
/// A valid run with failed checks is a successful conversion.
///
/// # Errors
///
/// Returns an error for missing or invalid results, unrepresentable
/// durations, or failures writing the destination.
///
/// # See also
///
/// - [`crate::cli::Task::Insight`]
/// - [`nextest::read`]
/// - [`ci::SavedReport::read`]
/// - [`payload`]
pub fn write(kind: InsightKind, input: &Path, output: impl Write) -> TaskResult {
    let report = match kind {
        InsightKind::Nextest => payload(&nextest::read(input)?)?,
        InsightKind::Audit => ci::SavedReport::read(input)?.check("audit", "cargo-audit")?,
        InsightKind::Deny => ci::SavedReport::read(input)?.check("deny", "cargo-deny")?,
        InsightKind::Clippy => ci::SavedReport::read(input)?.check("clippy", "clippy")?,
        InsightKind::Build => ci::SavedReport::read(input)?.build(),
    };
    write_json(&report, output)
}

/// Export all final test failures for comparison, before shortening report details.
///
/// # Errors
///
/// Rejects invalid reports, test execution errors and output failures.
///
/// # See also
///
/// - [`nextest::read`]
/// - [`NextestRun::tests`]
/// - [`TestOutcome::Error`]
pub fn test_results(input: &Path, output: impl Write) -> TaskResult {
    let run = nextest::read(input)?;
    if run
        .tests
        .iter()
        .any(|case| case.status == TestOutcome::Error)
    {
        return Err("Nextest reported a test execution error".into());
    }
    let mut evidence = json!(run);
    for (index, test) in run.tests.iter().enumerate() {
        if let Some(site) = &test.panic_site {
            evidence["tests"][index]["panic_site"] = json!(site);
        }
    }
    write_json(&evidence, output)
}

/// Write one complete JSON document and flush it for downstream consumers.
///
/// # Errors
///
/// Returns serialization and output errors.
///
/// # See also
///
/// - [`write()`]
/// - [`test_results`]
fn write_json(report: &impl serde::Serialize, mut output: impl Write) -> TaskResult {
    serde_json::to_writer_pretty(&mut output, report)
        .map_err(|e| format!("Cannot serialize results: {e}"))?;
    output
        .write_all(b"\n")
        .and_then(|()| output.flush())
        .map_err(|e| format!("Cannot write results: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::in_temp_dir;
    use std::fs;

    const PASS: &str = r#"<testsuites uuid="run-1" timestamp="2026-01-01T00:00:00Z"
        time="1.234" tests="1" failures="0" errors="0">
        <testsuite name="app"><testcase name="passed_case"><flakyFailure/></testcase></testsuite>
        </testsuites>"#;
    const MIXED: &str = r#"<testsuites uuid="run-2" timestamp="2026-01-01T00:00:00Z"
        time="0.01" tests="4" failures="1" errors="1">
        <testsuite name="app">
            <testcase name="passed_case"/>
            <testcase name="ignored_case"><skipped/></testcase>
            <testcase name="a &amp; &quot;b&quot;"><failure>private output</failure></testcase>
            <testcase name="timeout"><error/><system-err>private output</system-err></testcase>
        </testsuite></testsuites>"#;

    /// Distinguish valid failures from infrastructure errors before comparison.
    ///
    /// # See also
    ///
    /// - [`test_results`]
    /// - [`TestOutcome::Error`]
    #[test]
    fn comparison_requires_successful_test_execution() {
        in_temp_dir("test-results", |dir| {
            let path = dir.join("junit.xml");
            let mut output = Vec::new();
            fs::write(&path, MIXED).unwrap();
            assert!(test_results(&path, &mut output).is_err());
            assert_eq!(output, b"");
            let xml = MIXED
                .replace("<error/>", r#"<failure message="thread 'timeout' panicked at src\main.rs:42:5:&#xa;private"/>"#)
                .replace("failures=\"1\" errors=\"1\"", "failures=\"2\" errors=\"0\"");
            fs::write(&path, xml).unwrap();
            test_results(&path, &mut output).unwrap();
            let run: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(run["tests"].as_array().unwrap().len(), 2);
            assert_eq!(run["total"], 3);
            assert_eq!(run["tests"][1]["panic_site"], json!(["src/main.rs", 42]));
            assert!(!run.to_string().contains("private"));
        });
    }

    /// Check the six Code Insights metrics, duration units and recovered retry.
    ///
    /// # See also
    ///
    /// - [`payload`]
    /// - [`nextest::parse`]
    #[test]
    fn successful_run_has_typed_metrics() {
        let report = payload(&nextest::parse(PASS).unwrap()).unwrap();
        assert_eq!(report["result"], "PASS");
        assert_eq!(report["data"].as_array().unwrap().len(), 6);
        assert_eq!(
            report["data"][4],
            json!({"title":"Duration","type":"DURATION","value":1234})
        );
        assert_eq!(
            report["data"][5],
            json!({"title":"Run ID","type":"TEXT","value":"run-1"})
        );
        assert_eq!(report["details"], "1 of 1 test passed");
    }

    /// Keep escaped failure IDs and totals while excluding logs and unrelated names.
    ///
    /// # See also
    ///
    /// - [`write()`]
    /// - [`details`]
    #[test]
    fn failed_tests_produce_valid_json_without_captured_output() {
        in_temp_dir("insight-failed", |dir| {
            let input = dir.join("input file.xml");
            fs::write(&input, MIXED).unwrap();
            let mut output = Vec::new();
            write(InsightKind::Nextest, &input, &mut output).unwrap();
            assert_eq!(fs::read_to_string(input).unwrap(), MIXED);
            let report: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(report["result"], "FAIL");
            for (index, count) in [3, 1, 2, 1].into_iter().enumerate() {
                assert_eq!(report["data"][index]["type"], "NUMBER");
                assert_eq!(report["data"][index]["value"], count);
            }
            let details = report["details"].as_str().unwrap();
            assert!(details.contains("app a & \"b\""));
            assert!(details.contains("app timeout"));
            for omitted in ["private output", "passed_case", "ignored_case"] {
                assert!(!report.to_string().contains(omitted));
            }
        });
    }

    /// Omit the optional verdict when Nextest only reported skips.
    ///
    /// # See also
    ///
    /// - [`payload`]
    /// - [`NextestRun::total`]
    #[test]
    fn skipped_only_run_has_no_verdict() {
        let xml = PASS.replace("<flakyFailure/>", "<skipped/>");
        let report = payload(&nextest::parse(&xml).unwrap()).unwrap();
        assert!(report.get("result").is_none());
        assert_eq!(report["details"], "No tests ran.");
        assert_eq!(report["data"][0]["value"], 0);
    }

    /// Ensure truncation respects multibyte boundaries and preserves its indicator.
    ///
    /// # See also
    ///
    /// - [`details`]
    /// - [`DETAILS_LIMIT`]
    #[test]
    fn long_failure_ids_fit_without_splitting_unicode() {
        let xml = MIXED.replace("timeout", &"界".repeat(2_000));
        let text = details(&nextest::parse(&xml).unwrap());
        assert!(text.len() <= DETAILS_LIMIT);
        assert!(text.contains('界'));
        assert!(text.ends_with("failure list truncated"));
    }

    /// Reject absent, broken and inconsistent reports before emitting JSON.
    ///
    /// # See also
    ///
    /// - [`write()`]
    /// - [`nextest::read`]
    #[test]
    fn invalid_input_emits_nothing() {
        in_temp_dir("insight-invalid", |dir| {
            let path = dir.join("junit.xml");
            let mut output = Vec::new();
            assert!(write(InsightKind::Nextest, &path, &mut output).is_err());
            for xml in [
                "<testsuites>".to_owned(),
                PASS.replace("tests=\"1\"", "tests=\"0\""),
                PASS.replace("1.234", "1e300"),
            ] {
                fs::write(&path, xml).unwrap();
                assert!(write(InsightKind::Nextest, &path, &mut output).is_err());
            }
            assert_eq!(output, b"");
        });
    }
}
