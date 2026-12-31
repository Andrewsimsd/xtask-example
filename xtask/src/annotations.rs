//! Produce Bitbucket Data Center request bodies from a saved artifact.
//!
//! [`comparison`] consumes the files staged by `collect.sh`. [`render`] is
//! independent of Git, the source tree and installed analysis tools.

mod collect;
mod diagnostics;
mod input;
mod output;

use crate::TaskResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

pub use collect::comparison;

const CHECKS: [&str; 4] = ["audit", "deny", "clippy", "nextest"];
const VERSIONS: [&str; 7] = [
    "rustc",
    "cargo",
    "cargo audit",
    "cargo deny",
    "cargo clippy",
    "cargo nextest",
    "cargo llvm-cov",
];

/// A stable identity excludes display locations and includes policy severity.
#[derive(Serialize, Deserialize)]
struct Finding {
    check: String,
    identity: Vec<String>,
    message: String,
    kind: String,
    blocking: bool,
    link: Option<String>,
    location: Option<(String, usize)>,
}

/// One fully validated set of results.
#[derive(Default)]
struct Scan {
    findings: Vec<Finding>,
    passed: usize,
    total: usize,
}

/// Read one artifact and materialize request bodies without running checks.
/// The shell translates the printed verdict to its corresponding exit status.
///
/// # Errors
///
/// Rejects incomplete evidence and reports input, serialization or filesystem failures.
///
/// # See also
///
/// - [`input::decode`]
/// - [`output::generate`]
/// - [`comparison`]
pub fn render(path: &Path, output: &Path, pr: Option<(&str, &str)>) -> TaskResult {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let data: Value =
        serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
    if let Some((source, target)) = pr {
        input::verify_pr(&data, source, target)?;
    }
    let (mut metadata, candidate, baseline) = input::decode(&data)?;
    metadata["mode"] = match (pr, baseline.is_some()) {
        (Some(_), true) => "pr",
        (None, false) => "strict",
        _ => "review",
    }
    .into();
    let (dir, verdict) = output::generate(output, metadata, &candidate, baseline.as_ref())?;
    println!("{verdict} {}", dir.display());
    Ok(())
}

/// Require a string field with at least one non-whitespace character.
///
/// # Errors
///
/// Identifies the absent or malformed field.
///
/// # See also
///
/// - [`number`]
/// - [`input::decode`]
fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("Expected nonempty {key}"))
}

/// Require an unsigned integer representable on this platform.
///
/// # Errors
///
/// Rejects missing, oversized and negative counts.
///
/// # See also
///
/// - [`text`]
/// - [`array()`]
fn number(value: &Value, key: &str) -> Result<usize, String> {
    value[key]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| format!("Invalid {key}"))
}

/// Require a present list, distinguishing zero findings from missing evidence.
///
/// # Errors
///
/// Reports the offending field when no array is present.
///
/// # See also
///
/// - [`number`]
/// - [`input::decode`]
fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("Missing {key} array"))
}

/// Validate full Git object names before using them in filenames or Git commands.
///
/// # Errors
///
/// Rejects abbreviations and non-hexadecimal strings.
///
/// # See also
///
/// - [`comparison`]
/// - [`input::decode`]
fn revision(sha: &str) -> TaskResult {
    if matches!(sha.len(), 40 | 64)
        && sha
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err("Expected a full Git commit ID".into())
    }
}

/// Validate repository-relative paths without reading the checkout.
///
/// # Errors
///
/// Rejects absolute paths, traversal, control characters and zero lines.
///
/// # See also
///
/// - [`Finding::location`]
/// - [`input::decode`]
fn validate_site(location: Option<&(String, usize)>) -> TaskResult {
    if let Some((name, line)) = location
        && (*line == 0
            || i32::try_from(*line).is_err()
            || name.contains([':', '\\'])
            || name.chars().any(char::is_control)
            || name.split('/').any(|s| matches!(s, "" | "." | "..")))
    {
        return Err("Invalid saved location".into());
    }
    Ok(())
}
