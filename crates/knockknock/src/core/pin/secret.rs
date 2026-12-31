//! The PIN as typed. It is wiped when dropped and cannot be printed or copied.

use std::fmt;

use zeroize::Zeroizing;

/// The 0.7 limits.
const MIN_LEN: usize = 6;
const MAX_LEN: usize = 32;

pub struct Pin(Zeroizing<String>);

/// Why the text is not a PIN. It never carries the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PinFormatError {
    #[error("wrong length")]
    Length,
    #[error("not only digits")]
    NotDigits,
}

impl Pin {
    /// Takes the text over, so that it is wiped even when it is refused.
    pub fn new(typed: String) -> Result<Self, PinFormatError> {
        let typed = Zeroizing::new(typed);
        if !(MIN_LEN..=MAX_LEN).contains(&typed.len()) {
            return Err(PinFormatError::Length);
        }
        if !typed.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(PinFormatError::NotDigits);
        }
        Ok(Self(typed))
    }

    pub(crate) fn digits(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Pin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pin(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(text: &str) -> Result<Pin, PinFormatError> {
        Pin::new(text.to_string())
    }

    #[test]
    fn six_to_thirty_two_ascii_digits() {
        assert!(pin("123456").is_ok());
        assert!(pin(&"1".repeat(32)).is_ok());
        for text in ["", "12345", &"1".repeat(33)] {
            assert_eq!(pin(text).unwrap_err(), PinFormatError::Length, "{text}");
        }
        // The last one is six Arabic-Indic digits.
        for text in ["12345a", "abcdef", "12 456", "١٢٣٤٥٦"] {
            assert_eq!(pin(text).unwrap_err(), PinFormatError::NotDigits, "{text}");
        }
    }

    #[test]
    fn debug_output_hides_the_digits() {
        let shown = format!("{:?}", pin("918273").unwrap());
        assert_eq!(shown, "Pin(..)");
    }
}
