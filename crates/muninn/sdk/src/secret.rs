//! A string that never prints itself.
//!
//! The type lives in `muninn-core` so provider options can carry keys; the
//! SDK re-exports it.

pub use muninn_core::secret::Secret;

#[cfg(test)]
mod tests {
    use super::Secret;

    #[test]
    fn debug_output_never_contains_the_value() {
        let secret = Secret::new("hunter2-secret");
        let printed = format!("{secret:?} {:#?}", Some(&secret));
        assert!(!printed.contains("hunter2-secret"), "{printed}");
        assert!(printed.contains("Secret(***)"));
    }

    #[test]
    fn expose_returns_the_value() {
        let secret = Secret::from("token");
        assert_eq!(secret.expose(), "token");
        assert!(!secret.is_empty());
        assert!(Secret::default().is_empty());
    }
}
