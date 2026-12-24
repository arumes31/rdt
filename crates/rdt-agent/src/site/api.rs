//! What the engine on a PC asks the agent for. Its key and address are in a file on the encrypted share.

use std::sync::Arc;

use super::screens::{pass_on, wait};
use super::Agent;
use crate::https::{Request, Response};
use crate::protocol::{AliveRequest, PrepareRequest, Report, ScreenWanted, SecretsReply, SecretsRequest};
use crate::util::{same_secret, screen_token};

pub fn answer(agent: &Arc<Agent>, request: Request) -> Response {
    if request.path == "/screen" {
        return screen(agent, &request);
    }
    if !same_secret(request.bearer(), &agent.membership.local_key) {
        return Response::error(401, "wrong key");
    }
    route(agent, &request).unwrap_or_else(|response| response)
}

/// Whether the caller has a key at all. Asked before a large body is read.
pub fn knows(agent: &Agent, request: &Request) -> bool {
    let key = &agent.membership.local_key;
    let deployment = request.query.get("deployment").map_or("", String::as_str);
    same_secret(request.bearer(), key) || same_secret(request.bearer(), &screen_token(key, deployment))
}

/// The progress screen of a PC: it has a key for this one thing.
fn screen(agent: &Arc<Agent>, request: &Request) -> Response {
    let get = |name: &str| request.query.get(name).map_or("", String::as_str);
    let deployment = get("deployment");
    if deployment.is_empty() || !same_secret(request.bearer(), &screen_token(&agent.membership.local_key, deployment)) {
        return Response::error(401, "wrong key");
    }
    // The end of the deployment ends this too, also while the master does not answer.
    if agent.store.is_finished(deployment).unwrap_or(false) {
        let answer = ScreenWanted {
            finished: true,
            ..ScreenWanted::default()
        };
        return Response::json(200, &answer);
    }
    let answer = match request.method.as_str() {
        "GET" => ScreenWanted {
            wanted: wait(agent, deployment),
            ..ScreenWanted::default()
        },
        "POST" => {
            let control = get("control") == "1";
            pass_on(agent, deployment, &request.body, get("note"), control).unwrap_or_default()
        }
        _ => return Response::error(405, "GET or POST"),
    };
    Response::json(200, &answer)
}

fn route(agent: &Arc<Agent>, request: &Request) -> Result<Response, Response> {
    let failed = |error: std::io::Error| Response::error(500, &error.to_string());
    let deployment = || request.query.get("deployment").map_or("", String::as_str);
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/prepare") => {
            let asked: PrepareRequest = request.json()?;
            let status = agent
                .preparations
                .start(agent, asked)
                .map_err(|why| Response::error(400, &why))?;
            Ok(Response::json(200, &status))
        }
        ("GET", "/prepare") => {
            // A PC that shows the progress is alive, also when the download takes days.
            agent.store.alive(deployment(), false, agent.time()).map_err(failed)?;
            match agent.preparations.status(deployment()) {
                Some(status) => Ok(Response::json(200, &status)),
                // The agent restarted: the PC asks again with its list.
                None => Err(Response::error(404, "no preparation for this deployment")),
            }
        }
        ("DELETE", "/prepare") => {
            agent.preparations.cancel(deployment());
            // Its files are free again. What arrived stays: it is likely needed soon.
            let now = agent.time();
            agent.store.alive(deployment(), true, now).map_err(failed)?;
            let used = agent.store.in_use(now).map_err(failed)?;
            agent
                .downloads
                .drop_waiting(super::fetch::Priority::Deployment, |hash| used.contains(hash));
            Ok(Response::empty(204))
        }
        ("POST", "/alive") => {
            let alive: AliveRequest = request.json()?;
            agent
                .store
                .alive(&alive.deployment, alive.finished, agent.time())
                .map_err(failed)?;
            if alive.finished {
                agent.preparations.forget(&alive.deployment);
            }
            Ok(Response::empty(204))
        }
        ("POST", "/secrets") => {
            let asked: SecretsRequest = request.json()?;
            let reply: SecretsReply = agent.secrets(&asked).map_err(failed)?;
            Ok(Response::json(200, &reply))
        }
        ("POST", "/reports") => {
            let report: Report = request.json()?;
            agent.report(&report).map_err(failed)
        }
        _ => Err(Response::error(404, "not found")),
    }
}
