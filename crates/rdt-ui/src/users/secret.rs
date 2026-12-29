//! Passwords, and how often somebody may guess one.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::Mutex;

use rdt_agent::util::{hex, now, random_hex, sha256, unhex};
use ring::pbkdf2;

/// What OWASP recommends for PBKDF2 with SHA-256. A stored hash keeps its own number, so this one may grow.
/// A debug build is for tests, which check many passwords.
const ROUNDS: u32 = if cfg!(debug_assertions) { 10_000 } else { 600_000 };
const KIND: &str = "pbkdf2-sha256";
const SHORTEST: usize = 12;
const LONGEST: usize = 200;
/// How a personal API token begins, so that people and scanners recognise one.
pub(super) const TOKEN: &str = "rdt_";
/// Wrong passwords before an account has to wait, and how long: longer each time.
const FREE_GUESSES: u32 = 5;
const FIRST_WAIT: u64 = 30;
const LONGEST_WAIT: u64 = 15 * 60;
const MAX_NAMES: usize = 1000;

/// For values that are random enough: nobody finds a session or a token by its hash.
pub(super) fn digest(value: &str) -> String {
    sha256(value.as_bytes())
}

fn derive(password: &str, salt: &[u8], rounds: u32) -> [u8; 32] {
    let mut out = [0; 32];
    let rounds = NonZeroU32::new(rounds).unwrap_or(NonZeroU32::MIN);
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, rounds, salt, password.as_bytes(), &mut out);
    out
}

pub(super) fn hash(password: &str) -> String {
    let salt = random_hex(16);
    let key = derive(password, salt.as_bytes(), ROUNDS);
    format!("{KIND}${ROUNDS}${salt}${}", hex(&key))
}

/// Whether the password is the right one. Without a stored hash it takes as long, and is not.
pub(super) fn matches(password: &str, stored: Option<&str>) -> bool {
    let parts: Vec<&str> = stored.unwrap_or_default().split('$').collect();
    if let [KIND, rounds, salt, key] = parts[..] {
        if let (Ok(rounds), Some(key)) = (rounds.parse::<u32>(), unhex(key)) {
            let rounds = NonZeroU32::new(rounds).unwrap_or(NonZeroU32::MIN);
            let kind = pbkdf2::PBKDF2_HMAC_SHA256;
            return pbkdf2::verify(kind, rounds, salt.as_bytes(), password.as_bytes(), &key).is_ok();
        }
    }
    derive(password, b"nobody has this name", ROUNDS);
    false
}

/// A password for the first sign-in: easy to read out and to type.
pub(super) fn once() -> String {
    // Without the characters that look like others. 32 of them: each byte gives one without favouring any.
    const SIGNS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let bytes = unhex(&random_hex(16)).unwrap_or_default();
    let signs: Vec<char> = bytes.iter().map(|b| char::from(SIGNS[usize::from(*b) % 32])).collect();
    let groups: Vec<String> = signs.chunks(4).map(|group| group.iter().collect()).collect();
    groups.join("-")
}

/// What is wrong with a password somebody wants.
pub(super) fn weakness(password: &str, name: &str) -> Option<String> {
    let length = password.chars().count();
    if !(SHORTEST..=LONGEST).contains(&length) {
        return Some(format!("a password has {SHORTEST} to {LONGEST} characters"));
    }
    let (low, name) = (password.to_lowercase(), name.to_lowercase());
    let first = name.split('@').next().unwrap_or_default();
    if first.len() >= 4 && low.contains(first) {
        return Some("the password must not contain the user name".into());
    }
    let mut signs: Vec<char> = low.chars().collect();
    signs.sort_unstable();
    signs.dedup();
    (signs.len() < 5).then(|| "the password repeats too few characters".into())
}

/// Wrong passwords by name, also for names nobody has: the answer must not tell which ones exist.
#[derive(Default)]
pub(crate) struct Guesses(Mutex<HashMap<String, (u32, u64)>>);

impl Guesses {
    fn list(&self) -> std::sync::MutexGuard<'_, HashMap<String, (u32, u64)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Seconds until the next try.
    pub fn wait(&self, name: &str) -> u64 {
        let until = self.list().get(&name.to_lowercase()).map_or(0, |(_, until)| *until);
        until.saturating_sub(now())
    }

    /// Returns whether the account has to wait from now on.
    pub fn wrong(&self, name: &str) -> bool {
        let mut list = self.list();
        if list.len() >= MAX_NAMES {
            list.retain(|_, (_, until)| *until > now());
            if list.len() >= MAX_NAMES {
                list.clear();
            }
        }
        let (count, until) = list.entry(name.to_lowercase()).or_default();
        *count += 1;
        if *count < FREE_GUESSES {
            return false;
        }
        let doubled = FIRST_WAIT << (*count - FREE_GUESSES).min(10);
        *until = now() + doubled.min(LONGEST_WAIT);
        true
    }

    pub fn right(&self, name: &str) {
        self.list().remove(&name.to_lowercase());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_matches_only_itself() {
        let kept = hash("correct horse battery");
        assert!(matches("correct horse battery", Some(&kept)));
        assert!(!kept.contains("horse"));
        assert_ne!(kept, hash("correct horse battery"), "each has its own salt");
        for (password, stored) in [
            ("Correct horse battery", Some(kept.as_str())),
            ("", Some("")),
            ("x", None),
        ] {
            assert!(!matches(password, stored));
        }
    }

    #[test]
    fn weak_passwords_are_refused() {
        for bad in ["short", "aaaaaaaaaaaaaaaa", "my-name-is-MAXIMILIAN"] {
            assert!(weakness(bad, "maximilian@example.org").is_some(), "{bad}");
        }
        assert_eq!(weakness("a long enough one", "max"), None);
        assert_eq!(weakness(&once(), "max"), None);
        assert_eq!(once().len(), 19);
    }

    #[test]
    fn guessing_gets_slower() {
        let guesses = Guesses::default();
        for _ in 1..FREE_GUESSES {
            assert!(!guesses.wrong("Max"));
        }
        assert_eq!(guesses.wait("max"), 0);
        assert!(guesses.wrong("max"));
        let first = guesses.wait("MAX");
        assert!((FIRST_WAIT - 2..=FIRST_WAIT).contains(&first), "{first}");
        for _ in 0..40 {
            guesses.wrong("max");
        }
        assert!(guesses.wait("max") <= LONGEST_WAIT);
        assert_eq!(guesses.wait("eva"), 0);
        guesses.right("max");
        assert_eq!(guesses.wait("max"), 0);
    }
}
