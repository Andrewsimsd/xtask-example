//! Match repeated findings independently and commit only complete bundles.

use super::{Finding, Scan};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const REPORTS: [(&str, &str); 5] = [
    ("audit", "cargo audit"),
    ("deny", "cargo deny"),
    ("clippy", "cargo clippy"),
    ("nextest", "Nextest results"),
    ("build", "CI build"),
];

/// Preserve the original compact ASCII JSON encoding, including UTF-16 surrogate pairs.
///
/// # See also
///
/// - [`annotation`]
/// - [`Finding::identity`]
fn external_id(finding: &Finding, occurrence: usize) -> String {
    let raw = json!([
        [finding.check, finding.identity, finding.blocking],
        occurrence
    ])
    .to_string();
    let mut canonical = String::new();
    for unit in raw.encode_utf16() {
        if let Some(c) = char::from_u32(u32::from(unit)).filter(|c| c.is_ascii() && *c != '\u{7f}')
        {
            canonical.push(c);
        } else {
            let _ = write!(canonical, "\\u{unit:04x}");
        }
    }
    let mut hex = String::new();
    for byte in Sha256::digest(canonical.as_bytes()) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Encode one current finding with a bounded message and optional verified source site.
///
/// # See also
///
/// - [`external_id`]
/// - [`compare`]
fn annotation(finding: &Finding, label: &str, occurrence: usize) -> Value {
    let severity = if label == "Existing" {
        "LOW"
    } else if finding.blocking {
        "HIGH"
    } else {
        "MEDIUM"
    };
    let mut message = format!("[{label}] {}", finding.message);
    if message.len() > 2000 {
        message.truncate(message.floor_char_boundary(1997));
        message.push_str("...");
    }
    let mut note = json!({"externalId": external_id(finding, occurrence), "type": finding.kind, "severity":severity, "message":message});
    if let Some(link) = &finding.link {
        note["link"] = json!(link);
    }
    if let Some((path, line)) = &finding.location {
        note["path"] = json!(path);
        note["line"] = json!(line);
    }
    note
}

/// Show blockers even when an annotation has no inline location on the PR diff.
/// Keep the compared revisions and summary ahead of any truncated messages.
///
/// # See also
///
/// - [`compare`]
/// - [`write_bundle`]
fn details(summary: &str, metadata: &Value, notes: &[Value]) -> String {
    let mut value = summary.to_owned();
    if let (Some(source), Some(target)) = (metadata["source"].as_str(), metadata["target"].as_str())
    {
        let _ = write!(value, "\nSource {source:.12} → target {target:.12}");
    }
    for note in notes.iter().filter(|n| n["severity"] == "HIGH") {
        if let Some(message) = note["message"].as_str() {
            let _ = write!(value, "\n- {message}");
        }
        if value.len() > 2000 {
            value.truncate(value.floor_char_boundary(1997));
            value.push_str("...");
            break;
        }
    }
    value
}

/// Match occurrences per check and derive a build verdict without duplicate annotations.
///
/// # Errors
///
/// Fails before silently dropping findings beyond the provider's default limit.
///
/// # See also
///
/// - [`annotation`]
/// - [`generate`]
fn compare(
    check: &str,
    title: &str,
    current: &Scan,
    baseline: Option<&Scan>,
) -> Result<(Value, Vec<Value>), String> {
    let selected = |f: &&Finding| check == "build" || f.check == check;
    let mut before = HashMap::new();
    let mut count = 0;
    if let Some(base) = baseline {
        for f in base.findings.iter().filter(selected) {
            *before
                .entry((&f.check, &f.identity, f.blocking))
                .or_insert(0usize) += 1;
            count += 1;
        }
    }
    let mut seen = HashMap::new();
    let mut blocking = BTreeSet::new();
    let mut notes = Vec::new();
    let mut existing = 0;
    let mut total = 0;
    for f in current.findings.iter().filter(selected) {
        total += 1;
        let key = (&f.check, &f.identity, f.blocking);
        let occurrence = seen.entry(key).or_insert(0);
        *occurrence += 1;
        let label = if *occurrence <= before.get(&key).copied().unwrap_or_default() {
            existing += 1;
            "Existing"
        } else {
            if f.blocking {
                blocking.insert(f.check.as_str());
            }
            if baseline.is_some() {
                "Introduced"
            } else {
                "Current"
            }
        };
        if check != "build" {
            if total > 1000 {
                return Err(format!("{check} exceeds 1000 annotations"));
            }
            notes.push(annotation(f, label, *occurrence));
        }
    }
    let mut metrics = vec![("Total findings", total)];
    let mut policy = "All blocking findings".to_owned();
    if baseline.is_some() {
        metrics.extend([
            ("Existing", existing),
            ("Introduced", total - existing),
            ("Resolved", count - existing),
        ]);
        policy = "Introduced blocking findings only".into();
    }
    if check == "nextest" {
        metrics.extend([("Passed", current.passed), ("Tests", current.total)]);
    }
    let result = if blocking.is_empty() {
        "PASS"
    } else {
        let _ = write!(
            policy,
            " ({})",
            blocking.into_iter().collect::<Vec<_>>().join(", ")
        );
        "FAIL"
    };
    let summary = metrics
        .iter()
        .map(|(key, n)| format!("{key} {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let data: Vec<_> = metrics
        .into_iter()
        .map(|(key, n)| json!({"title":key,"type":"NUMBER","value":n}))
        .collect();
    Ok((
        json!({"title":title,"reporter":"cargo xtask","result":result,
        "details":format!("{summary}\nMerge policy — {policy}"),"data":data}),
        notes,
    ))
}

/// Serialize a UTF-8 JSON file inside the private staging directory.
///
/// # Errors
///
/// Reports filesystem or serialization failures.
///
/// # See also
///
/// - [`write_bundle`]
/// - [`generate`]
fn save(path: &Path, value: &Value) -> Result<(), String> {
    let data = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    fs::write(path, data + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

/// Write one report per key and batches of at most 100 individual PUT bodies.
///
/// # Errors
///
/// Propagates comparison and filesystem failures before publication.
///
/// # See also
///
/// - [`compare`]
/// - [`save`]
fn write_bundle(
    root: &Path,
    mut metadata: Value,
    current: &Scan,
    baseline: Option<&Scan>,
) -> Result<&'static str, String> {
    let mut verdict = "PASS";
    for (name, title) in REPORTS {
        let (mut report, notes) = compare(name, title, current, baseline)?;
        report["details"] = json!(details(super::text(&report, "details")?, &metadata, &notes));
        let key = format!("xtask-{name}");
        let dir = root.join(&key);
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
        save(&dir.join("report.json"), &report)?;
        if !notes.is_empty() {
            for part in ["annotations", "batches"] {
                fs::create_dir(dir.join(part)).map_err(|e| e.to_string())?;
            }
        }
        for note in &notes {
            let id = super::text(note, "externalId")?;
            save(&dir.join("annotations").join(format!("{id}.json")), note)?;
        }
        for (index, batch) in notes.chunks(100).enumerate() {
            save(
                &dir.join("batches").join(format!("{:03}.json", index + 1)),
                &json!({"annotations":batch}),
            )?;
        }
        if report["result"] == "FAIL" {
            verdict = "FAIL";
        }
        let publication_key = match metadata["mode"].as_str() {
            Some("pr") => Some(key.clone()),
            Some("strict") => Some(format!("xtask-strict-{name}")),
            _ => None,
        };
        metadata["reports"][key] = json!({"result":report["result"],"annotations":notes.len(),
            "publication_key":publication_key});
    }
    save(&root.join("manifest.json"), &metadata)?;
    Ok(verdict)
}

/// Rename within one directory, retrying short-lived Windows file locks.
///
/// # Errors
///
/// Propagates persistent errors without replacing existing bundles.
///
/// # See also
///
/// - [`generate`]
/// - [`fs::rename`]
fn finish(stage: &Path, path: &Path) -> io::Result<()> {
    for delay in [50, 100, 200] {
        match fs::rename(stage, path) {
            Err(e)
                if cfg!(windows)
                    && e.kind() == io::ErrorKind::PermissionDenied
                    && !path.exists() =>
            {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    fs::rename(stage, path)
}

/// Publish one complete local bundle with a suffix on repeated generations.
///
/// # Errors
///
/// Rejects redirected directories and cleans only this attempt's staging files on failure.
///
/// # See also
///
/// - [`write_bundle`]
/// - [`finish`]
pub(super) fn generate(
    output: &Path,
    metadata: Value,
    current: &Scan,
    baseline: Option<&Scan>,
) -> Result<(PathBuf, &'static str), String> {
    let source = super::text(&metadata, "source")?.to_owned();
    super::revision(&source)?;
    fs::create_dir_all(output).map_err(|e| e.to_string())?;
    let meta = fs::symlink_metadata(output).map_err(|e| e.to_string())?;
    if !meta.is_dir() || crate::artifacts::redirected(&meta) {
        return Err("Expected an output directory without links or junctions".into());
    }
    let stage = output.join(format!(
        ".staging-{}-{}",
        std::process::id(),
        jiff::Timestamp::now().as_nanosecond()
    ));
    fs::create_dir(&stage).map_err(|e| e.to_string())?;
    let result = (|| {
        let verdict = write_bundle(&stage, metadata, current, baseline)?;
        let mut path = output.join(&source);
        let mut index = 1;
        while path.try_exists().map_err(|e| e.to_string())? || path.is_symlink() {
            index += 1;
            path = output.join(format!("{source}-{index}"));
        }
        finish(&stage, &path).map_err(|e| e.to_string())?;
        Ok((path, verdict))
    })();
    if result.is_err() {
        fs::remove_dir_all(&stage).map_err(|e| e.to_string())?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::in_temp_dir;

    /// Build one failure per character, including repeated names.
    ///
    /// # See also
    ///
    /// - [`Finding`]
    /// - [`compare`]
    fn failures(names: &str) -> Scan {
        let findings = names
            .chars()
            .map(|c| Finding {
                check: "nextest".into(),
                identity: vec![c.to_string()],
                message: format!("Failed test: {c}"),
                kind: "BUG".into(),
                blocking: true,
                link: None,
                location: None,
            })
            .collect();
        Scan {
            findings,
            passed: 1,
            total: 1 + names.chars().count(),
        }
    }

    /// Verify strict and regression-aware verdicts, including duplicate and replaced failures.
    ///
    /// # See also
    ///
    /// - [`failures`]
    /// - [`compare`]
    #[test]
    fn regression_matrix_counts_individual_failures() {
        for (target, candidate, result, counts) in [
            ("", "", "PASS", [0, 0, 0, 0]),
            ("A", "A", "PASS", [1, 1, 0, 0]),
            ("A", "", "PASS", [0, 0, 0, 1]),
            ("A", "AB", "FAIL", [2, 1, 1, 0]),
            ("A", "B", "FAIL", [1, 0, 1, 1]),
            ("", "A", "FAIL", [1, 0, 1, 0]),
            ("A", "AA", "FAIL", [2, 1, 1, 0]),
        ] {
            for check in ["build", "nextest"] {
                let (report, notes) =
                    compare(check, check, &failures(candidate), Some(&failures(target))).unwrap();
                assert_eq!(report["result"], result);
                for (i, expected) in counts.into_iter().enumerate() {
                    assert_eq!(report["data"][i]["value"], expected);
                }
                if check == "nextest" {
                    assert_eq!(
                        notes.iter().filter(|n| n["severity"] == "LOW").count(),
                        counts[1]
                    );
                    assert_eq!(
                        notes.iter().filter(|n| n["severity"] == "HIGH").count(),
                        counts[2]
                    );
                    assert!(notes.iter().all(|n| n.get("line").is_none()));
                } else {
                    assert_eq!(notes, Vec::<Value>::new());
                }
            }
        }
        let (strict, _) = compare("build", "build", &failures("A"), None).unwrap();
        assert_eq!(strict["result"], "FAIL");
    }

    /// Preserve escaped Unicode identity bytes, even after moving a source line.
    ///
    /// # See also
    ///
    /// - [`external_id`]
    /// - [`annotation`]
    #[test]
    fn escaped_identity_is_stable_across_lines_and_bounded_messages() {
        let mut run = failures("A");
        let finding = &mut run.findings[0];
        finding.identity = vec!["界🧪".into()];
        finding.message = "界".repeat(2000);
        let id = external_id(finding, 1);
        assert_eq!(
            id,
            "543076c84ee779853545e96b1b86dba6bae6bde19df4db5da6a59b9f57b63aec"
        );
        finding.location = Some(("src/main.rs".to_owned(), 45));
        assert_eq!(external_id(finding, 1), id);
        assert_ne!(external_id(finding, 2), id);
        let note = annotation(finding, "Existing", 1);
        assert!(note["message"].as_str().unwrap().len() <= 2000);
        assert_eq!(note["line"], 45);
    }

    /// Repeat without stale files and clean staging when the annotation cap is exceeded.
    ///
    /// # See also
    ///
    /// - [`generate`]
    /// - [`write_bundle`]
    #[test]
    fn distinct_bundles_preserve_previous_files_on_error() {
        in_temp_dir("annotation-output", |dir| {
            let metadata = json!({"source":"a".repeat(40)});
            let run = failures(&"A".repeat(101));
            let (first, verdict) = generate(dir, metadata.clone(), &run, None).unwrap();
            assert_eq!(verdict, "FAIL");
            let last = first.join("xtask-nextest/batches/002.json");
            let batch: Value = serde_json::from_slice(&fs::read(&last).unwrap()).unwrap();
            assert_eq!(batch["annotations"].as_array().unwrap().len(), 1);
            let (clean, verdict) = generate(dir, metadata.clone(), &failures(""), None).unwrap();
            assert_eq!(verdict, "PASS");
            assert_ne!(first, clean);
            assert!(!clean.join("xtask-nextest/annotations").exists());
            assert!(generate(dir, metadata, &failures(&"A".repeat(1001)), None).is_err());
            assert!(last.exists());
            assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
        });
    }

    /// Check Data Center request shapes, limits, grouping and off-diff visibility.
    ///
    /// # See also
    ///
    /// - [`write_bundle`]
    /// - [`details`]
    /// - [`annotation`]
    #[test]
    fn data_center_payloads_keep_blockers_visible_and_bounded() {
        in_temp_dir("pr-contract", |dir| {
            let metadata = json!({"source":"a".repeat(40),"target":"b".repeat(40),"mode":"pr"});
            let mut run = failures("AB");
            run.findings[1].message = "界".repeat(3000);
            run.findings.push(Finding {
                check: "audit".into(),
                identity: vec!["notice".into()],
                kind: "CODE_SMELL".into(),
                blocking: false,
                link: None,
                location: None,
                message: "advisory notice".into(),
            });
            let (root, verdict) = generate(dir, metadata, &run, Some(&failures("A"))).unwrap();
            assert_eq!(verdict, "FAIL");
            let load = |path: &str| {
                serde_json::from_slice::<Value>(&fs::read(root.join(path)).unwrap()).unwrap()
            };
            let manifest = load("manifest.json");
            assert_eq!(manifest["reports"].as_object().unwrap().len(), 5);
            for key in [
                "xtask-audit",
                "xtask-deny",
                "xtask-nextest",
                "xtask-clippy",
                "xtask-build",
            ] {
                assert_eq!(manifest["reports"][key]["publication_key"], key);
                let report = load(&format!("{key}/report.json"));
                assert_eq!(
                    report["result"],
                    if matches!(key, "xtask-nextest" | "xtask-build") {
                        "FAIL"
                    } else {
                        "PASS"
                    }
                );
                assert!(report["title"].is_string() && report["reporter"].is_string());
                let data = report["data"].as_array().unwrap();
                assert!(data.len() <= 6);
                assert!(data.iter().all(|m| m["title"].is_string()
                    && m["type"] == "NUMBER"
                    && m["value"].is_u64()));
                let details = report["details"].as_str().unwrap();
                assert!(
                    details.len() <= 2000
                        && details.contains("aaaaaaaaaaaa")
                        && details.contains("bbbbbbbbbbbb")
                );
                if key == "xtask-nextest" {
                    assert!(details.contains("[Introduced]"));
                }
            }
            let batch = load("xtask-nextest/batches/001.json");
            let notes = batch["annotations"].as_array().unwrap();
            assert_eq!(notes.len(), 2);
            for (note, severity) in notes.iter().zip(["LOW", "HIGH"]) {
                assert_eq!(note["severity"], severity);
                assert_eq!(note["type"], "BUG");
                assert!(note["message"].as_str().unwrap().len() <= 2000);
                assert!(note.get("line").is_none());
                let id = note["externalId"].as_str().unwrap();
                assert_eq!(id.len(), 64);
                assert_eq!(&load(&format!("xtask-nextest/annotations/{id}.json")), note);
            }
            let warnings = load("xtask-audit/batches/001.json");
            assert_eq!(warnings["annotations"][0]["severity"], "MEDIUM");
            assert_eq!(manifest["reports"]["xtask-build"]["annotations"], 0);
        });
    }
}
