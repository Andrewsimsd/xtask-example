//! Execute a [`Task`] and translate process results into CI evidence.
//!
//! [`run`] routes individual checks through [`run_cargo`]. The [`ci`] pipeline
//! uses [`run_for_report`] to capture diagnostics, reads [`nextest::read`]
//! before coverage, then publishes the [`Report`].

use std::env;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Instant;

use crate::cli::{self, CHECKS, Task};
use crate::evidence::{Coverage, Evidence};
use crate::metadata::BuildInfo;
use crate::report::{CheckResult, Report};
use crate::{TaskResult, annotations, artifacts, insight, nextest, workspace_root};

/// A Cargo package installed by `setup`, optionally at a pinned version.
pub struct Tool {
    /// Cargo package providing the subcommand.
    pub name: &'static str,
    version: Option<&'static str>,
}

/// Tooling requirements needed for local development and CI.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "cargo-nextest",
        version: None,
    },
    Tool {
        name: "cargo-llvm-cov",
        version: None,
    },
    Tool {
        name: "cargo-deny",
        version: None,
    },
    Tool {
        name: "cargo-audit",
        version: None,
    },
];

/// Execute a validated command, including setup, help and report cleanup.
/// A standalone check uses the unmodified arguments from the CLI.
///
/// # Errors
///
/// Returns a diagnostic if an invoked command fails or if report generation
/// or cleanup fails.
///
/// # See also
///
/// - [`Task`]
/// - [`cli::parse`]
/// - [`run_cargo`]
/// - [`setup`]
/// - [`ci`]
/// - [`artifacts::clean`]
/// - [`insight::write`]
pub fn run(task: Task<'_>) -> TaskResult {
    match task {
        Task::Help => {
            cli::print_help();
            Ok(())
        }
        Task::Setup => setup(),
        Task::Ci => ci(),
        Task::Insight(kind, input) => insight::write(kind, input, io::stdout().lock()),
        Task::Annotations(input, output, pr) => annotations::render(input, output, pr),
        Task::Comparison(path) => annotations::comparison(path),
        Task::TestResults(input) => insight::test_results(input, io::stdout().lock()),
        Task::Clean => {
            let dir = artifacts::directory();
            let count = artifacts::clean(&dir)
                .map_err(|e| format!("Cannot clean {}: {e}", dir.display()))?;
            println!("Removed {count} CI report file(s) from {}", dir.display());
            Ok(())
        }
        Task::Check(check) => {
            let status = run_cargo(check.args)?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("cargo {} failed: {status}", check.args.join(" ")))
            }
        }
    }
}

/// Build a command for the workspace root, using Cargo's own `CARGO` path
/// when available. The caller decides how to run it and capture its output.
///
/// # See also
///
/// - [`Command`]
/// - [`workspace_root`]
/// - [`run_cargo`]
/// - [`run_for_report`]
/// - [`BuildInfo::collect`]
pub fn cargo(args: &[&str]) -> Command {
    let mut command = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.args(args).current_dir(workspace_root());
    command
}

/// Run Cargo with inherited streams and return its exit status to the caller.
/// A nonzero status is available for task-specific diagnostics.
///
/// # Errors
///
/// Returns an error if Cargo cannot start or the process cannot be waited on.
///
/// # See also
///
/// - [`cargo`]
/// - [`ExitStatus`]
/// - [`setup`]
/// - [`run`]
fn run_cargo(args: &[&str]) -> Result<ExitStatus, String> {
    println!("> cargo {}", args.join(" "));
    cargo(args)
        .status()
        .map_err(|e| format!("Cannot run cargo: {e}"))
}

/// Copy stderr byte for byte and retain the first Cargo or compiler error line.
/// Only the report diagnostic uses lossy UTF-8 conversion. An empty stream or
/// one without an error yields `None`.
///
/// # Errors
///
/// Propagates a read error or an inability to forward all bytes to the writer.
///
/// # See also
///
/// - [`BufRead::read_until`]
/// - [`Write::write_all`]
/// - [`run_for_report`]
fn forward_stderr(mut input: impl BufRead, mut output: impl Write) -> io::Result<Option<String>> {
    let mut diagnostic = None;
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? != 0 {
        output.write_all(&line)?;
        let trimmed = line.trim_ascii();
        if diagnostic.is_none()
            && (trimmed.starts_with(b"error:") || trimmed.starts_with(b"error["))
        {
            diagnostic = Some(String::from_utf8_lossy(trimmed).into_owned());
        }
        line.clear();
    }
    Ok(diagnostic)
}

/// Run one CI command, retaining its exit status and first diagnostic.
/// Nextest and coverage show failures while keeping passing cases out of CI logs.
/// The child is waited on even if forwarding stderr fails.
///
/// # Errors
///
/// Returns an I/O error if the command cannot start, stream stderr or finish.
///
/// # See also
///
/// - [`cargo`]
/// - [`forward_stderr`]
/// - [`CheckResult::new`]
/// - [`ci`]
fn run_for_report(args: &[&str]) -> io::Result<(ExitStatus, Option<String>)> {
    println!("> cargo {}", args.join(" "));
    let mut command = cargo(args);
    if matches!(args, ["nextest", ..] | ["llvm-cov", "nextest", ..]) {
        command
            .env("NEXTEST_STATUS_LEVEL", "fail")
            .env("NEXTEST_FINAL_STATUS_LEVEL", "fail");
    }
    let mut child = command.stderr(Stdio::piped()).spawn()?;
    let diagnostic = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("Cargo stderr was not piped"))
        .and_then(|stderr| forward_stderr(BufReader::new(stderr), io::stderr().lock()));
    // The pipe has closed. Reap the child even if reading or forwarding failed.
    let status = child.wait()?;
    Ok((status, diagnostic?))
}

/// Install each configured Cargo extension with its locked dependencies.
/// An optional version on a tool pins the requested release.
///
/// # Errors
///
/// Stops on the first launch error or unsuccessful installation.
///
/// # See also
///
/// - [`Tool`]
/// - [`TOOLS`]
/// - [`run_cargo`]
fn setup() -> TaskResult {
    for tool in TOOLS {
        let mut args = vec!["install", tool.name, "--locked"];
        if let Some(version) = tool.version {
            args.extend(["--version", version]);
        }

        let status = run_cargo(&args)?;
        if !status.success() {
            return Err(format!("Failed to install {} ({status})", tool.name));
        }
    }
    Ok(())
}

/// Run all checks in order and save a report even when individual checks fail.
/// Read the primary Nextest results before the coverage invocation can run
/// the same tests again.
///
/// # Errors
///
/// Returns an error if any check fails, Nextest evidence is unavailable or
/// report publication fails.
///
/// # See also
///
/// - [`CHECKS`]
/// - [`BuildInfo::collect`]
/// - [`run_for_report`]
/// - [`nextest::prepare`]
/// - [`nextest::read`]
/// - [`CheckResult::record_nextest`]
/// - [`Report::write`]
fn ci() -> TaskResult {
    let start = Instant::now();
    let build = BuildInfo::collect();
    let clean = build.dirty == Some(false);
    let mut evidence = Evidence::default();
    let mut checks = Vec::new();
    let mut tests = None;

    for &configured in CHECKS {
        let name = configured.name;
        println!("\n=== Running {name} ===");
        let args = configured.ci_args();
        let junit = configured
            .reports_tests()
            .then(|| nextest::prepare(workspace_root()));
        let coverage = (name == "llvm-cov").then(|| Coverage::prepare(&build));
        let started = Instant::now();
        let mut check = match name {
            "audit" | "deny" | "clippy" => evidence.analyze(name, &args, clean),
            _ => CheckResult::new(name, &args, run_for_report(&args), started.elapsed()),
        };

        // Read the primary run immediately. Coverage runs Nextest a second time.
        if let Some(path) = junit {
            tests = check.record_nextest(path.and_then(|path| nextest::read(&path)));
            if let Some(run) = &tests {
                evidence.record_sites(run, clean);
            }
        }
        if let Some(coverage) = coverage {
            evidence.coverage =
                check.record_nextest(coverage.and_then(|outputs| outputs.verify(tests.as_ref())));
        }

        if let Some(error) = check.error() {
            eprintln!("FAIL {name}: {error}");
        } else {
            println!("PASS {name}");
        }
        checks.push(check);
    }

    let mut report = Report::new(build, checks, tests, start.elapsed());
    report.evidence = evidence;
    println!("\n=== CI Summary ===");
    println!(
        "Checks: {} passed, {} failed",
        report.passed.len(),
        report.failed.len()
    );
    if let Some(run) = &report.nextest {
        println!("Nextest: {} (run {})", run.summary(), run.run_id);
    } else {
        println!("Nextest results unavailable");
    }
    report.write()?;

    if report.failed.is_empty() {
        Ok(())
    } else {
        Err(format!("Failed checks: {}", report.failed.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::forward_stderr;
    use std::io;

    /// Verify that CRLF, invalid bytes and unterminated output survive forwarding.
    ///
    /// # See also
    ///
    /// - [`forward_stderr`]
    /// - [`std::io::Write`]
    #[test]
    fn forwards_all_bytes_and_captures_only_the_first_diagnostic() {
        let input = b"error_count = 1\r\n  error[E0308]: bad type\r\nerror: aborted\npartial \xff";
        let mut output = Vec::new();
        let diagnostic = forward_stderr(&input[..], &mut output).unwrap();
        assert_eq!(output, input);
        assert_eq!(diagnostic.as_deref(), Some("error[E0308]: bad type"));
    }

    /// Verify that a malformed filename affects only the decoded diagnostic.
    ///
    /// # See also
    ///
    /// - [`forward_stderr`]
    /// - [`String::from_utf8_lossy`]
    #[test]
    fn decodes_invalid_bytes_only_for_the_report() {
        let input = b"error: filename \xff";
        let mut output = Vec::new();
        let diagnostic = forward_stderr(&input[..], &mut output).unwrap();
        assert_eq!(output, input);
        assert_eq!(diagnostic.as_deref(), Some("error: filename \u{fffd}"));
    }

    /// Exclude warnings and unrelated error counters from the saved diagnostic.
    ///
    /// # See also
    ///
    /// - [`forward_stderr`]
    /// - [`std::io::sink`]
    #[test]
    fn unrelated_output_does_not_create_a_diagnostic() {
        let input = b"warning: contains error: text\nerrors: 0\n";
        assert_eq!(forward_stderr(&input[..], io::sink()).unwrap(), None);
    }

    /// Verify that a full destination propagates a write error.
    ///
    /// # See also
    ///
    /// - [`forward_stderr`]
    /// - [`std::io::ErrorKind::WriteZero`]
    #[test]
    fn returns_an_error_when_output_cannot_be_written() {
        let error = forward_stderr(&b"line"[..], &mut [][..]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
    }
}
