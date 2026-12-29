//! Isolate filesystem tests for [`crate::artifacts`] and [`crate::nextest`].

use std::{env, fs, path::Path, process};

/// Run a test in a new temporary directory identified by its label and process ID.
/// The directory is removed once the callback returns normally.
///
/// # Panics
///
/// Panics if the directory already exists, creation or cleanup fails, or the
/// callback panics.
///
/// # See also
///
/// - [`env::temp_dir`]
/// - [`fs::create_dir`]
/// - [`fs::remove_dir_all`]
pub fn in_temp_dir(label: &str, test: impl FnOnce(&Path)) {
    let temp = env::temp_dir().join(format!("xtask-{label}-{}", process::id()));
    fs::create_dir(&temp).unwrap();
    test(&temp);
    fs::remove_dir_all(temp).unwrap();
}
