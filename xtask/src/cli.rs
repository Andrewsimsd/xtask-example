//! Resolve project commands without starting subprocesses.
//!
//! [`CHECKS`] defines the accepted names, help order and CI execution order.
//! [`parse`] returns a [`Task`] for [`crate::runner::run`] to execute.

use std::path::Path;

/// A validated invocation, ready to execute without looking up names again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task<'a> {
    Help,
    Setup,
    Ci,
    Clean,
    /// Convert saved results to one Code Insights request body.
    Insight(InsightKind, &'a Path),
    /// Read complete Nextest evidence for the local annotation generator.
    TestResults(&'a Path),
    /// Render one CI or comparison artifact in a fresh output directory.
    Annotations(&'a Path, &'a Path, Option<(&'a str, &'a str)>),
    /// Assemble the two scans prepared by the local collection script.
    Comparison(&'a Path),
    Check(Check),
}

/// The verdict to extract from a Nextest XML file or saved CI report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsightKind {
    Nextest,
    Audit,
    Deny,
    Clippy,
    Build,
}

const INSIGHT_USAGE: &str = "Usage: cargo xtask insight [nextest|audit|deny|clippy|build] <input>";

/// A Cargo subcommand and its standalone arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Check {
    /// Short name used by the CLI and reports.
    pub name: &'static str,
    /// One-line explanation shown by [`print_help`].
    description: &'static str,
    /// Cargo arguments, including the subcommand.
    pub args: &'static [&'static str],
}

impl Check {
    /// Register a check's name, help text and arguments passed to Cargo.
    /// The first argument names the Cargo subcommand.
    ///
    /// # See also
    ///
    /// - [`CHECKS`]
    /// - [`Check::ci_args`]
    const fn new(
        name: &'static str,
        description: &'static str,
        args: &'static [&'static str],
    ) -> Self {
        Self {
            name,
            description,
            args,
        }
    }

    /// Identify the primary Nextest invocation that supplies CI test counts.
    /// Coverage runs the tests again and contributes a separate check outcome.
    ///
    /// # See also
    ///
    /// - [`Check::ci_args`]
    /// - [`crate::nextest::read`]
    pub fn reports_tests(self) -> bool {
        self.name == "nextest"
    }

    /// Collect machine-readable diagnostics and independent test reports in CI.
    /// Clippy warnings are enforced after collecting all compiler messages.
    ///
    /// # See also
    ///
    /// - [`Check::reports_tests`]
    /// - [`Check::args`]
    /// - [`crate::runner::run`]
    pub fn ci_args(self) -> Vec<&'static str> {
        match self.name {
            "audit" => vec!["audit", "--json"],
            "deny" => vec!["deny", "--format", "json", "check", "all", "--show-stats"],
            "clippy" => vec![
                "clippy",
                "--workspace",
                "--message-format=json",
                "--",
                "-W",
                "clippy::pedantic",
            ],
            "nextest" => vec!["nextest", "run", "--workspace", "--profile", "ci"],
            "llvm-cov" => vec![
                "llvm-cov",
                "nextest",
                "--workspace",
                "--profile",
                "coverage",
                "--ignore-run-fail",
                "--html",
            ],
            _ => self.args.to_vec(),
        }
    }
}

/// Available checks in execution order, also used for help and validation.
pub const CHECKS: &[Check] = &[
    Check::new(
        "audit",
        "Scan Cargo.lock for known vulnerabilities",
        &["audit"],
    ),
    Check::new(
        "deny",
        "Check advisories, bans, licenses and sources",
        &["deny", "check", "all", "--show-stats"],
    ),
    Check::new(
        "check",
        "Type-check the project in release mode",
        &["check", "--release"],
    ),
    Check::new(
        "clippy",
        "Run pedantic lints and treat warnings as errors",
        &[
            "clippy",
            "--workspace",
            "--",
            "-W",
            "clippy::pedantic",
            "-D",
            "warnings",
        ],
    ),
    Check::new(
        "nextest",
        "Run workspace tests with Nextest",
        &["nextest", "run", "--workspace"],
    ),
    Check::new(
        "llvm-cov",
        "Run tests and generate HTML coverage",
        &["llvm-cov", "nextest", "--workspace", "--html"],
    ),
];

/// Resolve arguments after the program name into a validated task.
/// An empty argument list requests help. Bare check names and `run <name>`
/// select the same check.
///
/// # Errors
///
/// Rejects unknown names, missing check names or insight paths, and extra arguments.
///
/// # See also
///
/// - [`Task`]
/// - [`CHECKS`]
/// - [`Task::Insight`]
/// - [`print_help`]
/// - [`crate::runner::run`]
pub fn parse<'a>(args: &[&'a str]) -> Result<Task<'a>, String> {
    match args {
        [] | ["help" | "--help" | "-h"] => Ok(Task::Help),
        ["setup"] => Ok(Task::Setup),
        ["ci"] => Ok(Task::Ci),
        ["clean"] => Ok(Task::Clean),
        ["annotations", input, output] if !input.is_empty() && !output.is_empty() => Ok(
            Task::Annotations(Path::new(*input), Path::new(*output), None),
        ),
        ["annotations", input, output, "--pr", source, target]
            if !input.is_empty() && !output.is_empty() =>
        {
            Ok(Task::Annotations(
                Path::new(*input),
                Path::new(*output),
                Some((source, target)),
            ))
        }
        ["comparison", path] if !path.is_empty() => Ok(Task::Comparison(Path::new(*path))),
        ["test-results", input] if !input.is_empty() => Ok(Task::TestResults(Path::new(*input))),
        ["test-results", ..] => Err("Usage: cargo xtask test-results <junit.xml>".into()),
        ["insight", input] if !input.is_empty() => {
            Ok(Task::Insight(InsightKind::Nextest, Path::new(*input)))
        }
        ["insight", kind, input] if !input.is_empty() => {
            let kind = match *kind {
                "nextest" => InsightKind::Nextest,
                "audit" => InsightKind::Audit,
                "deny" => InsightKind::Deny,
                "clippy" => InsightKind::Clippy,
                "build" => InsightKind::Build,
                _ => return Err(format!("Unknown insight kind: {kind}. {INSIGHT_USAGE}")),
            };
            Ok(Task::Insight(kind, Path::new(*input)))
        }
        ["insight", ..] => Err(INSIGHT_USAGE.into()),
        ["run"] => {
            Err("Missing check name. Use cargo xtask run <name>. See cargo xtask help".into())
        }
        ["run", name] | [name] => CHECKS
            .iter()
            .find(|check| check.name == *name)
            .copied()
            .map(Task::Check)
            .ok_or_else(|| format!("Unknown task or check: {name}. See cargo xtask help")),
        _ => Err("Invalid arguments. See cargo xtask help".into()),
    }
}

/// Print the command syntax and configured checks in execution order.
///
/// # Panics
///
/// Panics if standard output cannot be written.
///
/// # See also
///
/// - [`CHECKS`]
/// - [`parse`]
/// - [`Task::Help`]
pub fn print_help() {
    println!("Project automation\n");
    println!("Usage: cargo xtask <command>\n");
    println!("Commands:");
    println!("  setup     Install the Cargo extensions used by CI");
    println!("  ci        Run all checks and save text and JSON reports in artifacts/");
    println!("  clean     Remove only CI report files from artifacts/");
    println!("  insight   Convert Nextest XML or a CI report to Code Insights JSON on stdout");
    println!(
        "  annotations <input> <output> [--pr SOURCE_SHA TARGET_SHA]   Render offline reports"
    );
    println!("  comparison <directory>         Validate the paired scans from collect.sh");
    println!("  test-results <junit.xml>   Print validated Nextest totals and failures as JSON");
    println!("  help      Display this message");
    println!("\n{INSIGHT_USAGE} (default kind: nextest)");
    println!("\nIndividual checks (cargo xtask [run] <name>):");
    for check in CHECKS {
        println!("  {:<9} {}", check.name, check.description);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verify that an empty invocation and each supported alias request help.
    ///
    /// # See also
    ///
    /// - [`parse`]
    /// - [`Task::Help`]
    #[test]
    fn no_arguments_and_all_help_aliases_show_help() {
        assert_eq!(parse(&[]), Ok(Task::Help));
        for alias in ["help", "-h", "--help"] {
            assert_eq!(parse(&[alias]), Ok(Task::Help));
        }
    }

    /// Verify both invocation forms for checks and reject prefixed management commands.
    ///
    /// # See also
    ///
    /// - [`parse`]
    /// - [`CHECKS`]
    /// - [`Task::Check`]
    #[test]
    fn only_checks_accept_the_run_prefix() {
        for (name, task) in [
            ("setup", Task::Setup),
            ("ci", Task::Ci),
            ("clean", Task::Clean),
        ] {
            assert_eq!(parse(&[name]), Ok(task));
            assert!(parse(&["run", name]).is_err());
        }
        for &check in CHECKS {
            assert_eq!(parse(&[check.name]), Ok(Task::Check(check)));
            assert_eq!(parse(&["run", check.name]), Ok(Task::Check(check)));
        }
    }

    /// Resolve each conversion kind and preserve the one-path Nextest shortcut.
    ///
    /// # See also
    ///
    /// - [`Task::Insight`]
    /// - [`parse`]
    #[test]
    fn insight_accepts_a_path_but_is_not_a_check() {
        let input = "test results";
        for (name, kind) in [
            ("nextest", InsightKind::Nextest),
            ("audit", InsightKind::Audit),
            ("deny", InsightKind::Deny),
            ("clippy", InsightKind::Clippy),
            ("build", InsightKind::Build),
        ] {
            assert_eq!(
                parse(&["insight", name, input]),
                Ok(Task::Insight(kind, Path::new(input)))
            );
        }
        assert_eq!(
            parse(&["insight", input]),
            parse(&["insight", "nextest", input])
        );
        assert!(parse(&["insight"]).is_err());
        assert!(parse(&["insight", ""]).is_err());
        assert!(parse(&["insight", "input", "extra"]).is_err());
        assert!(parse(&["insight", "audit", ""]).is_err());
        assert!(parse(&["insight", "audit", input, "extra"]).is_err());
        assert!(parse(&["run", "insight"]).is_err());
        assert_eq!(
            parse(&["test-results", input]),
            Ok(Task::TestResults(Path::new(input)))
        );
        assert!(parse(&["test-results"]).is_err());
    }

    /// Ensure malformed invocations direct the caller to the help command.
    ///
    /// # See also
    ///
    /// - [`parse`]
    /// - [`print_help`]
    #[test]
    fn missing_names_unknown_checks_and_extra_arguments_are_rejected() {
        for args in [
            &["run"][..],
            &["unknown"],
            &["run", ""],
            &["ci", "extra"],
            &["run", "nextest", "--release"],
        ] {
            assert!(parse(args).unwrap_err().contains("cargo xtask help"));
        }
    }

    /// Keep individual commands strict and isolate machine output to CI.
    ///
    /// # See also
    ///
    /// - [`Check::ci_args`]
    /// - [`Check::reports_tests`]
    /// - [`parse`]
    #[test]
    fn only_ci_requests_machine_readable_results() {
        let Task::Check(primary) = parse(&["nextest"]).unwrap() else {
            panic!("nextest must be a standalone check")
        };
        assert_eq!(primary.args, ["nextest", "run", "--workspace"]);
        assert_eq!(
            primary.ci_args(),
            ["nextest", "run", "--workspace", "--profile", "ci"]
        );
        for &check in CHECKS {
            let args = check.ci_args();
            assert_eq!(check.reports_tests(), check == primary);
            match check.name {
                "audit" => assert!(args.contains(&"--json")),
                "deny" => assert!(args.contains(&"--format")),
                "clippy" => {
                    assert!(args.contains(&"--message-format=json"));
                    assert!(check.args.contains(&"-D"));
                    assert!(!args.contains(&"-D"));
                }
                "llvm-cov" => assert!(args.contains(&"coverage")),
                "nextest" => assert!(!check.args.contains(&"--profile")),
                _ => assert_eq!(args, check.args),
            }
        }
    }
}
