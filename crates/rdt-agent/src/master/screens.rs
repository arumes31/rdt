//! The screen of a PC at a site, while an admin looks at it.
//!
//! Nobody can reach the PCs from here. The agent asks which screens are wanted, the PC asks its agent,
//! and each picture takes the same way back. Pictures stay in memory and only as long as somebody looks.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A viewer asks every second. After this silence nobody looks any more.
const LOOKING: Duration = Duration::from_secs(10);
pub const MAX_PICTURE: usize = 2 * 1024 * 1024;

struct View {
    until: Instant,
    number: u64,
    picture: Vec<u8>,
    note: String,
    heard: Option<Instant>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// The viewer was not looking before.
    pub started: bool,
    /// Grows with every new picture.
    pub number: u64,
    /// Only when it is newer than the one the viewer has.
    pub picture: Option<Vec<u8>>,
    /// Why there is no picture, from the PC.
    pub note: String,
    /// Seconds since the PC last answered.
    pub age: Option<u64>,
}

/// By site and deployment: a site can only answer for its own PCs.
#[derive(Default)]
pub struct Screens(Mutex<HashMap<(String, String), View>>);

impl Screens {
    fn views(&self) -> MutexGuard<'_, HashMap<(String, String), View>> {
        let mut views = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        views.retain(|_, view| view.until > now);
        views
    }

    /// The newest picture, and a sign that somebody looks.
    pub fn look(&self, site: &str, deployment: &str, have: u64) -> Look {
        let mut views = self.views();
        let key = (site.to_string(), deployment.to_string());
        let started = !views.contains_key(&key);
        let until = Instant::now() + LOOKING;
        let view = views.entry(key).or_insert_with(|| View {
            until,
            number: 0,
            picture: Vec::new(),
            note: String::new(),
            heard: None,
        });
        view.until = until;
        Look {
            started,
            number: view.number,
            picture: (view.number > have && !view.picture.is_empty()).then(|| view.picture.clone()),
            note: view.note.clone(),
            age: view.heard.map(|t| t.elapsed().as_secs()),
        }
    }

    /// The deployments of a site somebody looks at, sorted.
    pub fn wanted(&self, site: &str) -> Vec<String> {
        let mut wanted: Vec<String> = self
            .views()
            .keys()
            .filter(|(s, _)| s == site)
            .map(|(_, deployment)| deployment.clone())
            .collect();
        wanted.sort();
        wanted
    }

    /// Take a picture, or a note why there is none. Returns whether somebody still looks.
    pub fn put(&self, site: &str, deployment: &str, picture: &[u8], note: &str) -> bool {
        let mut views = self.views();
        let Some(view) = views.get_mut(&(site.to_string(), deployment.to_string())) else {
            return false;
        };
        view.heard = Some(Instant::now());
        view.note = note.chars().filter(|c| !c.is_control()).take(200).collect();
        // Nothing but a JPEG reaches the browser.
        if picture.starts_with(&[0xff, 0xd8, 0xff]) && picture.len() <= MAX_PICTURE {
            view.picture = picture.to_vec();
            view.number += 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_exists_only_while_somebody_looks() {
        let screens = Screens::default();
        let jpeg = [0xff, 0xd8, 0xff, 1];
        assert!(!screens.put("a", "1", &jpeg, ""));
        assert!(screens.wanted("a").is_empty());
        let first = screens.look("a", "1", 0);
        assert!(first.started && first.picture.is_none() && first.age.is_none());
        assert_eq!(screens.wanted("a"), ["1"]);
        // Another site cannot answer for this PC, and learns nothing of it.
        assert!(screens.wanted("b").is_empty() && !screens.put("b", "1", &jpeg, ""));
        assert!(screens.put("a", "1", &jpeg, ""));
        assert!(screens.put("a", "1", b"<script>", "locked\r\n"));
        let look = screens.look("a", "1", 0);
        assert_eq!(
            (look.started, look.number, look.picture),
            (false, 1, Some(jpeg.to_vec()))
        );
        assert_eq!((look.note.as_str(), look.age), ("locked", Some(0)));
        assert_eq!(screens.look("a", "1", 1).picture, None);
        for view in screens.0.lock().unwrap().values_mut() {
            view.until = Instant::now();
        }
        assert!(!screens.put("a", "1", &jpeg, "") && screens.wanted("a").is_empty());
    }
}
