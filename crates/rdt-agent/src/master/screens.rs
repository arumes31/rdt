//! The screen of a PC that is being deployed, while an admin looks at it, and their mouse and keyboard.
//!
//! Nobody can reach the PCs from here. A PC of the main share asks this server. The agent asks which screens are wanted, the PC asks its agent,
//! and each picture takes the same way back. Pictures stay in memory and only as long as somebody looks.

use std::collections::{HashMap, HashSet, VecDeque};

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::protocol::{Input, ScreenWanted};

/// A viewer asks every second. After this silence nobody looks any more.
const LOOKING: Duration = Duration::from_secs(10);
pub const MAX_PICTURE: usize = 2 * 1024 * 1024;
/// More than a PC takes in a second is not worth keeping: the admin sees that it does not answer.
const MAX_INPUTS: usize = 256;
/// A PC that was silent this long restarts or shows something else by now. What was clicked and typed
/// for the old screen must not run on the new one.
const SILENT: Duration = Duration::from_secs(8);
/// Finished deployments that must not be opened again.
const MAX_CLOSED: usize = 5000;

struct View {
    until: Instant,
    number: u64,
    picture: Vec<u8>,
    note: String,
    heard: Option<Instant>,
    inputs: VecDeque<Input>,
    controllable: bool,
    /// An admin took control. Without that, no input is passed on.
    controlled: bool,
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
    /// The PC takes mouse and keyboard.
    pub controllable: bool,
    /// An admin has control.
    pub controlled: bool,
}

impl View {
    fn silent(&self) -> bool {
        self.heard.is_none_or(|t| t.elapsed() > SILENT)
    }
}

type Key = (String, String);

/// By site and deployment: a site can only answer for its own PCs. The main share has an empty site.
#[derive(Default)]
pub struct Screens {
    views: Mutex<HashMap<Key, View>>,
    closed: Mutex<(HashSet<Key>, VecDeque<Key>)>,
}

impl Screens {
    /// The deployment is over: nobody can look at the PC or control it any more.
    pub fn close(&self, site: &str, deployment: &str) {
        let key = (site.to_string(), deployment.to_string());
        self.views().remove(&key);
        let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if closed.0.insert(key.clone()) {
            closed.1.push_back(key);
        }
        while closed.1.len() > MAX_CLOSED {
            if let Some(old) = closed.1.pop_front() {
                closed.0.remove(&old);
            }
        }
    }

    pub fn is_closed(&self, site: &str, deployment: &str) -> bool {
        let closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        closed.0.contains(&(site.to_string(), deployment.to_string()))
    }

    fn views(&self) -> MutexGuard<'_, HashMap<Key, View>> {
        let mut views = self.views.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        views.retain(|_, view| view.until > now);
        views
    }

    /// The newest picture, and a sign that somebody looks. `None` when the deployment is over.
    pub fn look(&self, site: &str, deployment: &str, have: u64) -> Option<Look> {
        if self.is_closed(site, deployment) {
            return None;
        }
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
            inputs: VecDeque::new(),
            controllable: false,
            controlled: false,
        });
        view.until = until;
        Some(Look {
            started,
            number: view.number,
            picture: (view.number > have && !view.picture.is_empty()).then(|| view.picture.clone()),
            note: view.note.clone(),
            age: view.heard.map(|t| t.elapsed().as_secs()),
            controllable: view.controllable,
            controlled: view.controlled && !view.silent(),
        })
    }

    /// Begin or end the control. Only for a PC that somebody looks at and that allows it.
    pub fn take(&self, site: &str, deployment: &str, on: bool) -> bool {
        let mut views = self.views();
        match views.get_mut(&(site.to_string(), deployment.to_string())) {
            Some(view) if view.controllable => {
                view.controlled = on;
                view.inputs.clear();
                true
            }
            _ => false,
        }
    }

    /// Mouse and keyboard for a PC somebody looks at. Returns whether the PC will get them.
    pub fn control(&self, site: &str, deployment: &str, inputs: Vec<Input>) -> bool {
        let mut views = self.views();
        let Some(view) = views
            .get_mut(&(site.to_string(), deployment.to_string()))
            .filter(|v| v.controllable && v.controlled && !v.silent() && v.inputs.len() + inputs.len() <= MAX_INPUTS)
        else {
            return false;
        };
        view.inputs.extend(inputs);
        true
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

    /// Take a picture, or a note why there is none. Answers what the PC does next.
    pub fn put(&self, site: &str, deployment: &str, picture: &[u8], note: &str, controllable: bool) -> ScreenWanted {
        if self.is_closed(site, deployment) {
            return ScreenWanted {
                finished: true,
                ..ScreenWanted::default()
            };
        }
        let mut views = self.views();
        let Some(view) = views.get_mut(&(site.to_string(), deployment.to_string())) else {
            return ScreenWanted::default();
        };
        if view.silent() {
            view.inputs.clear();
            view.controlled = false;
        }
        view.controllable = controllable;
        view.heard = Some(Instant::now());
        view.note = note.chars().filter(|c| !c.is_control()).take(200).collect();
        // Nothing but a JPEG reaches the browser.
        if picture.starts_with(&[0xff, 0xd8, 0xff]) && picture.len() <= MAX_PICTURE {
            view.picture = picture.to_vec();
            view.number += 1;
        }
        ScreenWanted {
            wanted: true,
            finished: false,
            inputs: view.inputs.drain(..).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_exists_only_while_somebody_looks() {
        let screens = Screens::default();
        let jpeg = [0xff, 0xd8, 0xff, 1];
        assert!(!screens.put("a", "1", &jpeg, "", true).wanted);
        assert!(screens.wanted("a").is_empty());
        let first = screens.look("a", "1", 0).unwrap();
        assert!(first.started && first.picture.is_none() && first.age.is_none());
        assert_eq!(screens.wanted("a"), ["1"]);
        // Another site cannot answer for this PC, and learns nothing of it.
        assert!(screens.wanted("b").is_empty() && !screens.put("b", "1", &jpeg, "", true).wanted);
        assert!(screens.put("a", "1", &jpeg, "", true).wanted);
        assert!(screens.put("a", "1", b"<script>", "locked\r\n", true).wanted);
        let look = screens.look("a", "1", 0).unwrap();
        assert_eq!(
            (look.started, look.number, look.picture),
            (false, 1, Some(jpeg.to_vec()))
        );
        assert_eq!((look.note.as_str(), look.age), ("locked", Some(0)));
        assert_eq!(screens.look("a", "1", 1).unwrap().picture, None);
        for view in screens.views.lock().unwrap().values_mut() {
            view.until = Instant::now();
        }
        assert!(!screens.put("a", "1", &jpeg, "", true).wanted && screens.wanted("a").is_empty());
    }

    #[test]
    fn control_reaches_one_pc_and_ends_with_the_deployment() {
        let screens = Screens::default();
        let click = || vec![Input::Down { b: 0, x: 0.5, y: 0.5 }];
        assert!(!screens.control("a", "1", click()), "nobody looks at it");
        screens.look("a", "1", 0);
        assert!(!screens.take("a", "1", true), "the PC has not answered yet");
        screens.put("a", "1", b"", "", false);
        assert!(!screens.take("a", "1", true), "the rules allow looking only");
        screens.put("a", "1", b"", "", true);
        assert!(!screens.control("a", "1", click()), "nobody took control");
        assert!(screens.take("a", "1", true) && !screens.take("b", "1", true));
        assert!(screens.control("a", "1", click()) && !screens.control("a", "2", click()));
        assert_eq!(screens.put("a", "1", b"", "", true).inputs, click());
        assert!(
            screens.put("a", "1", b"", "", true).inputs.is_empty(),
            "each input goes once"
        );
        assert!(!screens.control("a", "1", vec![Input::Wheel { d: 1 }; MAX_INPUTS + 1]));

        // The PC restarts: what was meant for the old screen is dropped, and control must be taken again.
        screens.control("a", "1", click());
        screens.views.lock().unwrap().values_mut().for_each(|v| v.heard = None);
        assert!(!screens.control("a", "1", click()) && !screens.look("a", "1", 0).unwrap().controlled);
        assert!(screens.put("a", "1", b"", "", true).inputs.is_empty());
        assert!(!screens.control("a", "1", click()));

        screens.take("a", "1", true);
        screens.close("a", "1");
        let answer = screens.put("a", "1", b"", "", true);
        assert!(answer.finished && !answer.wanted && answer.inputs.is_empty());
        assert!(screens.look("a", "1", 0).is_none() && !screens.control("a", "1", click()));
        assert!(screens.look("b", "1", 0).is_some());
    }

    #[test]
    fn inputs_are_checked() {
        let good = r#"[{"t":"move","x":0,"y":1},{"t":"key","k":13,"m":["ctrl","alt"]},{"t":"text","s":"ä€"},{"t":"desktop","on":true}]"#;
        let good: Vec<Input> = serde_json::from_str(good).unwrap();
        assert!(good.iter().all(Input::is_valid));
        for bad in [
            Input::Move { x: 1.5, y: 0.0 },
            Input::Move { x: f64::NAN, y: 0.0 },
            Input::Down { b: 3, x: 0.0, y: 0.0 },
            Input::Wheel { d: i32::MIN },
            Input::Key { k: 0, m: Vec::new() },
            Input::Text { s: "a\nb".into() },
            Input::Text { s: "x".repeat(201) },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }
}
