//! Store paired CI files and remove only recognized reports.
//!
//! [`crate::report::Report::write`] renders both representations before calling
//! [`write_pair`]. [`clean`] recognizes their names with [`is_report`] and
//! leaves unrelated files in [`directory`] untouched.

use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

const STAMP: &str = "%Y%m%dT%H%M%S%3fZ";
const HASH_LEN: usize = 12;

/// Return the workspace artifact path shared by publishing and cleanup.
///
/// # See also
///
/// - [`crate::workspace_root`]
/// - [`write_pair`]
/// - [`clean`]
pub fn directory() -> PathBuf {
    crate::workspace_root().join("artifacts")
}

/// Check the exact width and hexadecimal alphabet of a commit abbreviation.
///
/// # See also
///
/// - [`HASH_LEN`]
/// - [`is_report`]
/// - [`write_pair`]
fn valid_hash(value: &str) -> bool {
    value.len() == HASH_LEN && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Recognize legacy names and canonical timestamped reports, including collision
/// suffixes. The timestamp must round-trip at millisecond precision.
///
/// # See also
///
/// - [`STAMP`]
/// - [`valid_hash`]
/// - [`write_pair`]
/// - [`clean`]
fn is_report(name: &str) -> bool {
    let Some(stem) = name
        .strip_suffix(".txt")
        .or_else(|| name.strip_suffix(".json"))
    else {
        return false;
    };
    if stem == "ci-report" {
        return true;
    }
    let Some((stamp, tail)) = stem
        .strip_prefix("ci-report-")
        .and_then(|s| s.split_once('-'))
    else {
        return false;
    };
    let Ok(time) = jiff::civil::DateTime::strptime(STAMP, stamp) else {
        return false;
    };
    // Parsing alone accepts variable precision and some noncanonical dates.
    if time.strftime(STAMP).to_string() != stamp {
        return false;
    }
    let hash = if let Some((hash, suffix)) = tail.split_once('-') {
        if !suffix
            .parse::<u32>()
            .is_ok_and(|n| n >= 2 && n.to_string() == suffix)
        {
            return false;
        }
        hash
    } else {
        tail
    };
    hash == "unknown" || valid_hash(hash)
}

/// Detect links and, on Windows, reparse points such as directory junctions.
/// The caller must inspect metadata without following the link.
///
/// # See also
///
/// - [`Metadata`]
/// - [`fs::symlink_metadata`]
/// - [`directory_exists`]
/// - [`clean`]
pub(crate) fn redirected(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Directory junctions are reparse points but may appear as directories.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

/// Check that the supplied path is a real directory. A missing path returns `false`.
///
/// # Errors
///
/// Rejects redirected directories and non-directories. Propagates metadata errors
/// other than an absent path.
///
/// # See also
///
/// - [`fs::symlink_metadata`]
/// - [`redirected`]
/// - [`clean`]
/// - [`write_pair`]
fn directory_exists(dir: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && !redirected(&meta) => Ok(true),
        Ok(_) => Err(io::Error::other(
            "expected a directory without links or junctions",
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Reserve matching text and JSON paths before writing either report.
/// Use the captured start time and short commit, falling back to `unknown`.
/// If either name is taken, retry both with the same numeric suffix. Return
/// the paths in text, JSON order.
///
/// # Errors
///
/// Returns an error for an invalid timestamp, unsafe directory, exhausted
/// suffixes or file operation failure. A failed reservation or write triggers
/// cleanup of files created by that attempt.
///
/// # See also
///
/// - [`crate::report::Report::write`]
/// - [`directory_exists`]
/// - [`File::create_new`]
/// - [`is_report`]
pub fn write_pair(
    dir: &Path,
    started_at: &str,
    commit: &str,
    text: &str,
    json: &str,
) -> io::Result<[PathBuf; 2]> {
    let time = started_at
        .parse::<jiff::Timestamp>()
        .map_err(io::Error::other)?;
    let hash = commit
        .get(..HASH_LEN)
        .filter(|s| valid_hash(s))
        .unwrap_or("unknown");
    let base = format!("ci-report-{}-{hash}", time.strftime(STAMP));
    match fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists && directory_exists(dir)? => {}
        Err(e) => return Err(e),
    }

    // Reserve both names before writing. An interrupted run may have left just
    // one of the two files, and other writers can race for the same basename.
    for n in 1..=u32::MAX {
        let stem = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let txt_path = dir.join(format!("{stem}.txt"));
        let json_path = dir.join(format!("{stem}.json"));
        let mut txt_file = match File::create_new(&txt_path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let mut json_file = match File::create_new(&json_path) {
            Ok(file) => file,
            Err(e) => {
                drop(txt_file);
                fs::remove_file(&txt_path)?;
                if e.kind() == ErrorKind::AlreadyExists {
                    continue;
                }
                return Err(e);
            }
        };
        let result = txt_file
            .write_all(text.as_bytes())
            .and_then(|()| json_file.write_all(json.as_bytes()));
        if let Err(e) = result {
            drop((txt_file, json_file));
            fs::remove_file(&txt_path).and(fs::remove_file(&json_path))?;
            return Err(e);
        }
        return Ok([txt_path, json_path]);
    }
    Err(io::Error::other("no free CI report suffix"))
}

/// Remove recognized regular files immediately under the report directory.
/// Return the number removed, or zero when the directory is missing.
///
/// # Errors
///
/// Refuses a redirected report directory and propagates errors inspecting or
/// removing files. Earlier removals are not rolled back.
///
/// # See also
///
/// - [`directory`]
/// - [`directory_exists`]
/// - [`is_report`]
/// - [`redirected`]
/// - [`fs::remove_file`]
pub fn clean(dir: &Path) -> io::Result<usize> {
    if !directory_exists(dir)? {
        return Ok(0);
    }
    let mut removed = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(is_report) {
            continue;
        }
        let metadata = entry.metadata()?;
        if metadata.is_file() && !redirected(&metadata) {
            fs::remove_file(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::in_temp_dir;

    const WHEN: &str = "2026-12-28T22:44:38.640Z";
    const COMMIT: &str = "fcf41defd6773c1e3271eb8d5a9759f787e5c944863346cd241a9cf65e906089";
    const BASE: &str = "ci-report-20261228T224438640Z-fcf41defd677";

    /// Verify that repeated timestamps and commits preserve the previous pair.
    ///
    /// # See also
    ///
    /// - [`write_pair`]
    /// - [`clean`]
    /// - [`in_temp_dir`]
    #[test]
    fn identical_runs_keep_both_pairs_intact() {
        in_temp_dir("collision", |dir| {
            let first = write_pair(dir, WHEN, COMMIT, "first", "1").unwrap();
            let second = write_pair(dir, WHEN, COMMIT, "second", "2").unwrap();
            for (i, extension) in ["txt", "json"].iter().enumerate() {
                assert_eq!(first[i], dir.join(format!("{BASE}.{extension}")));
                assert_eq!(second[i], dir.join(format!("{BASE}-2.{extension}")));
            }
            assert_eq!(fs::read_to_string(&first[0]).unwrap(), "first");
            assert_eq!(fs::read_to_string(&first[1]).unwrap(), "1");
            assert_eq!(fs::read_to_string(&second[0]).unwrap(), "second");
            assert_eq!(fs::read_to_string(&second[1]).unwrap(), "2");
            assert_eq!(clean(dir).unwrap(), 4);
        });
    }

    /// Race the first writers and verify that zero milliseconds remain in the names.
    ///
    /// # See also
    ///
    /// - [`write_pair`]
    /// - [`STAMP`]
    /// - [`std::sync::Barrier`]
    #[test]
    fn simultaneous_first_runs_share_the_directory_and_keep_zero_milliseconds() {
        in_temp_dir("concurrent", |root| {
            let dir = root.join("artifacts");
            let start = std::sync::Barrier::new(2);
            let save = || {
                start.wait();
                write_pair(&dir, "2026-12-28T22:44:38.000Z", COMMIT, "text", "{}").unwrap()
            };
            std::thread::scope(|scope| {
                let task = scope.spawn(save);
                let other = save();
                assert_ne!(task.join().unwrap(), other);
            });
            assert!(
                dir.join("ci-report-20261228T224438000Z-fcf41defd677.txt")
                    .is_file()
            );
            assert_eq!(clean(&dir).unwrap(), 4);
        });
    }

    /// Check that a preexisting JSON file forces a retry of both names.
    ///
    /// # See also
    ///
    /// - [`write_pair`]
    /// - [`File::create_new`]
    #[test]
    fn json_only_collision_releases_the_new_text_file() {
        in_temp_dir("partial", |dir| {
            let prior = dir.join(format!("{BASE}.json"));
            fs::write(&prior, "existing").unwrap();
            let paths = write_pair(dir, WHEN, COMMIT, "new", "2").unwrap();
            assert_eq!(fs::read_to_string(prior).unwrap(), "existing");
            assert!(!dir.join(format!("{BASE}.txt")).exists());
            assert_eq!(paths[0], dir.join(format!("{BASE}-2.txt")));
            assert_eq!(paths[1], dir.join(format!("{BASE}-2.json")));
        });
    }

    /// Exercise legacy and unknown-revision names alongside unrelated files and directories.
    ///
    /// # See also
    ///
    /// - [`clean`]
    /// - [`is_report`]
    /// - [`write_pair`]
    #[test]
    fn clean_handles_unknown_git_and_preserves_unrelated_entries() {
        in_temp_dir("clean", |root| {
            let dir = root.join("artifacts");
            assert_eq!(clean(&dir).unwrap(), 0);
            let paths = write_pair(&dir, WHEN, "unknown", "test", "{}").unwrap();
            assert!(paths[0].ends_with("ci-report-20261228T224438640Z-unknown.txt"));
            fs::write(dir.join("ci-report.txt"), "legacy").unwrap();
            fs::write(dir.join("ci-report.json"), "legacy").unwrap();
            let nested = dir.join(format!("{BASE}.txt"));
            fs::create_dir(&nested).unwrap();
            let unrelated = [
                "private.json",
                "ci-report-notes.txt",
                "ci-report-20261228T224438640Z-fcf41defd677-02.json",
                "ci-report-20261228T224438640Z-unknown.txt.bak",
                "ci-report-20261228T224438640Z-abcdefghijkl.txt",
                "ci-report-20260230T224438640Z-unknown.txt",
            ];
            for name in unrelated {
                fs::write(dir.join(name), "keep").unwrap();
            }
            fs::write(nested.join("ci-report.txt"), "keep").unwrap();
            assert_eq!(clean(&dir).unwrap(), 4);
            assert_eq!(clean(&dir).unwrap(), 0);
            assert!(nested.join("ci-report.txt").is_file());
            assert!(unrelated.iter().all(|name| dir.join(name).is_file()));
        });
    }

    /// Ensure neither publishing nor cleanup follows a linked artifact directory.
    ///
    /// # See also
    ///
    /// - [`directory_exists`]
    /// - [`redirected`]
    /// - [`clean`]
    /// - [`write_pair`]
    #[cfg(unix)]
    #[test]
    fn refuses_linked_root_and_preserves_linked_entries() {
        use std::os::unix::fs::symlink;
        in_temp_dir("links", |dir| {
            let data = dir.join("data");
            fs::write(&data, "keep").unwrap();
            let entry = dir.join("ci-report.txt");
            symlink(&data, &entry).unwrap();
            let redirected = dir.join("artifacts");
            symlink(dir, &redirected).unwrap();
            assert!(clean(&redirected).is_err());
            assert!(write_pair(&redirected, WHEN, COMMIT, "test", "{}").is_err());
            assert_eq!(clean(dir).unwrap(), 0);
            assert!(entry.is_symlink());
            assert_eq!(fs::read_to_string(data).unwrap(), "keep");
        });
    }
}
