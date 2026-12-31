//! Run project checks and save CI reports with `cargo xtask`.
//!
//! # Navigation
//!
//! 1. [`cli::parse`] turns command-line arguments into a [`cli::Task`].
//! 2. [`runner::run`] dispatches the task. For [`cli::Task::Ci`], it collects
//!    [`metadata::BuildInfo`] and executes [`cli::CHECKS`] in order.
//! 3. [`nextest::read`] verifies the primary run and retains only failed cases.
//! 4. [`report::Report::write`] saves text and JSON via [`artifacts::write_pair`].
//!    [`artifacts::clean`] removes the saved reports on request.
//!    [`evidence::Evidence`] makes the saved JSON sufficient for offline annotations.
//!
//! To convert existing Nextest or CI results without running checks, follow
//! [`cli::Task::Insight`] to [`insight::write`].

mod annotations;
mod artifacts;
mod cli;
mod evidence;
mod insight;
mod metadata;
mod nextest;
mod report;
mod runner;
#[cfg(test)]
mod test_support;

use std::env;
use std::path::Path;
use std::process::ExitCode;

type TaskResult = Result<(), String>;

/// Validate command-line arguments and translate the task result to a shell exit code.
/// Invalid Unicode, unknown commands and failed tasks all produce a diagnostic on stderr.
///
/// # See also
///
/// - [`cli::parse`]
/// - [`runner::run`]
/// - [`ExitCode`]
fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let args = args
        .iter()
        .map(|arg| {
            arg.to_str()
                .ok_or_else(|| "Arguments must be valid Unicode".to_owned())
        })
        .collect::<Result<Vec<_>, _>>();
    match args
        .and_then(|args| cli::parse(&args))
        .and_then(runner::run)
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ERROR: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Locate the project above the nested xtask manifest, independently of the
/// caller's current directory.
///
/// # Panics
///
/// Panics if the xtask manifest directory has no parent. The nested package
/// layout guarantees a parent for builds from this repository.
///
/// # See also
///
/// - [`runner::cargo`]
/// - [`artifacts::directory`]
/// - [`nextest::prepare`]
fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("Unable to locate workspace root")
}
