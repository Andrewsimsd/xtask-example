//! Extract validated counts and failed tests from Nextest's `JUnit` report.
//!
//! Call [`prepare`] before testing and [`read`] immediately afterwards.
//! [`parse_case`] counts every case, allocating identifiers only for failures.
//! [`Counts::validate`] checks the totals before [`NextestRun`] reaches
//! [`crate::report::CheckResult::record_nextest`].

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use roxmltree::{Document, Node};
use serde::Serialize;

/// Final outcomes from a single Nextest run, validated against `JUnit` totals.
#[derive(Debug, Serialize)]
pub struct NextestRun {
    /// UUID assigned by Nextest, shared with its console output.
    pub run_id: String,
    /// Start time including the offset supplied by Nextest.
    pub timestamp: String,
    /// Wall time for the test run, excluding build time.
    pub duration_seconds: f64,
    /// Tests whose final attempt passed.
    pub passed: usize,
    /// Tests that ran, counting retries once and excluding skipped cases.
    pub total: usize,
    /// Tests with a final failure or execution error.
    pub failed: usize,
    /// Explicitly skipped cases only. Nextest may omit these from `JUnit`.
    pub reported_skipped: usize,
    /// Only final failures and execution errors, sorted by identifier.
    pub tests: Vec<TestCase>,
}

impl NextestRun {
    /// Format the pass count shared by the console and text report.
    ///
    /// # See also
    ///
    /// - [`Self::total`]
    /// - [`crate::report::Report`]
    pub fn summary(&self) -> String {
        let noun = if self.total == 1 { "test" } else { "tests" };
        format!("{} of {} {noun} passed", self.passed, self.total)
    }
}

/// The four outcomes distinguish assertion failures from execution errors
/// during validation. Both contribute to the report's failed-test count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TestOutcome {
    Passed,
    Failed,
    #[serde(rename = "FAILED")]
    Error,
    Skipped,
}

impl TestOutcome {
    /// Return the report label for a final outcome. Assertion failures and
    /// execution errors both appear as `FAILED`.
    ///
    /// # See also
    ///
    /// - [`TestOutcome`]
    /// - [`TestCase`]
    /// - [`crate::report::Report`]
    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "PASSED",
            Self::Failed | Self::Error => "FAILED",
            Self::Skipped => "SKIPPED",
        }
    }
}

/// One failed test and its final outcome across all attempts.
#[derive(Debug, Serialize)]
pub struct TestCase {
    /// Nextest's binary identifier and fully qualified test name.
    pub id: String,
    /// Assertion failure or execution error, rendered as `FAILED`.
    pub status: TestOutcome,
    /// Time reported on the `JUnit` test case, if present.
    pub duration_seconds: Option<f64>,
    /// Includes the original attempt and any retries.
    pub attempts: usize,
    /// Optional panic site for local annotation generation only.
    #[serde(skip)]
    pub panic_site: Option<(String, usize)>,
}

/// Extract a relative Rust source location from an unambiguous panic header.
/// Do not retain assertion details, captured output or absolute paths.
///
/// # See also
///
/// - [`parse_case`]
/// - [`crate::insight::test_results`]
fn panic_site(message: &str) -> Option<(String, usize)> {
    let header = message
        .trim_start()
        .lines()
        .next()?
        .strip_prefix("thread ")?;
    let (_, site) = header.split_once(" panicked at ")?;
    let (site, column) = site.strip_suffix(':').unwrap_or(site).rsplit_once(':')?;
    let (file, line) = site.rsplit_once(':')?;
    let file = file.replace('\\', "/");
    let line = line.parse().ok()?;
    if !Path::new(&file)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rs"))
        || file.contains(':')
        || file.split('/').any(|part| matches!(part, "" | "." | ".."))
        || line == 0
        || column.parse::<usize>().ok()? == 0
    {
        return None;
    }
    Some((file, line))
}

/// Clear the previous CI result and return the path for the new run.
/// Nextest resolves its store directory relative to the workspace root,
/// independently of Cargo's target directory.
///
/// # Errors
///
/// Fails if an existing file cannot be removed. A missing file is harmless.
///
/// # See also
///
/// - [`read`]
/// - [`crate::workspace_root`]
/// - [`crate::runner::run`]
pub fn prepare(workspace: &Path) -> Result<PathBuf, String> {
    prepare_profile(workspace, "ci")
}

/// Return a clean evidence path for one of the configured Nextest profiles.
///
/// # Errors
///
/// Reports failure to remove a previous report.
///
/// # See also
///
/// - [`prepare`]
/// - [`read`]
pub fn prepare_profile(workspace: &Path, profile: &str) -> Result<PathBuf, String> {
    // Nextest resolves [store].dir relative to the workspace, independent of
    // Cargo's build output. Keep this in sync with .config/nextest.toml.
    let path = workspace
        .join("target/nextest")
        .join(profile)
        .join("junit.xml");
    match fs::remove_file(&path) {
        Ok(()) => Ok(path),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(path),
        Err(e) => Err(format!("Cannot clear {}: {e}", path.display())),
    }
}

/// Read the primary run after Nextest exits, including when tests failed.
/// Pass the path returned by [`prepare`].
///
/// # Errors
///
/// Reports missing, unreadable or invalid XML and inconsistent counts.
///
/// # See also
///
/// - [`prepare`]
/// - [`parse`]
/// - [`NextestRun`]
pub fn read(path: &Path) -> Result<NextestRun, String> {
    let xml =
        fs::read_to_string(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    parse(&xml).map_err(|e| format!("Invalid Nextest JUnit report: {e}"))
}

/// Borrow a required, nonblank attribute from an XML element.
///
/// # Errors
///
/// Identifies the element and attribute if the value is missing or blank.
///
/// # See also
///
/// - [`Node::attribute`]
/// - [`parse_case`]
/// - [`Counts::validate`]
fn required<'a>(node: Node<'a, '_>, key: &str) -> Result<&'a str, String> {
    node.attribute(key)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("missing {key} on {}", node.tag_name().name()))
}

/// Parse a duration in seconds, including fractional seconds.
///
/// # Errors
///
/// Rejects missing numbers, negative values and non-finite durations.
///
/// # See also
///
/// - [`parse_case`]
/// - [`NextestRun::duration_seconds`]
fn seconds(value: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .ok()
        .filter(|t| t.is_finite() && *t >= 0.0)
        .ok_or_else(|| format!("invalid duration {value}"))
}

/// Validate one test case, update its suite counts and return a record only
/// for a final failure or execution error. Retry elements increase the attempt
/// count without adding more tests.
///
/// # Errors
///
/// Rejects a missing name, invalid duration, multiple final outcomes or
/// retries on a skipped case.
///
/// # See also
///
/// - [`TestOutcome`]
/// - [`TestCase`]
/// - [`Counts::validate`]
/// - [`parse`]
fn parse_case(
    binary: &str,
    case: Node<'_, '_>,
    counts: &mut Counts,
) -> Result<Option<TestCase>, String> {
    let name = required(case, "name")?;
    let duration_seconds = case.attribute("time").map(seconds).transpose()?;
    let mut outcome = None;
    let mut retries = 0;
    let mut site = None;
    for child in case.children().filter(Node::is_element) {
        let status = match child.tag_name().name() {
            "failure" => {
                site = child.attribute("message").and_then(panic_site);
                TestOutcome::Failed
            }
            "error" => TestOutcome::Error,
            "skipped" => TestOutcome::Skipped,
            "flakyFailure" | "flakyError" | "rerunFailure" | "rerunError" => {
                retries += 1;
                continue;
            }
            _ => continue,
        };
        if outcome.replace(status).is_some() {
            return Err(format!("multiple final results for {binary} {name}"));
        }
    }
    let status = outcome.unwrap_or(TestOutcome::Passed);
    match status {
        TestOutcome::Passed => counts.passed += 1,
        TestOutcome::Failed => counts.failures += 1,
        TestOutcome::Error => counts.errors += 1,
        TestOutcome::Skipped if retries > 0 => {
            return Err(format!("skipped test {binary} {name} has retries"));
        }
        TestOutcome::Skipped => counts.skipped += 1,
    }
    Ok(
        matches!(status, TestOutcome::Failed | TestOutcome::Error).then(|| TestCase {
            id: format!("{binary} {name}"),
            status,
            duration_seconds,
            attempts: 1 + retries,
            panic_site: site,
        }),
    )
}

/// Count failures and execution errors independently so a mismatch cannot
/// disappear when reporting their combined total.
#[derive(Default)]
struct Counts {
    passed: usize,
    failures: usize,
    errors: usize,
    skipped: usize,
}

impl Counts {
    /// Merge one validated test binary's counts into the run totals.
    ///
    /// # See also
    ///
    /// - [`Counts::validate`]
    /// - [`Counts::executed`]
    /// - [`parse`]
    fn include(&mut self, suite: &Self) {
        self.passed += suite.passed;
        self.failures += suite.failures;
        self.errors += suite.errors;
        self.skipped += suite.skipped;
    }

    /// Count tests with a final pass, failure or execution error. Skipped tests
    /// never entered the run and do not contribute to its denominator.
    ///
    /// # See also
    ///
    /// - [`NextestRun::total`]
    /// - [`Counts::validate`]
    fn executed(&self) -> usize {
        self.passed + self.failures + self.errors
    }

    /// Compare observed counts with the totals declared by a suite or the root.
    /// The XML test count includes explicitly skipped cases. Validate failure
    /// and error counts independently before combining them for the report.
    ///
    /// # Errors
    ///
    /// Rejects missing required root counts, invalid integers and mismatches with
    /// the observed cases.
    ///
    /// # See also
    ///
    /// - [`Counts::executed`]
    /// - [`Counts::include`]
    /// - [`parse_case`]
    fn validate(&self, node: Node<'_, '_>) -> Result<(), String> {
        for (key, expected) in [
            ("tests", self.executed() + self.skipped),
            ("failures", self.failures),
            ("errors", self.errors),
            ("skipped", self.skipped),
        ] {
            // Nextest always emits the first three counts on the root element.
            if (key == "skipped" || node.has_tag_name("testsuite")) && !node.has_attribute(key) {
                continue;
            }
            let reported = required(node, key)?
                .parse::<usize>()
                .map_err(|_| format!("invalid {key}"))?;
            if reported != expected {
                return Err(format!(
                    "{} reports {reported} {key}, found {expected}",
                    node.tag_name().name()
                ));
            }
        }
        Ok(())
    }
}

/// Read a complete `JUnit` run and validate each suite before combining counts.
/// Sort only the failed cases by their binary and test name.
///
/// # Errors
///
/// Rejects malformed XML, missing metadata, invalid outcomes or inconsistent
/// counts. A valid run with zero tests yields a zero total.
///
/// # See also
///
/// - [`read`]
/// - [`required`]
/// - [`parse_case`]
/// - [`Counts::validate`]
/// - [`NextestRun`]
pub(super) fn parse(xml: &str) -> Result<NextestRun, String> {
    let doc = Document::parse(xml).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    if !root.has_tag_name("testsuites") {
        return Err("expected testsuites".into());
    }

    let mut tests = Vec::new();
    let mut counts = Counts::default();
    for suite in root.children().filter(|n| n.has_tag_name("testsuite")) {
        let binary = required(suite, "name")?;
        let mut suite_counts = Counts::default();
        for case in suite.children().filter(|n| n.has_tag_name("testcase")) {
            if let Some(failure) = parse_case(binary, case, &mut suite_counts)? {
                tests.push(failure);
            }
        }
        suite_counts.validate(suite)?;
        counts.include(&suite_counts);
    }

    counts.validate(root)?;
    tests.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(NextestRun {
        run_id: required(root, "uuid")?.into(),
        timestamp: required(root, "timestamp")?.into(),
        duration_seconds: seconds(required(root, "time")?)?,
        passed: counts.passed,
        total: counts.executed(),
        failed: counts.failures + counts.errors,
        reported_skipped: counts.skipped,
        tests,
    })
}

#[cfg(test)]
mod tests {
    use super::{panic_site, parse, prepare, read};
    use crate::test_support::in_temp_dir;
    use std::fs;

    /// Accept both panic header formats and omit machine-specific or ambiguous paths.
    ///
    /// # See also
    ///
    /// - [`panic_site`]
    /// - [`crate::insight::test_results`]
    #[test]
    fn panic_headers_require_relative_rust_locations() {
        for header in [
            r"thread 'test' (123) panicked at src\main.rs:50:5",
            "thread 'test' panicked at src/main.rs:50:5:\nassertion failed",
        ] {
            assert_eq!(panic_site(header), Some(("src/main.rs".into(), 50)));
        }
        for path in [
            "/lib.rs:1:1",
            "C:/lib.rs:1:1",
            "../lib.rs:1:1",
            "lib.rs:0:5",
            "unknown",
        ] {
            assert_eq!(
                panic_site(&format!("thread 'test' panicked at {path}")),
                None
            );
        }
    }

    const MIXED: &str = r#"
        <testsuites uuid="c53ddc80-b614-4ebf-9346-fbb0fb2290f9"
                    timestamp="2026-01-01T12:00:00Z" time="0.043"
                    tests="5" failures="1" errors="1">
            <testsuite name="lib">
                <testcase name="tests::normal" time="0.002"/>
                <testcase name="tests::retry" time="0.003"><flakyFailure/></testcase>
                <testcase name="tests::ignored"><skipped/></testcase>
            </testsuite>
            <testsuite name="bin">
                <testcase name="tests::normal" time="0.004"><failure/><rerunFailure/></testcase>
                <testcase name="tests::&quot;crash&quot;" time="0.001"><error/></testcase>
            </testsuite>
        </testsuites>"#;

    /// Verify that only failures survive aggregation across binaries, skips and retries.
    ///
    /// # See also
    ///
    /// - [`parse`]
    /// - [`super::Counts::include`]
    /// - [`super::NextestRun`]
    #[test]
    fn counts_final_results_across_binaries() {
        let run = parse(MIXED).unwrap();
        assert_eq!((run.passed, run.failed, run.reported_skipped), (2, 2, 1));
        assert_eq!(run.run_id, "c53ddc80-b614-4ebf-9346-fbb0fb2290f9");
        assert_eq!(run.total, 4);
        assert_eq!(run.tests.len(), 2);
        assert_eq!(run.tests[0].id, "bin tests::\"crash\"");
        assert_eq!(run.tests[1].id, "bin tests::normal");
        assert_eq!(run.tests[1].attempts, 2);
    }

    /// Reject truncated XML, missing run identifiers and mismatched aggregate counts.
    ///
    /// # See also
    ///
    /// - [`parse`]
    /// - [`super::required`]
    /// - [`super::Counts::validate`]
    #[test]
    fn rejects_partial_or_inconsistent_evidence() {
        assert!(parse("<testsuites>").is_err());
        assert!(parse(&MIXED.replace("uuid=", "other=")).is_err());
        assert!(parse(&MIXED.replace("tests=\"5\"", "tests=\"6\"")).is_err());
        assert!(parse(&MIXED.replace("failures=\"1\"", "failures=\"0\"")).is_err());
    }

    /// Ensure contradictory final states identify the offending test.
    ///
    /// # See also
    ///
    /// - [`super::parse_case`]
    /// - [`super::TestOutcome`]
    #[test]
    fn rejects_multiple_final_outcomes_and_skipped_retries() {
        for conflict in [
            "<failure/><skipped/>",
            "<skipped/><skipped/>",
            "<skipped/><flakyError/>",
        ] {
            let xml = MIXED.replace("<skipped/>", conflict);
            assert!(parse(&xml).unwrap_err().contains("lib tests::ignored"));
        }
    }

    /// Catch interchanged error and failure counts even when their sum is unchanged.
    ///
    /// # See also
    ///
    /// - [`super::Counts::validate`]
    /// - [`super::TestOutcome`]
    #[test]
    fn rejects_failure_and_error_counts_that_only_match_in_aggregate() {
        let xml = MIXED.replace("failures=\"1\" errors=\"1\"", "failures=\"2\" errors=\"0\"");
        assert!(parse(&xml).unwrap_err().contains("failures"));
    }

    /// Exercise inconsistent suite counts, invalid values and integer overflow.
    ///
    /// # See also
    ///
    /// - [`super::Counts::validate`]
    /// - [`parse`]
    #[test]
    fn validates_optional_suite_totals_and_required_root_counts() {
        let suite = MIXED.replace("name=\"lib\"", "name=\"lib\" tests=\"2\"");
        assert!(parse(&suite).unwrap_err().contains("testsuite reports"));
        for invalid in ["", "-1", "1.0", "18446744073709551616"] {
            assert!(parse(&MIXED.replace("tests=\"5\"", &format!("tests=\"{invalid}\""))).is_err());
        }
    }

    /// Keep the JSON status stable across assertion failures and execution errors.
    ///
    /// # See also
    ///
    /// - [`super::TestOutcome::label`]
    /// - [`super::TestCase`]
    /// - [`serde_json::to_value`]
    #[test]
    fn both_failure_kinds_share_the_failed_json_status() {
        let run = parse(MIXED).unwrap();
        let statuses: Vec<_> = run.tests.iter().map(|test| test.status).collect();
        assert_eq!(
            serde_json::to_value(statuses).unwrap(),
            serde_json::json!(["FAILED", "FAILED"])
        );
    }

    /// Use the singular noun for a single executed test, regardless of its outcome.
    ///
    /// # See also
    ///
    /// - [`parse`]
    /// - [`super::NextestRun::summary`]
    #[test]
    fn single_test_summary_uses_the_singular() {
        let xml = r#"<testsuites uuid="single" timestamp="2026-01-01T12:00:00Z"
            time="0.01" tests="1" failures="0" errors="0">
            <testsuite name="sample"><testcase name="greeting"/></testsuite></testsuites>"#;
        assert_eq!(parse(xml).unwrap().summary(), "1 of 1 test passed");
    }

    /// Distinguish valid empty evidence from unavailable test results.
    ///
    /// # See also
    ///
    /// - [`parse`]
    /// - [`super::NextestRun::total`]
    #[test]
    fn empty_run_has_zero_counts() {
        let run = parse(
            r#"<testsuites uuid="run-0" timestamp="2026-01-01T12:00:00Z"
            time="0" tests="0" failures="0" errors="0"/>"#,
        )
        .unwrap();
        assert_eq!((run.passed, run.failed, run.reported_skipped), (0, 0, 0));
        assert_eq!(run.total, 0);
        assert!(run.tests.is_empty());
    }

    /// Reject malformed times even on passing cases omitted from the report.
    ///
    /// # See also
    ///
    /// - [`super::seconds`]
    /// - [`super::parse_case`]
    /// - [`parse`]
    #[test]
    fn rejects_invalid_run_and_case_durations() {
        for invalid in ["", "-1", "NaN", "inf", "bad"] {
            assert!(parse(&MIXED.replace("0.043", invalid)).is_err());
            assert!(parse(&MIXED.replace("0.002", invalid)).is_err());
        }
    }

    /// Ensure a failed build cannot reuse old results or affect a separate target directory.
    ///
    /// # See also
    ///
    /// - [`prepare`]
    /// - [`read`]
    /// - [`in_temp_dir`]
    #[test]
    fn preparation_clears_stale_results_before_a_failed_build() {
        in_temp_dir("junit", |root| {
            let file = root.join("target/nextest/ci/junit.xml");
            let other = root.join("custom target/nextest/ci/junit.xml");
            fs::create_dir_all(other.parent().unwrap()).unwrap();
            fs::write(&other, "separate Cargo output").unwrap();
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, MIXED).unwrap();
            assert!(read(&file).is_ok());
            let fresh = prepare(root).unwrap();
            assert_eq!(fresh, file);
            assert!(read(&fresh).is_err());
            assert_eq!(fs::read_to_string(other).unwrap(), "separate Cargo output");
            assert_eq!(prepare(root).unwrap(), file);
        });
    }
}
