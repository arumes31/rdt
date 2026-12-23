//! Passes the screen of a PC on to the master, while an admin looks at it there.

use std::io;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ring::hmac;

use super::Agent;
use crate::https::{call, percent_encode, Connection};
use crate::protocol::{ScreenWanted, ScreensWanted};

/// How long a PC waits for an answer. Longer than that, and it asks again.
const HOLD: Duration = Duration::from_secs(20);
const LOOK: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct Screens(Mutex<Vec<String>>);

impl Screens {
    fn wanted(&self) -> Vec<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set(&self, wanted: Vec<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = wanted;
    }
}

/// Opens the screen of one deployment and nothing else: the progress screen that uses it runs as the
/// signed-in user, who must not get the key of the agent. The engine works it out in the same way.
pub fn token(local_key: &str, deployment: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, local_key.as_bytes());
    crate::util::hex(hmac::sign(&key, format!("screen:{deployment}").as_bytes()).as_ref())
}

/// Keep asking the master which screens it wants, as long as PCs are being deployed.
pub fn watch(agent: &Agent) {
    while !agent.stopping() {
        let busy = agent.store.running(agent.time()).is_ok_and(|r| !r.is_empty());
        if !busy {
            agent.screens.set(Vec::new());
            pause(agent, Duration::from_secs(3));
            continue;
        }
        let known = agent.screens.wanted().join(",");
        let target = format!("/agent/v1/screens?known={}", percent_encode(&known));
        match call::<(), ScreensWanted>(&agent.endpoint, "GET", &target, None) {
            Ok(answer) => agent.screens.set(answer.deployments),
            Err(_) => {
                // The status report tells what is wrong with the connection.
                agent.screens.set(Vec::new());
                pause(agent, Duration::from_secs(10));
            }
        }
    }
}

fn pause(agent: &Agent, time: Duration) {
    let started = Instant::now();
    while started.elapsed() < time && !agent.stopping() {
        std::thread::sleep(LOOK);
    }
}

/// Hold the question of a PC until somebody looks at its screen.
pub fn wait(agent: &Agent, deployment: &str) -> bool {
    let started = Instant::now();
    while !agent.stopping() {
        if agent.screens.wanted().iter().any(|d| d == deployment) {
            return true;
        }
        if started.elapsed() > HOLD {
            break;
        }
        std::thread::sleep(LOOK);
    }
    false
}

/// Pass a picture on. The PC waits for the answer, so a slow line gets fewer pictures instead of a queue.
pub fn pass_on(agent: &Agent, deployment: &str, picture: &[u8], note: &str) -> io::Result<bool> {
    let mut connection = Connection::open(&agent.endpoint)?;
    let target = format!(
        "/agent/v1/screen?deployment={}&note={}",
        percent_encode(deployment),
        percent_encode(note)
    );
    let answer = connection.send("POST", &target, &[("Connection", "close".into())], picture)?;
    let bytes = connection.read_all(64 * 1024)?;
    if answer.status != 200 {
        return Ok(false);
    }
    let reply: ScreenWanted = serde_json::from_slice(&bytes)?;
    Ok(reply.wanted)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_engine_works_out_the_same_token() {
        // The engine tests compare with the same value.
        let expected = "a0be5ccc5300039f22da49f5bab6d84e00d9749ec99ae205ed0bc1c92911f357";
        assert_eq!(super::token("local key", "{1}"), expected);
        assert_ne!(super::token("local key", "{2}"), expected);
    }
}
