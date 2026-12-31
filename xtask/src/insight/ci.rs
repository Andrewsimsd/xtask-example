//! Read just the fields needed from a saved [CI report](crate::report::Report).
//! [`SavedReport::read`] checks the summary against individual results before
//! [`SavedReport::check`] or [`SavedReport::build`] can publish a verdict.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use super::DETAILS_LIMIT;
use crate::TaskResult;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
enum Status {
    Passed,
    Failed,
}

impl Status {
    /// Translate the recorded status to the Code Insights vocabulary.
    ///
    /// # See also
    ///
    /// - [`SavedReport::check`]
    /// - [`SavedReport::build`]
    fn verdict(self) -> &'static str {
        match self {
            Self::Passed => "PASS",
            Self::Failed => "FAIL",
        }
    }
}

#[derive(Deserialize)]
struct SavedCheck {
    name: String,
    command: String,
    status: Status,
    error: Option<String>,
    exit_code: Option<i32>,
    duration_ms: u64,
}

/// The CI summary and its supporting evidence. Test cases stay in the input file.
#[derive(Deserialize)]
pub(super) struct SavedReport {
    status: Status,
    duration_ms: u64,
    commit: String,
    passed: Vec<String>,
    failed: Vec<String>,
    checks: Vec<SavedCheck>,
    #[serde(default)]
    tools: BTreeMap<String, Option<String>>,
}

impl SavedReport {
    /// Read an existing JSON report and cross-check its recorded outcomes.
    ///
    /// # Errors
    ///
    /// Reports the input path on I/O, decoding or validation failure.
    ///
    /// # See also
    ///
    /// - [`Self::validate`]
    /// - [`super::write()`]
    pub(super) fn read(input: &Path) -> Result<Self, String> {
        let file = File::open(input)
            .map_err(|e| format!("Cannot open CI report {}: {e}", input.display()))?;
        let invalid = |reason: String| format!("Invalid CI report {}: {reason}", input.display());
        let report: Self =
            serde_json::from_reader(BufReader::new(file)).map_err(|e| invalid(e.to_string()))?;
        report.validate().map_err(invalid)?;
        Ok(report)
    }

    /// Verify the summary lists in execution order against unique check names.
    /// A zero exit can still fail when required Nextest evidence is missing.
    ///
    /// # Errors
    ///
    /// Rejects empty, duplicated or contradictory evidence and invalid durations.
    ///
    /// # See also
    ///
    /// - [`crate::report::Report::new`]
    /// - [`crate::report::CheckResult::record_nextest`]
    fn validate(&self) -> TaskResult {
        if self.checks.is_empty() || self.commit.trim().is_empty() {
            return Err("Expected a commit and at least one check".into());
        }
        let mut names = HashSet::new();
        for check in &self.checks {
            if check.name.trim().is_empty() || check.command.trim().is_empty() {
                return Err("Check name and command must be nonempty".into());
            }
            if !names.insert(&check.name) {
                return Err(format!("Duplicate check: {}", check.name));
            }
            if check.status == Status::Passed
                && (check.exit_code != Some(0) || check.error.is_some())
            {
                return Err(format!(
                    "Missing or conflicting evidence for passed check {}",
                    check.name
                ));
            }
        }
        let durations = self.checks.iter().map(|check| check.duration_ms);
        if durations
            .chain([self.duration_ms])
            .any(|ms| i64::try_from(ms).is_err())
        {
            return Err("Duration exceeds the Code Insights range".into());
        }
        let results = |status| {
            self.checks
                .iter()
                .filter(move |check| check.status == status)
                .map(|check| &check.name)
        };
        if !results(Status::Passed).eq(&self.passed)
            || !results(Status::Failed).eq(&self.failed)
            || (self.status == Status::Passed) != self.failed.is_empty()
        {
            return Err("CI summary disagrees with individual checks".into());
        }
        Ok(())
    }

    /// Report one tool's result independently of the other checks. Omit
    /// unavailable versions and exit codes, such as when a command failed to start.
    ///
    /// # Errors
    ///
    /// Returns an error when the selected check is absent.
    ///
    /// # See also
    ///
    /// - [`SavedCheck`]
    /// - [`Self::build`]
    /// - [`crate::metadata::BuildInfo::tools`]
    pub(super) fn check(&self, name: &str, tool: &str) -> Result<Value, String> {
        let check = self
            .checks
            .iter()
            .find(|check| check.name == name)
            .ok_or_else(|| format!("CI report has no {name} check"))?;
        let mut details = check.command.clone();
        if let Some(diagnostic) = check.error.as_deref().and_then(|e| e.lines().next()) {
            details.push('\n');
            details.push_str(diagnostic);
        }
        let mut data =
            vec![json!({"title": "Duration", "type": "DURATION", "value": check.duration_ms})];
        if let Some(code) = check.exit_code {
            data.push(json!({"title": "Exit code", "type": "NUMBER", "value": code}));
        }
        if let Some(Some(version)) = self.tools.get(tool) {
            data.push(json!({"title": "Tool version", "type": "TEXT", "value": version}));
        }
        Ok(json!({
            "title": format!("cargo {name}"),
            "reporter": tool,
            "result": check.status.verdict(),
            "details": bounded(details),
            "data": data,
        }))
    }

    /// Summarize every check, including those without individual insight scripts.
    ///
    /// # See also
    ///
    /// - [`Self::validate`]
    /// - [`Self::check`]
    pub(super) fn build(&self) -> Value {
        let mut details = format!(
            "{} of {} checks passed",
            self.passed.len(),
            self.checks.len()
        );
        if !self.failed.is_empty() {
            details.push_str("\nFailed checks\n- ");
            details.push_str(&self.failed.join("\n- "));
        }
        json!({
            "title": "CI build",
            "reporter": "cargo xtask ci",
            "result": self.status.verdict(),
            "details": bounded(details),
            "data": [
                {"title": "Total", "type": "NUMBER", "value": self.checks.len()},
                {"title": "Passed", "type": "NUMBER", "value": self.passed.len()},
                {"title": "Failed", "type": "NUMBER", "value": self.failed.len()},
                {"title": "Duration", "type": "DURATION", "value": self.duration_ms},
                {"title": "Commit", "type": "TEXT", "value": self.commit}
            ],
        })
    }
}

/// Clip long diagnostics or check lists at a UTF-8 boundary and indicate the cut.
///
/// # See also
///
/// - [`DETAILS_LIMIT`]
/// - [`SavedReport::check`]
fn bounded(mut details: String) -> String {
    const SUFFIX: &str = "\n... truncated";
    if details.len() > DETAILS_LIMIT {
        details.truncate(details.floor_char_boundary(DETAILS_LIMIT - SUFFIX.len()));
        details.push_str(SUFFIX);
    }
    details
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::InsightKind;
    use crate::insight::write;
    use crate::test_support::in_temp_dir;
    use std::fs;

    /// Model a CI run where only the dependency policy check fails.
    ///
    /// # See also
    ///
    /// - [`SavedReport`]
    /// - [`convert`]
    fn mixed() -> Value {
        json!({
            "status": "FAILED", "commit": "abc123", "duration_ms": 80,
            "tools": {"cargo-audit": "audit 1", "cargo-deny": "deny 2", "clippy": "clippy 3"},
            "passed": ["audit", "clippy", "check"], "failed": ["deny"],
            "checks": [
                {"name":"audit", "command":"cargo audit", "status":"PASSED",
                 "exit_code":0, "duration_ms":10},
                {"name":"deny", "command":"cargo deny check", "status":"FAILED",
                 "exit_code":4, "error":"unlicensed \"example\"\nprivate log", "duration_ms":20},
                {"name":"clippy", "command":"cargo clippy", "status":"PASSED",
                 "exit_code":0, "duration_ms":15},
                {"name":"check", "command":"cargo check --release", "status":"PASSED",
                 "exit_code":0, "duration_ms":25}
            ]
        })
    }

    /// Run the converter and decode the JSON that would be sent to Bitbucket.
    ///
    /// # See also
    ///
    /// - [`write()`]
    /// - [`InsightKind`]
    fn convert(path: &Path, kind: InsightKind) -> Value {
        let mut output = Vec::new();
        write(kind, path, &mut output).unwrap();
        serde_json::from_slice(&output).unwrap()
    }

    /// Separate each tool's verdict from the build status and omit extra log lines.
    ///
    /// # See also
    ///
    /// - [`SavedReport::check`]
    /// - [`SavedReport::build`]
    #[test]
    fn mixed_build_preserves_individual_results() {
        in_temp_dir("insight-mixed", |dir| {
            let path = dir.join("run.json");
            fs::write(&path, mixed().to_string()).unwrap();
            for (kind, version, outcome) in [
                (InsightKind::Audit, "audit 1", "PASS"),
                (InsightKind::Deny, "deny 2", "FAIL"),
                (InsightKind::Clippy, "clippy 3", "PASS"),
            ] {
                let report = convert(&path, kind);
                assert_eq!(report["result"], outcome);
                assert_eq!(report["data"][2]["value"], version);
                if kind == InsightKind::Deny {
                    assert_eq!(
                        report["details"],
                        "cargo deny check\nunlicensed \"example\""
                    );
                    assert_eq!(report["data"][0]["value"], 20);
                    assert_eq!(report["data"][1]["value"], 4);
                }
            }
            let build = convert(&path, InsightKind::Build);
            assert_eq!(build["result"], "FAIL");
            assert_eq!(
                build["details"],
                "3 of 4 checks passed\nFailed checks\n- deny"
            );
            for (i, value) in [4, 3, 1, 80].iter().enumerate() {
                assert_eq!(build["data"][i]["value"], *value);
            }
            assert_eq!(build["data"][4]["value"], "abc123");
        });
    }

    /// Accept a fully successful run even when tool discovery was unavailable.
    ///
    /// # See also
    ///
    /// - [`SavedReport::validate`]
    /// - [`SavedReport::build`]
    #[test]
    fn all_checks_can_pass_without_version_information() {
        let mut run = mixed();
        run["checks"].as_array_mut().unwrap().remove(1);
        run["status"] = json!("PASSED");
        run["failed"] = json!([]);
        run.as_object_mut().unwrap().remove("tools");
        let report: SavedReport = serde_json::from_value(run).unwrap();
        report.validate().unwrap();
        assert_eq!(report.build()["result"], "PASS");
        let audit = report.check("audit", "cargo-audit").unwrap();
        assert_eq!(audit["data"].as_array().unwrap().len(), 2);
        assert!(report.check("deny", "cargo-deny").is_err());
    }

    /// A launch failure has a diagnostic but no exit code or measured tool version.
    ///
    /// # See also
    ///
    /// - [`SavedReport::check`]
    /// - [`bounded`]
    #[test]
    fn launch_failure_retains_bounded_diagnostic() {
        let mut run = mixed();
        run["tools"]["cargo-deny"] = Value::Null;
        run["checks"][1]["exit_code"] = Value::Null;
        run["checks"][1]["error"] = json!("界".repeat(2_000));
        let report: SavedReport = serde_json::from_value(run).unwrap();
        report.validate().unwrap();
        let deny = report.check("deny", "cargo-deny").unwrap();
        assert_eq!(deny["result"], "FAIL");
        assert_eq!(deny["data"].as_array().unwrap().len(), 1);
        let details = deny["details"].as_str().unwrap();
        assert!(details.len() <= DETAILS_LIMIT);
        assert!(details.ends_with("界\n... truncated"));
    }

    /// Never emit a verdict from a broken report or contradictory success evidence.
    ///
    /// # See also
    ///
    /// - [`SavedReport::read`]
    /// - [`SavedReport::validate`]
    #[test]
    fn rejects_invalid_ci_reports_before_writing() {
        in_temp_dir("insight-bad-json", |dir| {
            let path = dir.join("invalid.json");
            let mut output = Vec::new();
            fs::write(&path, "{").unwrap();
            assert!(write(InsightKind::Build, &path, &mut output).is_err());
            for (field, value) in [
                ("/status", json!("PASSED")),
                ("/status", json!("PENDING")),
                ("/passed", json!(["audit"])),
                ("/failed", json!(["audit"])),
                ("/checks", json!([])),
                ("/checks/1/name", json!("audit")),
                ("/checks/1/status", json!("SKIPPED")),
                ("/checks/1/command", json!(" ")),
                ("/checks/0/exit_code", json!(1)),
                ("/checks/0/exit_code", Value::Null),
                ("/checks/1/duration_ms", json!(-1)),
                ("/duration_ms", json!(u64::MAX)),
            ] {
                let mut run = mixed();
                *run.pointer_mut(field).unwrap() = value;
                fs::write(&path, run.to_string()).unwrap();
                assert!(
                    write(InsightKind::Build, &path, &mut output).is_err(),
                    "{field}"
                );
            }
            assert_eq!(output, b"");
        });
    }
}
