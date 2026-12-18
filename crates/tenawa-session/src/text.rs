//! Text comparison shared by name lookup and by later filters.

use unicode_normalization::UnicodeNormalization;

/// `text` in Unicode normalization form C.
///
/// Korean names and folders reach tenawa both composed (NFC) and decomposed
/// (NFD, as macOS file names are). Compare them only after passing both sides
/// through this function. Nothing else changes: case and spacing are kept.
pub fn nfc(text: &str) -> String {
    text.nfc().collect()
}
