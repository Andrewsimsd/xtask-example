//! Assemble verified evidence staged by the local comparison shell script.

use super::{CHECKS, Scan, VERSIONS, diagnostics, input, revision};
use crate::{
    TaskResult, evidence,
    nextest::{self, TestOutcome},
};
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::Path;

/// Read one staged evidence file, retaining the path in any error.
///
/// # Errors
///
/// Returns a read or UTF-8 error for missing or unreadable evidence.
///
/// # See also
///
/// - [`status`]
/// - [`comparison`]
fn read(dir: &Path, name: &str) -> Result<String, String> {
    let path = dir.join(name);
    fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Read an exit code the shell deferred for validation against complete results.
///
/// # Errors
///
/// Rejects missing or invalid codes.
///
/// # See also
///
/// - [`read`]
/// - [`scan`]
fn status(dir: &Path, tool: &str) -> Result<usize, String> {
    read(dir, &format!("{tool}.status"))?
        .trim()
        .parse()
        .map_err(|_| format!("Missing {tool} exit code"))
}

/// Identify a likely enclosing function without matching comments or closed blocks.
/// Only simple rustfmt-style headers are used for matching.
///
/// # See also
///
/// - [`context`]
/// - [`diagnostics::clippy`]
fn function(source: &str, number: usize) -> &str {
    let mut closed = usize::MAX;
    let lines: Vec<_> = source.lines().take(number).collect();
    for line in lines.into_iter().rev() {
        let indent = line.len() - line.trim_start().len();
        let code = line.split_once("//").map_or(line, |p| p.0).trim();
        if code.contains("/*") || code.contains("*/") {
            break;
        }
        if code.starts_with('}') {
            closed = closed.min(indent);
        }
        if indent >= closed {
            continue;
        }
        let mut words = code.split_whitespace();
        let first = words.find(|word| {
            !matches!(*word, "pub" | "async" | "const" | "unsafe") && !word.starts_with("pub(")
        });
        if first == Some("fn") {
            if !code.ends_with('{') {
                break;
            }
            return words
                .next()
                .unwrap_or_default()
                .split(['<', '('])
                .next()
                .unwrap_or_default();
        }
    }
    ""
}

/// Keep the lint location separate from file, function and snippet identity.
///
/// # See also
///
/// - [`function`]
/// - [`evidence::verified_site`]
fn context(root: &Path, source: &str, message: &mut Value) {
    let Some(span) = message["spans"]
        .as_array()
        .and_then(|a| a.iter().find(|s| s["is_primary"] == true))
    else {
        message["context"] = json!([]);
        return;
    };
    let path = Path::new(span["file_name"].as_str().unwrap_or_default());
    let number = span["line_start"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or_default();
    let snippet = span["text"][0]["text"].as_str().unwrap_or_default();
    let local = root
        .join(path)
        .canonicalize()
        .ok()
        .filter(|p| p.starts_with(root) && p.is_file());
    let (key, location) = if let Some(file) = local {
        let name = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let content = fs::read_to_string(&file).unwrap_or_default();
        let key = json!([name, function(&content, number), snippet.trim()]);
        (
            key,
            evidence::verified_site(root, source, &name, number, Some(snippet)),
        )
    } else {
        (
            json!([
                path.file_name().unwrap_or_default().to_string_lossy(),
                snippet.trim()
            ]),
            None,
        )
    };
    message["context"] = key;
    message["location"] = json!(location);
}

/// Validate both XML runs using the same parser as the strict CI command.
///
/// # Errors
///
/// Rejects test execution errors, incomplete runs and mismatched results.
///
/// # See also
///
/// - [`nextest::read`]
/// - [`input::tests`]
fn test_scan(
    dir: &Path,
    root: &Path,
    source: &str,
    code: usize,
) -> Result<(Scan, String, String), String> {
    let primary = nextest::read(&dir.join("primary.xml"))?;
    let coverage = nextest::read(&dir.join("coverage.xml"))?;
    if primary
        .tests
        .iter()
        .chain(&coverage.tests)
        .any(|test| test.status == TestOutcome::Error)
    {
        return Err("Nextest execution error".into());
    }
    let mut sites = json!({});
    for test in &primary.tests {
        if let Some((file, line)) = &test.panic_site
            && let Some(location) = evidence::verified_site(root, source, file, *line, None)
        {
            sites[&test.id] = json!(location);
        }
    }
    let scan = input::tests(&json!(primary), &json!(coverage), &sites, code)?;
    Ok((scan, primary.run_id, coverage.run_id))
}

/// Confirm that release compilation completed and fresh coverage HTML exists.
///
/// # Errors
///
/// Rejects missing statuses, failed processes, malformed compiler output and
/// empty or redirected coverage output.
///
/// # See also
///
/// - [`status`]
/// - [`scan`]
fn completion(dir: &Path, root: &Path) -> Result<Value, String> {
    let release = status(dir, "release")?;
    let clippy = status(dir, "clippy")?;
    let coverage = status(dir, "coverage")?;
    if release != 0 || clippy != 0 || coverage != 0 {
        return Err("Release compilation, Clippy or coverage did not complete".into());
    }
    let records = evidence::records(read(dir, "release.jsonl")?.as_bytes())?;
    let (last, preceding) = records
        .split_last()
        .ok_or("Missing release compiler output")?;
    if last["reason"] != "build-finished"
        || last["success"] != true
        || preceding.iter().any(|record| {
            !matches!(
                record["reason"].as_str(),
                Some("compiler-artifact" | "compiler-message" | "build-script-executed")
            ) || record["message"]["level"] == "error"
        })
    {
        return Err("Incomplete release compilation".into());
    }
    let html = root.join("target/llvm-cov/html/index.html");
    let meta = fs::symlink_metadata(&html).map_err(|e| format!("Missing coverage HTML: {e}"))?;
    if !meta.is_file()
        || meta.len() == 0
        || crate::artifacts::redirected(&meta)
        || !html
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(root)
    {
        return Err("Invalid coverage HTML".into());
    }
    Ok(
        json!({"release":release,"clippy":clippy,"coverage":coverage,"html_bytes":meta.len(),
        "audit":status(dir,"audit")?,"deny":status(dir,"deny")?,"nextest":status(dir,"nextest")?}),
    )
}

/// Assemble one complete snapshot from the isolated shell worker's outputs.
///
/// # Errors
///
/// Rejects missing files, incomplete scans and version drift.
///
/// # See also
///
/// - [`test_scan`]
/// - [`diagnostics::audit`]
/// - [`diagnostics::deny`]
/// - [`diagnostics::clippy`]
fn scan(path: &Path, name: &str, source: &str, versions: &str, db: &str) -> Result<Value, String> {
    let root = path.join(name).canonicalize().map_err(|e| e.to_string())?;
    let dir = path.join(format!("{name}-results"));
    if read(&dir, "versions")? != versions || read(&dir, "after")? != versions {
        return Err("Toolchain or advisory revision changed".into());
    }
    let mut completion = completion(&dir, &root)?;
    let (mut scan, primary, coverage) =
        test_scan(&dir, &root, source, super::number(&completion, "nextest")?)?;
    completion["primary_id"] = json!(primary);
    completion["coverage_id"] = json!(coverage);
    let audit = serde_json::from_str(&read(&dir, "audit.json")?).map_err(|e| e.to_string())?;
    scan.findings.extend(diagnostics::audit(
        &audit,
        super::number(&completion, "audit")?,
        Some(db),
    )?);
    let deny = evidence::records(read(&dir, "deny.jsonl")?.as_bytes())?;
    scan.findings.extend(diagnostics::deny(
        &deny,
        super::number(&completion, "deny")?,
    )?);
    let mut clippy = evidence::records(read(&dir, "clippy.jsonl")?.as_bytes())?;
    clippy.retain(|r| {
        !matches!(
            r["reason"].as_str(),
            Some("compiler-artifact" | "build-script-executed")
        )
    });
    for record in &mut clippy {
        if record["reason"] == "compiler-message" {
            context(&root, source, &mut record["message"]);
        }
    }
    scan.findings.extend(diagnostics::clippy(&clippy)?);
    let mut tools = json!({});
    for check in CHECKS {
        let records: Vec<_> = scan.findings.iter().filter(|f| f.check == check).collect();
        tools[check] = json!({"count":records.len(),"findings":records});
    }
    Ok(json!({"tests":scan.total,"passed":scan.passed,"tools":tools,"completion":completion}))
}

/// Read the two isolated scans and emit a comparison artifact.
///
/// # Errors
///
/// Rejects missing or inconsistent evidence.
///
/// # See also
///
/// - [`super::render`]
pub fn comparison(path: &Path) -> TaskResult {
    let source = read(path, "source")?;
    let target = read(path, "target")?;
    let (source, target) = (source.trim(), target.trim());
    revision(source)?;
    revision(target)?;
    let versions = read(path, "versions")?;
    let mut lines = versions.lines();
    let db = lines.next().ok_or("Missing database revision")?;
    revision(db)?;
    let mut tools = json!({"database":db});
    for key in &VERSIONS[..5] {
        let version = lines
            .next()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("Missing {key} version"))?;
        tools[*key] = json!(version);
    }
    // Nextest emits several build metadata lines before the final llvm-cov version.
    tools["cargo llvm-cov"] = json!(lines.next_back().ok_or("Missing coverage version")?);
    tools["cargo nextest"] = json!(lines.collect::<Vec<_>>().join("\n"));
    super::text(&tools, "cargo llvm-cov")?;
    super::text(&tools, "cargo nextest")?;
    let baseline = scan(path, "baseline", source, &versions, db)?;
    let candidate = scan(path, "candidate", source, &versions, db)?;
    let result = json!({"comparison_version":2,"source":source,"target":target,"tools":tools,
        "baseline":baseline,"candidate":candidate});
    input::decode(&result)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &result).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{completion, function};
    use crate::test_support::in_temp_dir;
    use std::fs;

    /// Require process statuses, successful release output and actual coverage HTML.
    ///
    /// # See also
    ///
    /// - [`completion`]
    /// - [`super::scan`]
    #[test]
    fn completion_requires_all_staged_evidence() {
        in_temp_dir("staged-results", |dir| {
            let root = dir.canonicalize().unwrap();
            let release = dir.join("release.jsonl");
            for tool in ["audit", "deny", "release", "clippy", "nextest", "coverage"] {
                fs::write(dir.join(format!("{tool}.status")), "0\n").unwrap();
            }
            fs::write(&release, r#"{"reason":"build-finished","success":true}"#).unwrap();
            assert!(completion(dir, &root).is_err());
            let html = dir.join("target/llvm-cov/html/index.html");
            fs::create_dir_all(html.parent().unwrap()).unwrap();
            fs::write(&html, "").unwrap();
            assert!(completion(dir, &root).is_err());
            fs::write(&html, "coverage").unwrap();
            assert_eq!(completion(dir, &root).unwrap()["html_bytes"], 8);
            for tool in ["release", "clippy", "coverage"] {
                let path = dir.join(format!("{tool}.status"));
                fs::write(&path, "101").unwrap();
                assert!(completion(dir, &root).is_err());
                fs::remove_file(&path).unwrap();
                assert!(completion(dir, &root).is_err());
                fs::write(&path, "0").unwrap();
            }
            fs::write(&release, r#"{"reason":"build-finished","success":false}"#).unwrap();
            assert!(completion(dir, &root).is_err());
        });
    }

    /// Reject comments and closed functions without losing scope at inner braces.
    ///
    /// # See also
    ///
    /// - [`function`]
    /// - [`super::context`]
    #[test]
    fn function_scope_survives_format_strings_and_nested_blocks() {
        let closed = "fn previous() {\n}\n// fn example() {\nconst VALUE: i32 = 0;";
        assert_eq!(function(closed, 4), "");
        for extra in [
            "// fn example() {",
            "println!(\"{}\", item);",
            "if enabled {\n        log();\n    }",
        ] {
            let code = format!("pub fn current() {{\n    {extra}\n    value.clone();");
            assert_eq!(function(&code, code.lines().count()), "current");
        }
    }
}
