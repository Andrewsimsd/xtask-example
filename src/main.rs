//! A minimal target for the xtask checks.
//!
//! [`main`] prints the message built by [`greeting`]. The unit test exercises
//! the formatting without capturing terminal output.

/// Print a greeting for the world to standard output.
///
/// # Panics
///
/// Panics if writing to standard output fails.
///
/// # See also
///
/// - [`greeting`]
/// - [`std::println`]
fn main() {
    println!("{}", greeting("world"));
}

/// Return a greeting with the supplied name, capitalization and punctuation intact.
///
/// # See also
///
/// - [`main`]
/// - [`String`]
/// - [`std::format`]
fn greeting(name: &str) -> String {
    format!("Hello, {name}!")
}

#[cfg(test)]
mod tests {
    use super::greeting;

    /// Check both the example's output and a different recipient.
    ///
    /// # See also
    ///
    /// - [`greeting`]
    /// - [`crate::main`]
    #[test]
    fn greets_the_supplied_name() {
        assert_eq!(greeting("world"), "Hello, world!");
        assert_eq!(greeting("Rust"), "Hello, Rust!");
    }
}
