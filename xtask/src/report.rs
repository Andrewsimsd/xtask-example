//! Turn command outcomes and a validated test run into one CI record.
//!
//! [`CheckResult::new`] captures each command. [`CheckResult::record_nextest`]
//! incorporates the primary run before [`Report::new`] computes the check lists.
//! [`Report::write`] publishes text and JSON with the same counts and failures.

use std::fmt::{self, Display, Formatter};
use std::io;
use std::process::ExitStatus;
use std::time::Duration;

use serde::Serialize;

use crate::evidence::Evidence;
use crate::metadata::BuildInfo;
use crate::nextest::NextestRun;
use crate::{TaskResult, artifacts};

/// Keep the exit result and its diagnostic together. The unit payload preserves
/// the existing JSON `"error": null` for successful checks.
#[derive(Serialize)]
#[serde(tag = "status", content = "error", rename_all = "UPPERCASE")]
enum CheckOutcome {
    Passed(()),
    Failed(String),
}

/// Command, elapsed time and outcome of one CI check.
#[derive(Serialize)]
pub struct CheckResult {
    name: &'static str,
    command: String,
    #[serde(flatten)]
    outcome: CheckOutcome,
    exit_code: Option<i32>,
    duration_ms: u128,
}

impl CheckResult {
    /// Capture a Cargo invocation, elapsed time and process result.
    /// A failed command uses the first diagnostic when available, falling back
    /// to the exit status. Launch errors have no numeric exit code.
    ///
    /// # See also
    ///
    /// - [`CheckOutcome`]
    /// - [`CheckResult::error`]
    /// - [`CheckResult::record_nextest`]
    /// - [`crate::runner::run`]
    pub fn new(
        name: &'static str,
        args: &[&str],
        result: io::Result<(ExitStatus, Option<String>)>,
        elapsed: Duration,
    ) -> Self {
        let (exit_code, outcome) = match result {
            Ok((status, _)) if status.success() => (status.code(), CheckOutcome::Passed(())),
            Ok((status, diagnostic)) => (
                status.code(),
                CheckOutcome::Failed(diagnostic.unwrap_or_else(|| status.to_string())),
            ),
            Err(error) => (None, CheckOutcome::Failed(error.to_string())),
        };
        Self {
            name,
            command: format!("cargo {}", args.join(" ")),
            outcome,
            exit_code,
            duration_ms: elapsed.as_millis(),
        }
    }

    /// Borrow the saved diagnostic, returning `None` after a successful check.
    ///
    /// # See also
    ///
    /// - [`CheckOutcome`]
    /// - [`CheckResult::passed`]
    /// - [`CheckResult::fail`]
    pub fn error(&self) -> Option<&str> {
        match &self.outcome {
            CheckOutcome::Passed(()) => None,
            CheckOutcome::Failed(error) => Some(error),
        }
    }

    /// Return whether the command and its evidence both succeeded.
    ///
    /// # See also
    ///
    /// - [`CheckResult::error`]
    /// - [`CheckResult::record_nextest`]
    /// - [`Report::new`]
    fn passed(&self) -> bool {
        self.error().is_none()
    }

    /// Apply the Nextest evidence to the check and return every valid run.
    /// A failed test overrides a successful process exit. Invalid or missing
    /// evidence marks the check failed and returns `None`.
    ///
    /// # See also
    ///
    /// - [`crate::nextest::read`]
    /// - [`NextestRun`]
    /// - [`CheckResult::fail`]
    pub fn record_nextest(&mut self, result: Result<NextestRun, String>) -> Option<NextestRun> {
        match result {
            Ok(run) => {
                if run.failed > 0 && self.passed() {
                    self.fail("Nextest reported failing tests".into());
                }
                Some(run)
            }
            Err(error) => {
                self.fail(error);
                None
            }
        }
    }

    /// Append a validation failure without discarding an earlier command diagnostic.
    ///
    /// # See also
    ///
    /// - [`CheckResult::error`]
    /// - [`CheckResult::record_nextest`]
    pub fn fail(&mut self, reason: String) {
        self.outcome = CheckOutcome::Failed(match self.error() {
            Some(error) => format!("{error}. {reason}"),
            None => reason,
        });
    }
}

/// The CI record shared by the text formatter and JSON serializer.
#[derive(Serialize)]
pub struct Report {
    /// Machine-readable results for offline Code Insights rendering.
    pub evidence: Evidence,
    #[serde(flatten)]
    build: BuildInfo,
    status: &'static str,
    duration_ms: u128,
    /// Successful check names in execution order.
    pub passed: Vec<&'static str>,
    /// Failed check names in execution order.
    pub failed: Vec<&'static str>,
    checks: Vec<CheckResult>,
    /// Validated primary run, or `None` if test evidence was unavailable.
    pub nextest: Option<NextestRun>,
}

impl Report {
    /// Partition completed checks into successful and failed names in execution order.
    /// The overall status reflects checks, independently of the test totals carried
    /// by the primary Nextest run.
    ///
    /// # See also
    ///
    /// - [`BuildInfo`]
    /// - [`CheckResult::passed`]
    /// - [`NextestRun`]
    /// - [`Report::write`]
    pub fn new(
        build: BuildInfo,
        checks: Vec<CheckResult>,
        nextest: Option<NextestRun>,
        elapsed: Duration,
    ) -> Self {
        let mut passed = Vec::new();
        let mut failed = Vec::new();
        for check in &checks {
            if check.passed() {
                passed.push(check.name);
            } else {
                failed.push(check.name);
            }
        }
        Self {
            evidence: Evidence::default(),
            build,
            status: if failed.is_empty() {
                "PASSED"
            } else {
                "FAILED"
            },
            duration_ms: elapsed.as_millis(),
            passed,
            failed,
            checks,
            nextest,
        }
    }

    /// Render this record as text and JSON, then print the paths of the newly
    /// reserved pair under the workspace artifact directory.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization, directory preparation or writing either
    /// report fails.
    ///
    /// # See also
    ///
    /// - [`Report::new`]
    /// - [`Display::fmt`]
    /// - [`artifacts::directory`]
    /// - [`artifacts::write_pair`]
    pub fn write(&self) -> TaskResult {
        let dir = artifacts::directory();
        let text = self.to_string();
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let paths = artifacts::write_pair(
            &dir,
            &self.build.started_at,
            &self.build.commit,
            &text,
            &json,
        )
        .map_err(|e| format!("Cannot write reports in {}: {e}", dir.display()))?;
        for path in paths {
            println!("Generated report: {}", path.display());
        }
        Ok(())
    }
}

impl Display for Report {
    /// Write a human-readable record with separate check and test counts, source
    /// identity, command diagnostics and details for failed tests only.
    ///
    /// # Errors
    ///
    /// Propagates an error from the destination formatter.
    ///
    /// # See also
    ///
    /// - [`Report::write`]
    /// - [`NextestRun`]
    /// - [`Formatter`]
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let build = &self.build;
        let state = match build.dirty {
            Some(true) => "modified (includes uncommitted changes)",
            Some(false) => "clean",
            None => "unknown",
        };
        writeln!(f, "CI Validation Report   |   {}", self.status)?;
        writeln!(
            f,
            "============================================================"
        )?;
        writeln!(
            f,
            "Checks       {} passed, {} failed",
            self.passed.len(),
            self.failed.len()
        )?;
        if let Some(run) = &self.nextest {
            writeln!(f, "Nextest      {}", run.summary())?;
        } else {
            writeln!(f, "Tests        Nextest results unavailable")?;
        }
        writeln!(f, "Elapsed      {} ms", self.duration_ms)?;
        writeln!(f, "Started      {}", build.started_at)?;

        writeln!(f, "\nSource")?;
        for package in &build.packages {
            writeln!(f, "  Package    {} {}", package.name, package.version)?;
        }
        writeln!(f, "  Commit     {}", build.commit)?;
        writeln!(
            f,
            "  Branch     {}",
            build.branch.as_deref().unwrap_or("detached or unavailable")
        )?;
        writeln!(f, "  Worktree   {state}")?;
        writeln!(
            f,
            "  Cargo.lock {} (Git blob)",
            build.cargo_lock_git_blob.as_deref().unwrap_or("unknown")
        )?;

        writeln!(f, "\nValidation checks")?;
        for check in &self.checks {
            let exit = check
                .exit_code
                .map_or_else(|| "n/a".into(), |code| code.to_string());
            writeln!(
                f,
                "  {}  {:<9} {:>7} ms  exit {:<3}  {}",
                if check.passed() { "PASSED" } else { "FAILED" },
                check.name,
                check.duration_ms,
                exit,
                check.command
            )?;
            if let Some(error) = check.error() {
                writeln!(f, "          {error}")?;
            }
        }

        if let Some(run) = &self.nextest {
            writeln!(f, "\nNextest")?;
            writeln!(f, "  Run ID     {}", run.run_id)?;
            writeln!(f, "  Started    {}", run.timestamp)?;
            writeln!(f, "  Elapsed    {:.3} s", run.duration_seconds)?;
            for test in &run.tests {
                let time = test
                    .duration_seconds
                    .map_or_else(|| "-".into(), |s| format!("{s:.3} s"));
                write!(f, "  {:<7} {:>10}  {}", test.status.label(), time, test.id)?;
                if test.attempts > 1 {
                    write!(f, " ({} attempts)", test.attempts)?;
                }
                writeln!(f)?;
            }
        }

        writeln!(f, "\nBuild environment")?;
        writeln!(
            f,
            "  {:<16} {}",
            "Host",
            build.host.as_deref().unwrap_or("unknown")
        )?;
        for (tool, value) in &build.tools {
            writeln!(
                f,
                "  {tool:<16} {}",
                value.as_deref().unwrap_or("unavailable")
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a successful process result with a zero duration for report assertions.
    ///
    /// # See also
    ///
    /// - [`CheckResult::new`]
    /// - [`ExitStatus`]
    fn successful_check(name: &'static str) -> CheckResult {
        CheckResult::new(
            name,
            &[name],
            Ok((ExitStatus::default(), None)),
            Duration::ZERO,
        )
    }

    /// Verify missing evidence fails a successful command and leaves test totals unavailable.
    ///
    /// # See also
    ///
    /// - [`CheckResult::record_nextest`]
    /// - [`successful_check`]
    /// - [`Report::new`]
    #[test]
    fn missing_results_fail_the_check_without_inventing_test_counts() {
        let mut nextest = successful_check("nextest");
        let run = nextest.record_nextest(Err("missing JUnit report".into()));
        let checks = vec![successful_check("check"), nextest];
        let report = Report::new(BuildInfo::fixture(), checks, run, Duration::from_millis(42));
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["branch"], "branch-with-\"quotes\"");
        assert_eq!(json["status"], "FAILED");
        assert_eq!(json["passed"], serde_json::json!(["check"]));
        assert_eq!(json["failed"], serde_json::json!(["nextest"]));
        assert_eq!(json["checks"][1]["exit_code"], 0);
        assert_eq!(json["checks"][1]["status"], "FAILED");
        assert!(json["nextest"].is_null());
        assert!(report.to_string().contains("Nextest results unavailable"));
    }

    /// Show that one successful check can represent multiple passing tests.
    ///
    /// # See also
    ///
    /// - [`Report::new`]
    /// - [`NextestRun`]
    /// - [`successful_check`]
    #[test]
    fn reports_test_and_check_counts_separately() {
        let run = NextestRun {
            run_id: "run-123".into(),
            timestamp: "1970-01-01T00:00:00Z".into(),
            duration_seconds: 0.1,
            passed: 3,
            total: 3,
            failed: 0,
            reported_skipped: 0,
            tests: Vec::new(),
        };
        let report = Report::new(
            BuildInfo::fixture(),
            vec![successful_check("nextest")],
            Some(run),
            Duration::from_secs(1),
        );
        let text = report.to_string();
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["status"], "PASSED");
        assert_eq!(json["nextest"]["passed"], 3);
        assert_eq!(json["passed"].as_array().unwrap().len(), 1);
        assert!(text.contains("1 passed, 0 failed"));
        assert!(text.contains("3 of 3 tests passed"));
        assert!(text.contains("run-123"));
    }

    /// Distinguish an all-skipped run from missing evidence in both reports.
    ///
    /// # See also
    ///
    /// - [`crate::nextest::parse`]
    /// - [`NextestRun::reported_skipped`]
    /// - [`Report::new`]
    #[test]
    fn skips_do_not_count_as_executed_tests() {
        let xml = r#"<testsuites uuid="skips" timestamp="2026-01-01T12:00:00Z"
            time="0" tests="1" failures="0" errors="0" skipped="1">
            <testsuite name="sample"><testcase name="ignored"><skipped/></testcase></testsuite>
            </testsuites>"#;
        let run = crate::nextest::parse(xml).unwrap();
        let report = Report::new(
            BuildInfo::fixture(),
            vec![successful_check("nextest")],
            Some(run),
            Duration::ZERO,
        );
        let text = report.to_string();
        let json = serde_json::to_value(&report).unwrap();
        assert!(text.contains("0 of 0 tests passed"));
        assert!(!text.contains("ignored"));
        assert_eq!(json["nextest"]["total"], 0);
        assert_eq!(json["nextest"]["reported_skipped"], 1);
        assert_eq!(json["nextest"]["tests"], serde_json::json!([]));
    }

    /// Verify that thousands of passes, a recovered retry and an ignored case leave
    /// only the two final failures in the text and JSON reports.
    ///
    /// # See also
    ///
    /// - [`crate::nextest::parse`]
    /// - [`NextestRun::tests`]
    /// - [`Report::new`]
    #[test]
    fn large_runs_list_only_final_failures_in_both_formats() {
        use std::fmt::Write;

        let mut xml = String::from(
            r#"<testsuites uuid="large" timestamp="2026-01-01T12:00:00Z"
            time="3" tests="5004" failures="1" errors="1" skipped="1">
            <testsuite name="sample" tests="5004" failures="1" errors="1" skipped="1">"#,
        );
        for n in 0..5_000 {
            write!(xml, r#"<testcase name="success_{n}"/>"#).unwrap();
        }
        xml.push_str(
            r#"
            <testcase name="recovered"><flakyError/></testcase>
            <testcase name="ignored"><skipped/></testcase>
            <testcase name="panic" time="0.1"><failure/><rerunFailure/></testcase>
            <testcase name="crash" time="0.2"><error/></testcase>
            </testsuite></testsuites>"#,
        );

        let mut check = successful_check("nextest");
        let run = check.record_nextest(crate::nextest::parse(&xml));
        let report = Report::new(
            BuildInfo::fixture(),
            vec![check],
            run,
            Duration::from_secs(3),
        );
        let text = report.to_string();
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["nextest"]["passed"], 5001);
        assert_eq!(json["nextest"]["total"], 5003);
        assert_eq!(json["nextest"]["failed"], 2);
        assert_eq!(json["nextest"]["reported_skipped"], 1);
        assert_eq!(json["nextest"]["tests"].as_array().unwrap().len(), 2);
        assert!(text.contains("5001 of 5003 tests passed"));
        assert!(text.contains("sample panic (2 attempts)"));
        for rendered in [text, json.to_string()] {
            assert!(rendered.contains("sample panic"));
            assert!(rendered.contains("sample crash"));
            for absent in ["success_", "recovered", "ignored"] {
                assert!(!rendered.contains(absent));
            }
        }
    }

    const FAILED: &str = r#"
        <testsuites uuid="run-456" timestamp="2026-01-01T12:00:00Z" time="0.02"
                    tests="1" failures="1" errors="0">
            <testsuite name="sample">
                <testcase name="tests::greeting" time="0.01"><failure/></testcase>
            </testsuite>
        </testsuites>"#;

    /// Verify that a nonzero exit preserves the run ID, failure details and diagnostic.
    ///
    /// # See also
    ///
    /// - [`CheckResult::record_nextest`]
    /// - [`Report::new`]
    #[test]
    fn failed_command_preserves_test_evidence_in_both_formats() {
        let mut check = CheckResult {
            name: "nextest",
            command: "cargo nextest run --workspace --profile ci".into(),
            outcome: CheckOutcome::Failed("error: test run failed".into()),
            exit_code: Some(100),
            duration_ms: 20,
        };
        let run = check.record_nextest(crate::nextest::parse(FAILED));
        let report = Report::new(
            BuildInfo::fixture(),
            vec![check],
            run,
            Duration::from_millis(42),
        );
        let text = report.to_string();
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["status"], "FAILED");
        assert_eq!(json["checks"][0]["exit_code"], 100);
        assert_eq!(json["nextest"]["run_id"], "run-456");
        assert_eq!(json["nextest"]["failed"], 1);
        assert_eq!(json["nextest"]["tests"][0]["id"], "sample tests::greeting");
        assert!(text.contains("run-456"));
        assert!(text.contains("sample tests::greeting"));
        assert!(text.contains("0 of 1 test passed"));
        assert!(text.contains("error: test run failed"));
    }

    /// Fail the check if the command succeeds but the test evidence contains failures.
    ///
    /// # See also
    ///
    /// - [`CheckResult::record_nextest`]
    /// - [`CheckResult::passed`]
    #[test]
    fn failing_tests_override_a_successful_exit() {
        let mut check = successful_check("nextest");
        check.record_nextest(crate::nextest::parse(FAILED));
        assert!(!check.passed());
    }

    /// Keep the launch error alongside the missing report diagnostic.
    ///
    /// # See also
    ///
    /// - [`CheckResult::new`]
    /// - [`CheckResult::fail`]
    #[test]
    fn failed_launch_preserves_diagnostic_when_evidence_is_also_missing() {
        let mut check = CheckResult::new(
            "nextest",
            &["nextest", "run"],
            Err(io::Error::new(io::ErrorKind::NotFound, "Cargo missing")),
            Duration::ZERO,
        );
        assert!(check.record_nextest(Err("no test report".into())).is_none());
        let json = serde_json::to_value(check).unwrap();
        assert_eq!(json["status"], "FAILED");
        assert_eq!(json["error"], "Cargo missing. no test report");
        assert!(json["exit_code"].is_null());
    }

    /// Preserve the JSON error key even when a check passed.
    ///
    /// # See also
    ///
    /// - [`CheckOutcome`]
    /// - [`successful_check`]
    /// - [`serde_json::to_value`]
    #[test]
    fn successful_check_json_keeps_an_explicit_null_diagnostic() {
        let json = serde_json::to_value(successful_check("audit")).unwrap();
        assert_eq!(json["status"], "PASSED");
        assert_eq!(json.get("error"), Some(&serde_json::Value::Null));
    }
}
