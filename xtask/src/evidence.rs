//! Capture machine output once per CI check for offline Code Insights rendering.
//!
//! [`Evidence::analyze`] collects tool diagnostics. [`Coverage`] verifies the
//! independent test and HTML outputs before [`crate::report::Report::write`].

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};

use serde::Serialize;
use serde_json::{Value, json};

use crate::metadata::BuildInfo;
use crate::nextest::{self, NextestRun, TestOutcome};
use crate::report::CheckResult;
use crate::{runner, workspace_root};

/// Saved alongside the six command outcomes and primary Nextest totals.
/// Missing machine output stays null so offline rendering can fail closed.
#[derive(Serialize)]
pub struct Evidence {
    version: u8,
    audit: Option<Value>,
    deny: Option<Vec<Value>>,
    clippy: Option<Vec<Value>>,
    panic_sites: BTreeMap<String, (String, usize)>,
    pub coverage: Option<NextestRun>,
}

impl Default for Evidence {
    /// Begin a versioned record with no completed checks.
    ///
    /// # See also
    ///
    /// - [`Evidence::analyze`]
    /// - [`Coverage::verify`]
    fn default() -> Self {
        Self {
            version: 1,
            audit: None,
            deny: None,
            clippy: None,
            panic_sites: BTreeMap::new(),
            coverage: None,
        }
    }
}

/// Retain a location only for a tracked, unchanged workspace and a real line.
///
/// # See also
///
/// - [`BuildInfo::dirty`]
/// - [`Evidence::record_sites`]
/// - [`clippy_message`]
fn site(file: &str, number: usize, snippet: Option<&str>, clean: bool) -> Option<(String, usize)> {
    if !clean {
        return None;
    }
    verified_site(workspace_root(), "HEAD", file, number, snippet)
}

/// Cross-check a diagnostic against a tracked line of the chosen source commit.
/// Without an explicit compiler snippet, the entire file must agree.
///
/// # See also
///
/// - [`site`]
/// - [`crate::annotations::comparison`]
pub(crate) fn verified_site(
    root: &Path,
    revision: &str,
    file: &str,
    number: usize,
    snippet: Option<&str>,
) -> Option<(String, usize)> {
    let path = Path::new(file);
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let local = root.join(path).canonicalize().ok()?;
    let name = local.strip_prefix(&root).ok()?.to_str()?.replace('\\', "/");
    let tracked = Command::new("git")
        .current_dir(root)
        .args(["show", &format!("{revision}:{name}")])
        .output()
        .ok()?;
    if !tracked.status.success() {
        return None;
    }
    let source = fs::read_to_string(local).ok()?;
    let line = source.lines().nth(number.checked_sub(1)?)?;
    let original = std::str::from_utf8(&tracked.stdout).ok()?;
    let verified = match snippet {
        Some(text) => {
            !text.trim().is_empty()
                && text == line
                && original.lines().nth(number - 1) == Some(text)
        }
        None => original.lines().eq(source.lines()),
    };
    verified.then_some((name, number))
}

/// Keep only the rule, message, primary source context and verified location.
/// Compiler artifacts, rendered diagnostics and build-script output are excluded.
///
/// # See also
///
/// - [`site`]
/// - [`Evidence::capture`]
fn clippy_message(message: &Value, clean: bool) -> Value {
    let span = message["spans"]
        .as_array()
        .and_then(|spans| spans.iter().find(|s| s["is_primary"] == true));
    let location = span.and_then(|s| {
        site(
            s["file_name"].as_str()?,
            usize::try_from(s["line_start"].as_u64()?).ok()?,
            Some(s["text"][0]["text"].as_str()?),
            clean,
        )
    });
    let snippet = span
        .and_then(|s| s["text"][0]["text"].as_str())
        .unwrap_or_default();
    json!({
        "reason": "compiler-message",
        "message": {
            "code": message["code"], "level": message["level"], "message": message["message"],
            "context": snippet.trim(), "location": location
        }
    })
}

/// Decode a newline-delimited machine stream without silently skipping malformed records.
///
/// # Errors
///
/// Reports invalid UTF-8 or a malformed JSON record.
///
/// # See also
///
/// - [`Evidence::capture`]
/// - [`serde_json::from_str`]
pub(crate) fn records(bytes: &[u8]) -> Result<Vec<Value>, String> {
    std::str::from_utf8(bytes)
        .map_err(|e| e.to_string())?
        .lines()
        .map(|line| serde_json::from_str(line).map_err(|e| e.to_string()))
        .collect()
}

impl Evidence {
    /// Run one machine-readable command, preserving its real exit code and
    /// enforcing warnings as errors after Clippy finishes emitting all diagnostics.
    ///
    /// # See also
    ///
    /// - [`runner::cargo`]
    /// - [`Self::capture`]
    /// - [`CheckResult::fail`]
    pub fn analyze(&mut self, name: &'static str, args: &[&str], clean: bool) -> CheckResult {
        println!("> cargo {}", args.join(" "));
        let start = Instant::now();
        let output = match runner::cargo(args).output() {
            Ok(output) => output,
            Err(e) => return CheckResult::new(name, args, Err(e), start.elapsed()),
        };
        let bytes = if name == "deny" {
            &output.stderr
        } else {
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
            &output.stdout
        };
        let diagnostic = match self.capture(name, bytes, clean) {
            Ok(diagnostic) => diagnostic,
            Err(error) => Some(format!("Invalid {name} evidence: {error}")),
        };
        let (reason, process_error) = if output.status.success() {
            (diagnostic, None)
        } else {
            (None, diagnostic)
        };
        let mut check = CheckResult::new(
            name,
            args,
            Ok((output.status, process_error)),
            start.elapsed(),
        );
        if let Some(reason) = reason {
            check.fail(reason);
        }
        check
    }

    /// Validate completion markers and return a diagnostic for policy failures.
    ///
    /// # Errors
    ///
    /// Rejects malformed output and incomplete scans.
    ///
    /// # See also
    ///
    /// - [`Self::analyze`]
    /// - [`clippy_message`]
    fn capture(&mut self, name: &str, bytes: &[u8], clean: bool) -> Result<Option<String>, String> {
        match name {
            "audit" => {
                let report: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
                let count = report["vulnerabilities"]["count"]
                    .as_u64()
                    .ok_or("missing vulnerability count")?;
                if report["vulnerabilities"]["list"].as_array().map(Vec::len)
                    != usize::try_from(count).ok()
                    || report["vulnerabilities"]["found"] != (count != 0)
                    || !report["warnings"].is_object()
                {
                    return Err("inconsistent vulnerability totals".into());
                }
                self.audit = Some(report);
                Ok((count != 0).then(|| format!("{count} vulnerabilities found")))
            }
            "deny" => {
                let mut data = records(bytes)?;
                if data.iter().any(|record| {
                    matches!(
                        record["fields"]["code"].as_str(),
                        Some("index-failure" | "index-cache-load-failure")
                    )
                }) {
                    return Err("cargo deny could not verify the registry index".into());
                }
                if data.last().is_none_or(|r| r["type"] != "summary")
                    || data
                        .iter()
                        .any(|r| r["type"] == "log" && r["fields"]["level"] == "ERROR")
                {
                    return Err("missing or incomplete dependency policy summary".into());
                }
                data.retain(|r| r["type"] != "log");
                let diagnostic = data
                    .iter()
                    .find(|r| r["fields"]["severity"] == "error")
                    .and_then(|r| r["fields"]["message"].as_str())
                    .map(str::to_owned);
                self.deny = Some(data);
                Ok(diagnostic)
            }
            "clippy" => {
                let mut data = Vec::new();
                let mut diagnostic = None;
                let mut finished = false;
                for record in records(bytes)? {
                    if finished {
                        return Err("records after Clippy build-finished".into());
                    }
                    match record["reason"].as_str() {
                        Some("compiler-message") => {
                            let message = &record["message"];
                            if let Some(rendered) = message["rendered"].as_str() {
                                eprint!("{rendered}");
                            }
                            if !matches!(
                                message["level"].as_str(),
                                Some("warning" | "note" | "help" | "failure-note")
                            ) {
                                return Err("Clippy reported a compiler error".into());
                            }
                            if diagnostic.is_none() && message["level"] == "warning" {
                                diagnostic = Some(
                                    message["message"]
                                        .as_str()
                                        .ok_or("missing Clippy message")?
                                        .to_owned(),
                                );
                            }
                            data.push(clippy_message(message, clean));
                        }
                        Some("build-finished") if record["success"] == true => {
                            finished = true;
                            data.push(record);
                        }
                        Some("build-finished") => return Err("Clippy compilation failed".into()),
                        Some("compiler-artifact" | "build-script-executed") => {}
                        _ => return Err("unknown Clippy record".into()),
                    }
                }
                if !finished {
                    return Err("missing Clippy build-finished record".into());
                }
                self.clippy = Some(data);
                Ok(diagnostic)
            }
            _ => Err(format!("unknown analysis {name}")),
        }
    }

    /// Retain verified failure locations without including test output or passing cases.
    ///
    /// # See also
    ///
    /// - [`NextestRun::tests`]
    /// - [`site`]
    pub fn record_sites(&mut self, run: &NextestRun, clean: bool) {
        for test in &run.tests {
            if let Some((file, line)) = &test.panic_site
                && let Some(location) = site(file, *line, None, clean)
            {
                self.panic_sites.insert(test.id.clone(), location);
            }
        }
    }
}

/// Check a fresh, separate coverage run without disturbing the main XML report.
pub struct Coverage {
    junit: PathBuf,
    html: PathBuf,
    previous: Option<SystemTime>,
}

impl Coverage {
    /// Clear the coverage XML and note the existing HTML timestamp before running.
    ///
    /// # Errors
    ///
    /// Rejects missing Cargo metadata and inaccessible output paths.
    ///
    /// # See also
    ///
    /// - [`nextest::prepare_profile`]
    /// - [`Self::verify`]
    pub fn prepare(build: &BuildInfo) -> Result<Self, String> {
        let junit = nextest::prepare_profile(workspace_root(), "coverage")?;
        let html = build
            .target_directory
            .as_ref()
            .ok_or("Cargo target directory unknown")?
            .join("llvm-cov/html/index.html");
        let previous = match fs::metadata(&html).and_then(|m| m.modified()) {
            Ok(time) => Some(time),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        Ok(Self {
            junit,
            html,
            previous,
        })
    }

    /// Require fresh HTML and an independent run matching the primary test outcomes.
    ///
    /// # Errors
    ///
    /// Rejects stale files, execution errors, zero tests and mismatched results.
    ///
    /// # See also
    ///
    /// - [`Self::prepare`]
    /// - [`nextest::read`]
    pub fn verify(self, primary: Option<&NextestRun>) -> Result<NextestRun, String> {
        let html = fs::metadata(&self.html).map_err(|e| format!("Missing coverage report: {e}"))?;
        if !html.is_file() || html.len() == 0 || html.modified().ok() == self.previous {
            return Err("Missing or stale coverage HTML".into());
        }
        let run = nextest::read(&self.junit)?;
        let primary = primary.ok_or("Missing primary test results")?;
        if primary.run_id == run.run_id
            || primary.total == 0
            || primary.total != run.total
            || primary.reported_skipped != run.reported_skipped
            || primary
                .tests
                .iter()
                .chain(&run.tests)
                .any(|test| test.status == TestOutcome::Error)
            || !primary
                .tests
                .iter()
                .map(|t| &t.id)
                .eq(run.tests.iter().map(|t| &t.id))
        {
            return Err("Incomplete or inconsistent primary and coverage test runs".into());
        }
        Ok(run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::in_temp_dir;

    /// Keep Clippy's first policy failure while excluding rendered logs and artifacts.
    ///
    /// # See also
    ///
    /// - [`Evidence::capture`]
    /// - [`clippy_message`]
    #[test]
    fn captures_compact_clippy_evidence_after_a_successful_build() {
        let mut evidence = Evidence::default();
        let raw = br#"{"reason":"compiler-artifact","target":"unrelated"}
{"reason":"compiler-message","message":{"level":"warning","message":"unused","rendered":"private","spans":[]}}
{"reason":"build-finished","success":true}"#;
        let error = evidence.capture("clippy", raw, false).unwrap();
        assert_eq!(error.as_deref(), Some("unused"));
        let saved = serde_json::to_string(&evidence).unwrap();
        assert!(!saved.contains("private"));
        assert!(!saved.contains("unrelated"));
        assert_eq!(evidence.clippy.unwrap().len(), 2);
    }

    /// A partial stream or failed compiler cannot stand in for completed lint analysis.
    ///
    /// # See also
    ///
    /// - [`Evidence::capture`]
    /// - [`records`]
    #[test]
    fn contradictory_or_incomplete_streams_are_rejected() {
        let complete = r#"{"reason":"build-finished","success":true}"#;
        for (name, input) in [
            ("audit", "{}"),
            ("deny", r#"{"type":"diagnostic"}"#),
            ("clippy", ""),
            ("clippy", r#"{"reason":"build-finished","success":false}"#),
            ("clippy", &format!("{complete}\n{complete}")),
            (
                "clippy",
                &format!("{complete}\n{{\"reason\":\"compiler-artifact\"}}"),
            ),
            (
                "clippy",
                &format!(
                    "{{\"reason\":\"compiler-message\",\"message\":{{\"level\":\"error\"}}}}\n{complete}"
                ),
            ),
        ] {
            assert!(
                Evidence::default()
                    .capture(name, input.as_bytes(), false)
                    .is_err()
            );
        }
    }

    /// Index failures prevent a complete yanked-crate check, even at warning severity.
    ///
    /// # See also
    ///
    /// - [`Evidence::capture`]
    /// - [`CheckResult::fail`]
    #[test]
    fn incomplete_registry_checks_do_not_become_policy_findings() {
        for (code, severity) in [
            ("index-failure", "warning"),
            ("index-cache-load-failure", "error"),
        ] {
            let item = json!({"type":"diagnostic","fields":{"code":code,"severity":severity}});
            let stream = format!("{item}\n{{\"type\":\"summary\"}}");
            let mut evidence = Evidence::default();
            let error = evidence
                .capture("deny", stream.as_bytes(), false)
                .unwrap_err();
            assert!(error.contains("registry index"));
            assert!(evidence.deny.is_none());
        }
    }

    /// Check profile separation and reject stale coverage evidence.
    ///
    /// # See also
    ///
    /// - [`Coverage::verify`]
    /// - [`nextest::prepare_profile`]
    #[test]
    fn coverage_requires_independent_runs_and_fresh_html() {
        in_temp_dir("coverage", |dir| {
            let xml = r#"<testsuites uuid="primary" timestamp="now" time="0" tests="1" failures="0" errors="0">
                <testsuite name="app"><testcase name="one"/></testsuite></testsuites>"#;
            let primary = nextest::prepare(dir).unwrap();
            fs::create_dir_all(primary.parent().unwrap()).unwrap();
            fs::write(&primary, xml).unwrap();
            let tests = nextest::read(&primary).unwrap();
            let junit = nextest::prepare_profile(dir, "coverage").unwrap();
            fs::create_dir_all(junit.parent().unwrap()).unwrap();
            let html = dir.join("index.html");
            let verify = |previous| {
                Coverage {
                    junit: junit.clone(),
                    html: html.clone(),
                    previous,
                }
                .verify(Some(&tests))
            };
            fs::write(&junit, xml).unwrap();
            fs::write(&html, "coverage").unwrap();
            assert!(verify(None).is_err());
            fs::write(&junit, xml.replace("primary", "coverage")).unwrap();
            let previous = fs::metadata(&html).unwrap().modified().unwrap();
            assert!(verify(Some(previous)).is_err());
            assert_eq!(verify(None).unwrap().run_id, "coverage");
            assert_eq!(fs::read_to_string(primary).unwrap(), xml);
        });
    }
}
