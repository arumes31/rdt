//! Codes of an authenticator app (RFC 6238: six digits, a new one every 30 seconds).

use rdt_agent::util::{now, random_hex, same_secret, unhex};
use ring::hmac;

const SIGNS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const STEP: u64 = 30;

/// A new secret, as apps want it.
pub(super) fn secret() -> String {
    let bytes = unhex(&random_hex(20)).unwrap_or_default();
    let bits: String = bytes.iter().map(|b| format!("{b:08b}")).collect();
    let sign = |at: usize| usize::from_str_radix(&bits[at..at + 5], 2).map_or('A', |n| char::from(SIGNS[n]));
    (0..bits.len()).step_by(5).map(sign).collect()
}

fn bytes_of(secret: &str) -> Option<Vec<u8>> {
    let mut bits = String::new();
    for sign in secret.bytes() {
        let at = SIGNS.iter().position(|s| *s == sign)?;
        bits.push_str(&format!("{at:05b}"));
    }
    let whole = bits.len() / 8 * 8;
    (0..whole)
        .step_by(8)
        .map(|at| u8::from_str_radix(&bits[at..at + 8], 2).ok())
        .collect()
}

fn code(key: &[u8], step: u64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let tag = tag.as_ref();
    let at = usize::from(tag[19] & 15);
    let number = u32::from_be_bytes([tag[at] & 0x7f, tag[at + 1], tag[at + 2], tag[at + 3]]);
    format!("{:06}", number % 1_000_000)
}

/// The time step a code belongs to: now, or one before or after for a clock that is a little off.
pub(super) fn step_of(secret: &str, given: &str) -> Option<u64> {
    let key = bytes_of(secret)?;
    let given: String = given.chars().filter(char::is_ascii_digit).collect();
    let current = now() / STEP;
    [current, current - 1, current + 1]
        .into_iter()
        .find(|step| same_secret(&code(&key, *step), &given))
}

/// What the QR code holds.
pub(super) fn address(secret: &str, name: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    let name: String = name
        .chars()
        .map(|c| {
            let mut bytes = [0; 4];
            let coded = c.encode_utf8(&mut bytes).bytes().map(|b| format!("%{b:02X}")).collect();
            if plain(c) {
                c.to_string()
            } else {
                coded
            }
        })
        .collect();
    format!("otpauth://totp/RDT:{name}?secret={secret}&issuer=RDT")
}

#[cfg(test)]
pub(super) fn current(secret: &str) -> String {
    code(&bytes_of(secret).unwrap(), now() / STEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_those_of_the_standard() {
        // RFC 6238, appendix B, the last six of its eight digits.
        let key = b"12345678901234567890";
        for (time, expected) in [(59, "287082"), (1_111_111_109, "081804"), (20_000_000_000, "353130")] {
            assert_eq!(code(key, time / STEP), expected);
        }
        assert_eq!(bytes_of("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap(), key);
    }

    #[test]
    fn a_new_secret_works_and_a_wrong_code_does_not() {
        let secret = secret();
        assert_eq!(secret.len(), 32);
        let code = current(&secret);
        assert!(step_of(&secret, &format!("{} {}", &code[..3], &code[3..])).is_some());
        assert!(step_of(&secret, "").is_none() && step_of("not base32!", &code).is_none());
        assert_eq!(
            address("ABC", "max@example.org"),
            "otpauth://totp/RDT:max%40example.org?secret=ABC&issuer=RDT"
        );
    }
}
