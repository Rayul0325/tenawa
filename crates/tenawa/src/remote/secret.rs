//! Random values and their non-reversible forms, for what lives only as
//! long as a login takes: authorization codes, page tickets, confirmation
//! numbers.
//!
//! An authorization code and a page ticket are 256 random bits; the ticket
//! of a file link is 128 (the address that carries it is its own key, and a
//! person or an app may have to copy it: 32 characters). What is kept of
//! them, in memory, is their SHA-256: enough to recognize the value when it
//! comes back, useless for anything else.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use tenawa_store::KEY_PREFIX;

/// The digits of a confirmation number.
pub const NUMBER_DIGITS: usize = 6;

/// The random source of the operating system gave nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the operating system's random source is not available")]
pub struct NoRandom;

fn random_bytes<const N: usize>() -> Result<[u8; N], NoRandom> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| NoRandom)?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

/// A new authorization code: recognizable, and too long to be guessed.
pub fn new_code() -> Result<String, NoRandom> {
    Ok(format!("{KEY_PREFIX}ac_{}", hex(&random_bytes::<32>()?)))
}

/// A new page ticket: what ties one browser page to one waiting request.
pub fn new_ticket() -> Result<String, NoRandom> {
    Ok(hex(&random_bytes::<32>()?))
}

/// A new ticket of a file link: 128 random bits as 32 hexadecimal characters.
pub fn new_file_ticket() -> Result<String, NoRandom> {
    Ok(hex(&random_bytes::<16>()?))
}

/// A new `request` of an upload link: what the app that made the link asks
/// `status` with. 128 random bits as 32 hexadecimal characters, kept as they
/// are: it is not the ticket and opens nothing at the entrance.
pub fn new_file_request() -> Result<String, NoRandom> {
    Ok(hex(&random_bytes::<16>()?))
}

/// The random part of the name of a piece of an upload that is being written
/// (`.part-<this>`): 64 random bits as 16 hexadecimal characters.
pub fn new_piece_id() -> Result<String, NoRandom> {
    Ok(hex(&random_bytes::<8>()?))
}

/// A new request id: what tells one waiting request from every other. It
/// is no secret (the commands of the main computer show it).
pub fn new_request_id() -> Result<String, NoRandom> {
    Ok(format!("r_{}", hex(&random_bytes::<8>()?)))
}

/// A new confirmation number: six random digits, every number equally
/// likely.
pub fn new_number() -> Result<String, NoRandom> {
    const SPAN: u32 = 1_000_000;
    // Values at and above this would make the low numbers more likely.
    const FAIR_BELOW: u32 = u32::MAX - u32::MAX % SPAN;
    loop {
        let drawn = u32::from_le_bytes(random_bytes::<4>()?);
        if drawn < FAIR_BELOW {
            return Ok(format!("{:0width$}", drawn % SPAN, width = NUMBER_DIGITS));
        }
    }
}

/// The non-reversible form kept of a code or a ticket.
pub fn form_of(value: &str) -> String {
    hex(Sha256::digest(value.as_bytes()).as_slice())
}

/// The PKCE challenge of a code verifier, method `S256`: the SHA-256 of the
/// verifier in URL-safe base64 without padding (RFC 7636, section 4.2).
pub fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()).as_slice())
}

/// Whether two texts are the same, compared without stopping at the first
/// difference.
pub fn same(left: &str, right: &str) -> bool {
    left.len() == right.len() && left.bytes().zip(right.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// Whether `text` could be a PKCE code verifier: 43 to 128 characters of
/// the unreserved set (RFC 7636, section 4.1).
pub fn is_verifier(text: &str) -> bool {
    (43..=128).contains(&text.len())
        && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

/// Whether `text` could be an `S256` challenge: 43 characters of URL-safe
/// base64 (the form of 32 bytes).
pub fn is_challenge(text: &str) -> bool {
    text.len() == 43 && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_challenge_is_the_one_of_the_specification() {
        // RFC 7636, appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(challenge_of(verifier), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert!(is_verifier(verifier));
        assert!(is_challenge(&challenge_of(verifier)));
    }

    #[test]
    fn verifiers_and_challenges_have_their_shape() {
        assert!(!is_verifier(&"a".repeat(42)), "too short");
        assert!(is_verifier(&"a".repeat(43)));
        assert!(is_verifier(&"a".repeat(128)));
        assert!(!is_verifier(&"a".repeat(129)), "too long");
        assert!(!is_verifier(&format!("{}+", "a".repeat(43))), "a character outside the set");
        assert!(!is_challenge(&"a".repeat(42)));
        assert!(!is_challenge(&"a".repeat(44)));
        assert!(!is_challenge(&format!("{}=", "a".repeat(42))), "padding");
    }

    #[test]
    fn codes_tickets_and_numbers_are_random_and_shaped() {
        let (code, other) = (new_code().unwrap(), new_code().unwrap());
        assert_ne!(code, other);
        assert!(code.starts_with("tnw_ac_") && code.len() == 7 + 64, "{}", code.len());
        let ticket = new_ticket().unwrap();
        assert_eq!(ticket.len(), 64);
        assert_ne!(ticket, new_ticket().unwrap());

        let (first, second) = (new_file_ticket().unwrap(), new_file_ticket().unwrap());
        assert_ne!(first, second);
        for ticket in [&first, &second] {
            assert!(
                ticket.len() == 32 && ticket.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "{}",
                ticket.len()
            );
        }

        let (request, piece) = (new_file_request().unwrap(), new_piece_id().unwrap());
        assert!(request.len() == 32 && request.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(piece.len() == 16 && piece.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(request, new_file_request().unwrap());
        assert_ne!(piece, new_piece_id().unwrap());

        let numbers: HashSet<String> = (0..200).map(|_| new_number().unwrap()).collect();
        assert!(numbers.len() > 190, "numbers repeat: {}", numbers.len());
        for number in &numbers {
            assert!(number.len() == NUMBER_DIGITS && number.bytes().all(|b| b.is_ascii_digit()), "{number}");
        }
    }

    #[test]
    fn the_kept_form_is_not_the_value_and_recognizes_it() {
        let code = new_code().unwrap();
        let form = form_of(&code);
        assert_eq!(form.len(), 64);
        assert!(!form.contains(&code[7..]) && !code.contains(&form));
        assert_eq!(form, form_of(&code));
        assert_ne!(form, form_of(&new_code().unwrap()));
    }

    #[test]
    fn sameness_is_exact() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
        assert!(same("", ""));
    }
}
