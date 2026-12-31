//! Capture the state of the project and toolchain at the start of CI.
//!
//! [`BuildInfo::collect`] combines Git observations, Cargo workspace packages
//! and tool versions. [`crate::report::Report`] includes these in both formats.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::runner::{TOOLS, cargo};
use crate::workspace_root;

#[derive(Deserialize)]
struct Workspace {
    packages: Vec<Package>,
    target_directory: PathBuf,
}

/// One package in the checked Cargo workspace.
#[derive(Deserialize, Serialize)]
pub struct Package {
    /// Cargo package name.
    pub name: String,
    /// Version in the package manifest.
    pub version: String,
}

/// Run a read-only command at the project root and trim its standard output.
/// Return `None` on launch failure or nonzero exit. An empty successful output
/// is significant for a clean Git working tree.
///
/// # See also
///
/// - [`Command::output`]
/// - [`workspace_root`]
/// - [`git`]
/// - [`BuildInfo::collect`]
fn probe(command: &mut Command) -> Option<String> {
    let output = command.current_dir(workspace_root()).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Run a Git metadata query, returning `None` when Git or a revision is unavailable.
///
/// # See also
///
/// - [`probe`]
/// - [`BuildInfo::collect`]
fn git(args: &[&str]) -> Option<String> {
    probe(Command::new("git").args(args))
}

/// Extract the first line of version output, leaving absent or empty output as `None`.
///
/// # See also
///
/// - [`probe`]
/// - [`BuildInfo::collect`]
fn version(output: Option<&str>) -> Option<String> {
    output?.lines().next().map(str::to_owned)
}

/// Workspace identity and tool versions observed before validation begins.
#[derive(Serialize)]
pub struct BuildInfo {
    /// Cargo's target directory for the HTML coverage check.
    #[serde(skip)]
    pub target_directory: Option<PathBuf>,
    timestamp: i64,
    /// UTC start time with millisecond precision.
    pub started_at: String,
    /// Full Git revision, or `unknown` outside a repository.
    pub commit: String,
    /// Local branch when HEAD is attached.
    pub branch: Option<String>,
    /// Whether Git reported modified or untracked files.
    pub dirty: Option<bool>,
    /// Git blob identifier for Cargo.lock, including local changes.
    pub cargo_lock_git_blob: Option<String>,
    /// Packages selected by Cargo workspace metadata.
    pub packages: Vec<Package>,
    /// Compiler host triple.
    pub host: Option<String>,
    /// Versions keyed by tool name. Unavailable versions remain absent.
    pub tools: BTreeMap<&'static str, Option<String>>,
}

impl BuildInfo {
    /// Snapshot the revision, working tree, lockfile, packages and tool versions.
    /// Failed probes leave metadata unavailable so that validation can still run.
    /// The timestamp marks the beginning of the snapshot.
    ///
    /// # See also
    ///
    /// - [`probe`]
    /// - [`git`]
    /// - [`version`]
    /// - [`Workspace`]
    /// - [`TOOLS`]
    /// - [`crate::report::Report::new`]
    pub fn collect() -> Self {
        let now = jiff::Timestamp::now();
        let started_at = format!("{now:.3}");
        let timestamp = now.as_second();
        let commit = git(&["rev-parse", "--verify", "HEAD"]).unwrap_or_else(|| "unknown".into());
        let branch = git(&["symbolic-ref", "--short", "-q", "HEAD"]);
        let dirty =
            git(&["status", "--porcelain", "--untracked-files=normal"]).map(|s| !s.is_empty());
        let cargo_lock_git_blob = git(&["hash-object", "Cargo.lock"]);
        let workspace = probe(&mut cargo(&[
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
        ]))
        .and_then(|s| serde_json::from_str::<Workspace>(&s).ok());
        let (packages, target_directory) = workspace.map_or_else(
            || (Vec::new(), None),
            |w| (w.packages, Some(w.target_directory)),
        );

        let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let verbose = probe(Command::new(rustc).arg("-vV"));
        let field = |prefix: &str| {
            verbose
                .as_deref()?
                .lines()
                .find_map(|s| s.strip_prefix(prefix))
                .map(str::to_owned)
        };
        let mut tools = BTreeMap::from([
            ("xtask", Some(env!("CARGO_PKG_VERSION").to_owned())),
            ("git", git(&["--version"])),
            ("rustc", version(verbose.as_deref())),
            ("LLVM", field("LLVM version: ")),
            ("cargo", probe(&mut cargo(&["--version"]))),
            ("clippy", probe(&mut cargo(&["clippy", "--version"]))),
        ]);
        for tool in TOOLS {
            let subcommand = tool.name.trim_start_matches("cargo-");
            let output = probe(&mut cargo(&[subcommand, "--version"]));
            tools.insert(tool.name, version(output.as_deref()));
        }

        Self {
            target_directory,
            timestamp,
            started_at,
            commit,
            branch,
            dirty,
            cargo_lock_git_blob,
            packages,
            host: field("host: "),
            tools,
        }
    }
}

#[cfg(test)]
impl BuildInfo {
    /// Provide deterministic report metadata with an unusual branch name and a
    /// missing tool version, without launching commands or reading the clock.
    ///
    /// # See also
    ///
    /// - [`BuildInfo::collect`]
    /// - [`crate::report::Report::new`]
    pub fn fixture() -> Self {
        BuildInfo {
            target_directory: None,
            timestamp: 0,
            started_at: "1970-01-01T00:00:00Z".into(),
            commit: "abc123".into(),
            branch: Some("branch-with-\"quotes\"".into()),
            dirty: None,
            cargo_lock_git_blob: None,
            packages: Vec::new(),
            host: None,
            tools: BTreeMap::from([("cargo-nextest", None)]),
        }
    }
}
