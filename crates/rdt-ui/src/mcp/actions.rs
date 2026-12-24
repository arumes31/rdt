//! The tools that are more than one call of the API, and the confirmation of those that destroy.

use serde_json::{json, Map, Value};

use super::tools::Tool;
use super::{build, encode, rules, Answer, Session};
use crate::share::guid_key;

/// The fields an application is saved with.
const APPLICATION: [&str; 14] = [
    "sites",
    "name",
    "shortName",
    "version",
    "publisher",
    "language",
    "commandLine",
    "workingDirectory",
    "uninstallKey",
    "comments",
    "reboot",
    "platforms",
    "dependencies",
    "contentPaths",
];
const MACHINE: [&str; 7] = [
    "description",
    "serialNumber",
    "uuid",
    "assetTag",
    "macAddresses",
    "variables",
    "applications",
];
const MAX_LINES: u64 = 2000;

fn word<'a>(args: &'a Value, name: &str) -> &'a str {
    args[name].as_str().unwrap_or_default().trim()
}

fn answer(body: Value) -> Result<Answer, String> {
    Ok(Answer {
        status: 200,
        undo: None,
        body: body.to_string(),
    })
}

/// The entry of a list with this ID. GUIDs match with and without braces.
fn find(list: &Value, field: &str, id: &str) -> Result<Value, String> {
    list.as_array()
        .into_iter()
        .flatten()
        .find(|item| item[field].as_str().is_some_and(|v| guid_key(v) == guid_key(id)))
        .cloned()
        .ok_or_else(|| format!("there is no entry with the {field} {id}"))
}

/// What a person calls it.
fn label(item: &Value) -> String {
    let variables = item["variables"].as_array().into_iter().flatten();
    let named = variables
        .filter(|v| {
            v["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case("OSDComputerName"))
        })
        .filter_map(|v| v["value"].as_str());
    let fields = ["name", "computerName", "description", "serialNumber", "id", "guid"];
    named
        .chain(fields.iter().filter_map(|f| item[*f].as_str()))
        .find(|text| !text.trim().is_empty())
        .unwrap_or_default()
        .to_string()
}

fn contains(item: &Value, field: &str, wanted: &str) -> bool {
    let has = item[field].as_str().unwrap_or_default().to_lowercase();
    has.contains(&wanted.to_lowercase())
}

fn is(item: &Value, field: &str, wanted: &str) -> bool {
    wanted.is_empty() || item[field].as_str().unwrap_or_default().eq_ignore_ascii_case(wanted)
}

/// Take over the fields of `changes` that `allowed` names.
fn merge(current: &mut Value, changes: &Value, allowed: &[&str]) -> Result<(), String> {
    let changes = changes.as_object().ok_or("changes must be an object")?;
    if changes.is_empty() {
        return Err("changes is empty: nothing to do".into());
    }
    for (name, value) in changes {
        if !allowed.contains(&name.as_str()) {
            return Err(format!("'{name}' cannot be changed. Known are {}", allowed.join(", ")));
        }
        current[name] = value.clone();
    }
    Ok(())
}

/// Variables come as an object and are saved as a list. `null` removes one.
fn variables(current: &Value, changes: &Value) -> Result<Value, String> {
    let changes = changes
        .as_object()
        .ok_or("variables must be an object such as {\"OSDComputerName\": \"PC-1\"}")?;
    let mut list: Vec<Value> = current.as_array().cloned().unwrap_or_default();
    for (name, value) in changes {
        let text = match value {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
            _ => return Err(format!("the variable {name} needs a text")),
        };
        let at = list
            .iter()
            .position(|v| v["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)));
        match (at, text) {
            (Some(at), Some(text)) => list[at]["value"] = json!(text),
            (Some(at), None) => drop(list.remove(at)),
            (None, Some(text)) => list.push(json!({ "name": name, "value": text })),
            (None, None) => {}
        }
    }
    Ok(Value::Array(list))
}

impl Session {
    async fn sites(&self) -> Result<Value, String> {
        let all = self.json("GET", "/api/sites", None).await?;
        if all["enabled"] != true {
            return Err("this server has no sites: set RDT_SITES_BIND to use rdt-anywhere".into());
        }
        Ok(all)
    }

    /// What would happen, and the text that confirms it. `None`: nothing to confirm.
    async fn subject(&self, tool: &Tool, args: &Value) -> Result<Option<(String, String)>, String> {
        let named = |verb: &str, item: &Value| {
            let name = label(item);
            Some((format!("{verb} {name}"), name))
        };
        let (id, guid) = (word(args, "id"), word(args, "guid"));
        Ok(match tool.name {
            "set_task_sequence_xml" | "delete_task_sequence" => {
                let list = self.json("GET", "/api/task-sequences", None).await?;
                let verb = if tool.name.starts_with("set") {
                    "replace every step of the task sequence"
                } else {
                    "delete the task sequence"
                };
                named(verb, &find(&list, "id", id)?)
            }
            "remove_application" => {
                let list = self.json("GET", "/api/applications", None).await?;
                named("remove the application", &find(&list, "guid", guid)?)
            }
            "delete_machine" => {
                let list = self.json("GET", "/api/machines", None).await?;
                named("delete the machine record", &find(&list, "guid", guid)?)
            }
            "dismiss_deployment" => {
                let list = self.json("GET", "/api/monitoring", None).await?;
                named("take off the monitoring list", &find(&list, "id", id)?)
            }
            "approve_site" | "block_site" | "unblock_site" | "remove_site" => {
                let site = find(&self.sites().await?["sites"], "id", id)?;
                let from = site["joinedFrom"].as_str().unwrap_or_default();
                let verb = match tool.name {
                    "approve_site" => format!("give passwords and files to the agent that joined from {from} as"),
                    "block_site" => "block the agent of".into(),
                    "unblock_site" => "let in again the agent of".into(),
                    _ => "remove the site".to_string(),
                };
                named(&verb, &site)
            }
            "remove_rule" => {
                let (section, name) = (word(args, "section"), word(args, "name"));
                Some((
                    format!("remove {name} from [{section}] in {}", word(args, "file")),
                    name.into(),
                ))
            }
            "save_rules" => {
                let file = word(args, "file");
                Some((format!("replace the whole file {file}"), file.into()))
            }
            "rdt_api" => {
                // Nobody can tell from here what an endpoint does: a PUT replaces, a POST can start a job.
                let (method, path) = (word(args, "method").to_ascii_uppercase(), word(args, "path"));
                (method != "GET").then(|| (format!("send {method} {path}"), path.into()))
            }
            "rdt_build" => {
                let words: Vec<&str> = args["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let flag = ["--delete", "--force"].into_iter().find(|flag| words.contains(flag));
                flag.filter(|_| !words.contains(&"--dry-run"))
                    .map(|flag| (format!("run rdt {}", words.join(" ")), flag.into()))
            }
            other => return Err(format!("{other} cannot be confirmed")),
        })
    }

    pub(super) async fn confirmed(&self, tool: &Tool, args: &Value) -> Result<(), String> {
        let Some((what, wanted)) = self.subject(tool, args).await? else {
            return Ok(());
        };
        if word(args, "confirm") == wanted.trim() {
            return Ok(());
        }
        Err(format!(
            "Nothing was changed. This would {what}. Ask the user first, then call {} again with confirm set to \"{wanted}\"",
            tool.name
        ))
    }

    /// Change the text of a rule file on the condition that nobody else did meanwhile.
    async fn edit_rule(&self, args: &Value, value: Option<&str>) -> Result<Answer, String> {
        let path = format!("/api/settings/{}", encode(word(args, "file")));
        let current = self.json("GET", &path, None).await?;
        let base = current["content"].as_str().unwrap_or_default();
        let content = rules::change(base, word(args, "section"), word(args, "name"), value)?;
        self.request("PUT", &path, Some(&json!({ "content": content, "base": base })))
            .await
    }

    /// The newest entries of a list that fit the arguments, without the fields in `without`.
    fn pick(&self, list: &Value, args: &Value, state: &str, without: &[&str]) -> Value {
        let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 1000) as usize;
        let fitting: Vec<&Value> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| contains(d, "computerName", word(args, "computer")))
            .filter(|d| is(d, state, word(args, state)) && is(d, "site", word(args, "site")))
            .collect();
        let shown: Vec<Value> = fitting
            .iter()
            .take(limit)
            .map(|d| {
                let mut entry = (*d).clone();
                if let Some(fields) = entry.as_object_mut() {
                    fields.retain(|name, _| !without.contains(&name.as_str()));
                }
                entry
            })
            .collect();
        json!({ "found": fitting.len(), "shown": shown.len(), "deployments": shown })
    }

    pub(super) async fn act(&self, tool: &Tool, args: &Value) -> Result<Answer, String> {
        match tool.name {
            "get_application" => {
                let guid = word(args, "guid");
                let mut app = find(&self.json("GET", "/api/applications", None).await?, "guid", guid)?;
                let uses = |list: Value| -> Vec<String> {
                    let of = |item: &&Value| {
                        let list = item["applications"].as_array().into_iter().flatten();
                        list.filter_map(Value::as_str).any(|g| guid_key(g) == guid_key(guid))
                    };
                    list.as_array().into_iter().flatten().filter(of).map(label).collect()
                };
                app["usedBySequences"] = json!(uses(self.json("GET", "/api/task-sequences", None).await?));
                app["usedByMachines"] = json!(uses(self.json("GET", "/api/machines", None).await?));
                answer(app)
            }
            "update_application" => {
                let guid = word(args, "guid");
                let mut app = find(&self.json("GET", "/api/applications", None).await?, "guid", guid)?;
                merge(&mut app, &args["changes"], &APPLICATION)?;
                self.request("PUT", &format!("/api/applications/{}", encode(guid)), Some(&app))
                    .await
            }
            "remove_application" => {
                let body = json!({ "guids": [word(args, "guid")], "detach": args["detach"] == true });
                self.request("POST", "/api/applications/remove", Some(&body)).await
            }
            "create_machine" => {
                let mut machine = args.clone();
                if !args["variables"].is_null() {
                    machine["variables"] = variables(&Value::Null, &args["variables"])?;
                }
                self.request("POST", "/api/machines", Some(&machine)).await
            }
            "update_machine" => {
                let path = format!("/api/machines/{}", encode(word(args, "guid")));
                let mut machine = self.json("GET", &path, None).await?;
                let before = machine["variables"].clone();
                merge(&mut machine, &args["changes"], &MACHINE)?;
                if !args["changes"]["variables"].is_null() {
                    machine["variables"] = variables(&before, &args["changes"]["variables"])?;
                }
                self.request("PUT", &path, Some(&machine)).await
            }
            "set_rule" => self.edit_rule(args, args["value"].as_str()).await,
            "remove_rule" => self.edit_rule(args, None).await,
            "save_rules" => {
                let path = format!("/api/settings/{}", encode(word(args, "file")));
                let body = json!({ "content": args["content"], "base": args["base"] });
                self.request("PUT", &path, Some(&body)).await
            }
            "simulate_rules" => {
                let content = match &args["content"] {
                    Value::Null => self.json("GET", "/api/settings/customsettings", None).await?["content"].clone(),
                    given => given.clone(),
                };
                let facts: Map<String, Value> = args["facts"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(name, value)| {
                        let text = value.as_str().map_or_else(|| value.to_string(), str::to_string);
                        (name.clone(), Value::String(text))
                    })
                    .collect();
                let body = json!({ "content": content, "facts": facts });
                self.request("POST", "/api/settings/simulate", Some(&body)).await
            }
            "list_deployments" => {
                let list = self.json("GET", "/api/monitoring", None).await?;
                answer(self.pick(&list, args, "status", &["events"]))
            }
            "get_deployment" => {
                let list = self.json("GET", "/api/monitoring", None).await?;
                answer(find(&list, "id", word(args, "id"))?)
            }
            "list_finished_deployments" => {
                let list = self.json("GET", "/api/finish", None).await?;
                answer(self.pick(&list, args, "result", &["installs"]))
            }
            "get_finished_deployment" => {
                let path = format!("/api/finish/{}/data", encode(word(args, "id")));
                let mut run = self.json("GET", &path, None).await?;
                let log = run["log"].as_str().unwrap_or_default().to_string();
                let search = word(args, "search").to_lowercase();
                let lines: Vec<&str> = log.lines().filter(|l| l.to_lowercase().contains(&search)).collect();
                let count = args["lines"].as_u64().unwrap_or(200).clamp(1, MAX_LINES) as usize;
                let from = lines.len().saturating_sub(count);
                run["log"] = json!(lines[from..].join("\n"));
                run["logLinesLeftOut"] = json!(from);
                answer(run)
            }
            "list_sites" => {
                let mut all = self.sites().await?;
                for site in all["sites"].as_array_mut().into_iter().flatten() {
                    if let Some(status) = site["status"].as_object_mut() {
                        status.remove("cache");
                    }
                    if let Some(fields) = site.as_object_mut() {
                        fields.remove("settings");
                    }
                }
                answer(all)
            }
            "get_site" => answer(find(&self.sites().await?["sites"], "id", word(args, "id"))?),
            "update_site" => {
                let id = word(args, "id");
                let mut settings = find(&self.sites().await?["sites"], "id", id)?["settings"].clone();
                let known = settings.clone();
                let known: Vec<&str> = known
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, _)| k.as_str())
                    .collect();
                merge(&mut settings, &args["changes"], &known)?;
                self.request("PUT", &format!("/api/sites/{}", encode(id)), Some(&settings))
                    .await
            }
            "block_site" | "unblock_site" => {
                let body = json!({ "blocked": tool.name == "block_site" });
                let path = format!("/api/sites/{}/blocked", encode(word(args, "id")));
                self.request("POST", &path, Some(&body)).await
            }
            "rdt_api" => {
                let path = word(args, "path");
                if !path.starts_with("/api/") {
                    return Err("path must start with /api/".into());
                }
                let method = word(args, "method").to_ascii_uppercase();
                if !["GET", "POST", "PUT", "DELETE"].contains(&method.as_str()) {
                    return Err("method is GET, POST, PUT or DELETE".into());
                }
                let body = args.get("body").filter(|b| !b.is_null());
                self.request(&method, path, body).await
            }
            "rdt_build" => build::build(&args["args"], self.is_read_only().await).await,
            other => Err(format!("{other} is not available")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_change_by_name() {
        let now =
            json!([{ "name": "OSDComputerName", "value": "PC-1" }, { "name": "JoinDomain", "value": "example.com" }]);
        let changes = json!({ "osdcomputername": "PC-2", "JoinDomain": null, "SkipTasks": true });
        assert_eq!(
            variables(&now, &changes).unwrap(),
            json!([{ "name": "OSDComputerName", "value": "PC-2" }, { "name": "SkipTasks", "value": "true" }])
        );
        assert!(variables(&now, &json!({ "X": [1] })).is_err() && variables(&now, &json!("x")).is_err());
        let mut app = json!({ "name": "A", "version": "1" });
        assert!(merge(&mut app, &json!({ "guid": "x" }), &APPLICATION).is_err());
        assert!(merge(&mut app, &json!({}), &APPLICATION).is_err());
        merge(&mut app, &json!({ "version": "2" }), &APPLICATION).unwrap();
        assert_eq!(app, json!({ "name": "A", "version": "2" }));
    }
}
