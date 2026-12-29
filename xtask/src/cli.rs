//! Resolve project commands without starting subprocesses.
//!
//! [`CHECKS`] defines the accepted names, help order and CI execution order.
//! [`parse`] returns a [`Task`] for [`crate::runner::run`] to execute.

/// A validated invocation, ready to execute without looking up names again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Help,
    Setup,
    Ci,
    Clean,
    Check(Check),
}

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

    /// Build the CI argument list, selecting the reporting profile for Nextest
    /// while leaving standalone arguments unchanged.
    ///
    /// # See also
    ///
    /// - [`Check::reports_tests`]
    /// - [`Check::args`]
    /// - [`crate::runner::run`]
    pub fn ci_args(self) -> Vec<&'static str> {
        let mut args = self.args.to_vec();
        if self.reports_tests() {
            args.extend(["--profile", "ci"]);
        }
        args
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
/// Rejects unknown names, a missing check after `run`, and extra arguments.
///
/// # See also
///
/// - [`Task`]
/// - [`CHECKS`]
/// - [`print_help`]
/// - [`crate::runner::run`]
pub fn parse(args: &[&str]) -> Result<Task, String> {
    match args {
        [] | ["help" | "--help" | "-h"] => Ok(Task::Help),
        ["setup"] => Ok(Task::Setup),
        ["ci"] => Ok(Task::Ci),
        ["clean"] => Ok(Task::Clean),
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
    println!("  help      Display this message");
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

    /// Check that selecting the CI profile leaves standalone and coverage arguments intact.
    ///
    /// # See also
    ///
    /// - [`Check::ci_args`]
    /// - [`Check::reports_tests`]
    /// - [`parse`]
    #[test]
    fn only_the_primary_ci_run_selects_the_reporting_profile() {
        let Task::Check(primary) = parse(&["nextest"]).unwrap() else {
            panic!("nextest must be a standalone check")
        };
        assert_eq!(primary.args, ["nextest", "run", "--workspace"]);
        assert_eq!(
            primary.ci_args(),
            ["nextest", "run", "--workspace", "--profile", "ci"]
        );
        for &check in CHECKS.iter().filter(|&&c| c != primary) {
            assert_eq!(check.ci_args(), check.args);
        }
    }
}
