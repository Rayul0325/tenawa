//! The screen token: "is the screen I saw still the screen".
//!
//! The token names the screen as it is, before anything is redacted for an
//! outside caller. So it must not be something a caller can compute: one
//! who sees a redacted screen knows everything but the redacted characters
//! and could try candidates for them (a PIN, a short password) until the
//! token fits. The token is therefore keyed with a secret of the computer
//! the session lives on (HMAC-SHA-256), which no caller is ever given.

use sha2::{Digest, Sha256};

/// Length of a screen token in characters.
const TOKEN_LEN: usize = 16;

/// The block size of SHA-256 in bytes, which HMAC is built on.
const BLOCK: usize = 64;

/// The screen text the token is built from: trailing whitespace of every line
/// and trailing blank lines are dropped; everything else is kept.
pub fn normalize_screen(screen: &str) -> String {
    let mut lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// 16 lowercase hex characters naming the screen text for whoever holds
/// `key`: equal for equal screens (after [`normalize_screen`]) under the same
/// key, different when a character differs, and different under another key.
///
/// `key` is the secret of the computer the session lives on. Without it the
/// token of a text cannot be computed, so a token says nothing about a
/// screen to somebody who is guessing at a part of it.
pub fn screen_token(key: &[u8], screen: &str) -> String {
    const HEX: [char; 16] = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f'];
    let digest = hmac_sha256(key, normalize_screen(screen).as_bytes());
    let mut token = String::with_capacity(TOKEN_LEN);
    for byte in digest.iter().take(TOKEN_LEN / 2) {
        token.push(HEX[usize::from(byte >> 4)]);
        token.push(HEX[usize::from(byte & 0x0f)]);
    }
    token
}

/// HMAC-SHA-256 of `message` under `key` (RFC 2104): a key longer than a
/// block is hashed first, a shorter one is filled up with zeros; then
/// `H((key ^ opad) || H((key ^ ipad) || message))`.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The test cases 1, 2 and 6 of RFC 4231: a short key, a key shorter
    /// than the digest, and a key longer than a block.
    #[test]
    fn the_keyed_hash_is_hmac_sha256() {
        assert_eq!(
            hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex(&hmac_sha256(&[0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First")),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }
}
