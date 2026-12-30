//! A string that never prints itself.

use std::fmt;

/// A credential such as a password or API key.
///
/// `Debug` prints `Secret(***)`. Read the value only where it is handed to the
/// component that needs it, through [`Secret::expose`].
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wrap a credential.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The credential itself.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the credential is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret(***)")
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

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
