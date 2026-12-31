//! Exercise the installed command syntax at the binary boundary.
//!
//! [`Command`] runs only help and invalid invocations, avoiding external
//! validation tools and writes to the report directory.

use std::process::Command;

/// Check that help lists each command with a description on stdout in CLI order.
///
/// # See also
///
/// - [`Command::output`]
/// - [`std::process::Output`]
/// - [`invalid_commands_exit_with_an_actionable_diagnostic`]
#[test]
fn help_lists_available_tasks_on_stdout() {
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("Usage: cargo xtask"));
    assert!(help.contains("insight [nextest|audit|deny|clippy|build] <input>"));
    let commands: Vec<_> = help
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .map(|line| {
            let (name, description) = line.split_once(' ').expect("missing help text");
            assert!(
                !description.trim().is_empty(),
                "missing description for {name}"
            );
            name
        })
        .collect();
    assert_eq!(
        commands,
        [
            "setup",
            "ci",
            "clean",
            "insight",
            "annotations",
            "comparison",
            "test-results",
            "help",
            "audit",
            "deny",
            "check",
            "clippy",
            "nextest",
            "llvm-cov"
        ]
    );
    assert_eq!(output.stderr, b"");
}

/// Ensure incomplete and unknown commands report errors on stderr and exit with code 1.
///
/// # See also
///
/// - [`Command::output`]
/// - [`std::process::ExitStatus::code`]
/// - [`help_lists_available_tasks_on_stdout`]
#[test]
fn invalid_commands_exit_with_an_actionable_diagnostic() {
    for arg in ["run", "not-a-check"] {
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg(arg)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stdout, b"");
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("cargo xtask help")
        );
    }
}
