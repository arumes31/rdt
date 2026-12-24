//! What the MCP server offers: names, descriptions, arguments, and what each tool may do.

use serde_json::{json, Map, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Read,
    /// Adds or changes one thing.
    Change,
    /// Removes or replaces something. Runs only when `confirm` names it.
    Destroy,
}

/// How a tool reaches the API. `None`: `mcp.rs` has code for it.
pub type Route = Option<(&'static str, &'static str)>;

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub effect: Effect,
    /// Asks what only the running server knows.
    pub live: bool,
    pub route: Route,
    /// Name, type and meaning. A `?` behind the type makes it optional, `[]` a list.
    pub arguments: &'static [(&'static str, &'static str, &'static str)],
}

const TEXT: &str = "string";
const TEXT_: &str = "string?";
const LIST: &str = "string[]";
const LIST_: &str = "string[]?";
const YES_: &str = "boolean?";
const NUMBER_: &str = "integer?";
const OBJECT: &str = "object";

const SEQUENCE: (&str, &str, &str) = ("id", TEXT, "Task sequence ID");
const APPLICATION: (&str, &str, &str) = ("guid", TEXT, "GUID of the application, from list_applications");
const MACHINE: (&str, &str, &str) = ("guid", TEXT, "GUID of the machine record, from list_machines");
const DEPLOYMENT: (&str, &str, &str) = ("id", TEXT, "ID of the deployment, from list_deployments");
const SITE: (&str, &str, &str) = ("id", TEXT, "ID of the site, from list_sites");
const FILE: (&str, &str, &str) = ("file", TEXT, "customsettings or bootstrap");
const CONFIRM: (&str, &str, &str) = (
    "confirm",
    TEXT_,
    "Without it nothing happens, and the answer says what would and which text belongs here. Fill it in only after the user agreed.",
);

macro_rules! tool {
    ($effect:ident $(, $live:ident)?; $name:literal, $route:expr, [$($argument:expr),* $(,)?], $description:literal) => {
        Tool {
            name: $name,
            description: $description,
            effect: Effect::$effect,
            live: false $(|| !stringify!($live).is_empty())?,
            route: $route,
            arguments: &[$($argument),*],
        }
    };
}

pub const TOOLS: &[Tool] = &[
    // Share
    tool!(Read; "rdt_state", Some(("GET", "/api/state")), [], "Share overview: counts, checks, paths."),
    tool!(Read; "get_status", Some(("GET", "/api/status")), [],
        "Whether the share is writable or locked by another process, how many deployments run or failed, and the last change."),
    // Task sequences
    tool!(Read; "list_task_sequences", Some(("GET", "/api/task-sequences")), [], "List task sequences in Control\\TaskSequences.xml."),
    tool!(Read; "get_task_sequence", Some(("GET", "/api/task-sequences/{id}")), [SEQUENCE],
        "One task sequence: metadata, summarized steps, the wizard settings it was built from, and its TS.xml."),
    tool!(Change; "create_task_sequence", Some(("POST", "/api/task-sequences")),
        [("body", OBJECT, "The wizard settings")],
        "Create a task sequence from the standard client template. body: {name, id?, description?, osGuid, applications?: [application GUIDs], driverProfile?: null|\"All Drivers\"|profile, offlineUpdates?, onlineUpdates?, capture?, sites?: [\"all\"] or IDs from list_sites}. Without sites it stays on the main share. Get osGuid from list_operating_systems and application GUIDs from list_applications."),
    tool!(Change; "update_task_sequence", Some(("PUT", "/api/task-sequences/{id}")),
        [SEQUENCE, ("body", OBJECT, "The wizard settings")],
        "Rebuild a task sequence from wizard settings (same body as create_task_sequence; id comes from the path)."),
    tool!(Destroy; "set_task_sequence_xml", Some(("PUT", "/api/task-sequences/{id}/xml")),
        [SEQUENCE, ("xml", TEXT, "The whole TS.xml"), CONFIRM],
        "Replace a task sequence's TS.xml verbatim (for step-level edits: read it with get_task_sequence, edit, write back). The XML is validated before it is saved."),
    tool!(Destroy; "delete_task_sequence", Some(("DELETE", "/api/task-sequences/{id}")), [SEQUENCE, CONFIRM],
        "Delete a task sequence and its folder."),
    // Operating systems and applications
    tool!(Read; "list_operating_systems", Some(("GET", "/api/operating-systems")), [],
        "List imported operating systems (GUIDs for create_task_sequence)."),
    tool!(Read; "list_applications", Some(("GET", "/api/applications")), [], "List applications (GUIDs for create_task_sequence)."),
    tool!(Read; "get_application", None, [APPLICATION],
        "One application, with the task sequences and machine records that use it."),
    tool!(Change; "create_application", Some(("POST", "/api/applications")),
        [
            ("name", TEXT, "Unique name in the catalog"),
            ("commandLine", TEXT_, "Silent install command, run in workingDirectory"),
            ("workingDirectory", TEXT_, "Such as .\\Applications\\7-Zip. The files must already be there."),
            ("version", TEXT_, ""), ("publisher", TEXT_, ""), ("shortName", TEXT_, ""), ("language", TEXT_, ""), ("comments", TEXT_, ""),
            ("uninstallKey", TEXT_, "Registry key that shows the application is installed"),
            ("reboot", YES_, "Restart after the installation"),
            ("platforms", LIST_, "x86 and x64. Default: both"),
            ("dependencies", LIST_, "GUIDs of applications to install first"),
            ("contentPaths", LIST_, "Further folders of the share it reads"),
            ("sites", LIST_, "Other sites that get it: [\"all\"], or IDs from list_sites. Default: the main share only"),
        ],
        "Add an application to the catalog. Its files are not uploaded."),
    tool!(Change; "update_application", None, [APPLICATION, ("changes", OBJECT, "Fields as in create_application, only those to change")],
        "Change some fields of an application and keep the others."),
    tool!(Destroy; "remove_application", None,
        [APPLICATION, ("detach", YES_, "Also take it out of the task sequences and machine records that use it. Without it, an application in use is refused."), CONFIRM],
        "Remove an application from the catalog. Its files stay on the share."),
    tool!(Change; "add_applications_to_sequences", Some(("POST", "/api/applications/sequences")),
        [("guids", LIST, "GUIDs of applications"), ("sequences", LIST, "Task sequence IDs")],
        "Append applications to task sequences made with the guided editor."),
    tool!(Read; "winget_search", Some(("GET", "/api/winget/search?q={query}")), [("query", TEXT, "Name or ID")], "Search the winget catalog."),
    tool!(Change; "winget_add", Some(("POST", "/api/winget/add")), [("ids", LIST, "Package IDs from winget_search")],
        "Add winget packages as applications."),
    tool!(Read; "winget_versions", Some(("GET", "/api/winget/versions")), [],
        "The newest catalog version of every application that came from winget."),
    // Machines
    tool!(Read; "list_machines", Some(("GET", "/api/machines")), [], "List the pre-staged machine records."),
    tool!(Read; "get_machine", Some(("GET", "/api/machines/{guid}")), [MACHINE], "One machine record."),
    tool!(Change; "create_machine", None,
        [
            ("description", TEXT_, ""),
            ("serialNumber", TEXT_, "At least one of serial number, UUID and MAC address is needed: it finds the PC"),
            ("uuid", TEXT_, ""), ("assetTag", TEXT_, ""), ("macAddresses", LIST_, ""),
            ("variables", "object?", "Rules for this PC by name, such as {\"OSDComputerName\": \"PC-1\", \"TaskSequenceID\": \"W11\"}"),
            ("applications", LIST_, "GUIDs of applications to install in addition"),
        ],
        "Add a machine record: rules and applications for one PC."),
    tool!(Change; "update_machine", None,
        [MACHINE, ("changes", OBJECT, "Fields as in create_machine, only those to change. In variables, null removes one.")],
        "Change some fields of a machine record and keep the others."),
    tool!(Destroy; "delete_machine", Some(("DELETE", "/api/machines/{guid}")), [MACHINE, CONFIRM], "Delete a machine record."),
    // Rules
    tool!(Read; "get_rules", Some(("GET", "/api/settings/{file}")), [FILE], "The text of CustomSettings.ini or Bootstrap.ini."),
    tool!(Change; "set_rule", None,
        [FILE, ("section", TEXT, "Such as Default"), ("name", TEXT, "Such as TimeZoneName"), ("value", TEXT, "The new value")],
        "Set one rule. Every other line of the file stays."),
    tool!(Destroy; "remove_rule", None, [FILE, ("section", TEXT, "Such as Default"), ("name", TEXT, "Such as TimeZoneName"), CONFIRM],
        "Remove one rule from its section."),
    tool!(Destroy; "save_rules", None,
        [FILE, ("content", TEXT, "The whole new text"), ("base", TEXT, "The text get_rules returned: refused when the file changed since"), CONFIRM],
        "Replace a whole rule file. Prefer set_rule for single values."),
    tool!(Read; "simulate_rules", None,
        [("facts", OBJECT, "What the PC reports, such as {\"Make\": \"LENOVO\", \"Model\": \"21AB\", \"SerialNumber\": \"X1\"}"), ("content", TEXT_, "Rules to try. Default: the saved CustomSettings.ini")],
        "Resolve CustomSettings.ini for one PC and show every resulting variable and where it came from."),
    // Running deployments
    tool!(Read, live; "list_deployments", None,
        [
            ("status", TEXT_, "Running, Success or Failed"), ("computer", TEXT_, "Part of the computer name"),
            ("site", TEXT_, "Name of the site"), ("limit", NUMBER_, "Default 50, the newest first"),
        ],
        "Deployments the server heard from: step, progress, warnings, errors. get_deployment has the messages of one."),
    tool!(Read, live; "get_deployment", None, [DEPLOYMENT], "One deployment with its last messages."),
    tool!(Destroy, live; "dismiss_deployment", Some(("DELETE", "/api/monitoring/{id}")), [DEPLOYMENT, CONFIRM],
        "Take a deployment off the monitoring list. The PC is not affected."),
    // History
    tool!(Read; "list_finished_deployments", None,
        [
            ("computer", TEXT_, "Part of the computer name"), ("result", TEXT_, "Such as Success or Failed"),
            ("site", TEXT_, "Name of the site"), ("limit", NUMBER_, "Default 50, the newest first"),
        ],
        "Finished deployments of the last days: result, duration, slowest step, warnings, errors."),
    tool!(Read; "get_finished_deployment", None,
        [
            ("id", TEXT, "ID from list_finished_deployments"),
            ("search", TEXT_, "Only log lines with this text"),
            ("lines", NUMBER_, "How many lines of the log, from its end. Default 200, at most 2000"),
        ],
        "Summary and log of a finished deployment."),
    tool!(Read; "get_audit_trail", Some(("GET", "/api/audit")), [], "The last changes made to the share, newest first."),
    // Sites
    tool!(Read, live; "list_sites", None, [],
        "Other sites with an rdt-anywhere agent: state, version, disk, problems. get_site has the settings and the cached content of one."),
    tool!(Read, live; "get_site", None, [SITE], "One site with its settings and cached content."),
    tool!(Change, live; "release_to_sites", Some(("POST", "/api/site-content")),
        [
            ("applications", LIST_, "GUIDs of applications"), ("sequences", LIST_, "Task sequence IDs"),
            ("sites", LIST, "[\"all\"], IDs from list_sites, or [] for the main share only"), ("add", YES_, "Keep the sites they have, too"),
        ],
        "Set which other sites get applications and task sequences. The answer names applications that a site misses for what it gets."),
    tool!(Change, live; "update_site", None,
        [SITE, ("changes", OBJECT, "Only those to change: limitKbps, limitFrom, limitTo, keepAdminPassword, update (off, signed or any), pins, preload")],
        "Change some settings of a site and keep the others."),
    tool!(Destroy, live; "approve_site", Some(("POST", "/api/sites/{id}/approve")), [SITE, CONFIRM],
        "Let a new agent in. It then gets the files of the share and the passwords of the rules: only for a device the user just installed."),
    tool!(Destroy, live; "block_site", None, [SITE, CONFIRM], "End the access of an agent. PCs there get no passwords and no new files."),
    tool!(Destroy, live; "unblock_site", None, [SITE, CONFIRM], "Let a blocked agent in again."),
    tool!(Destroy, live; "remove_site", Some(("DELETE", "/api/sites/{id}")), [SITE, CONFIRM],
        "Remove a site. Its agent must join again with a new code."),
    // Everything else
    tool!(Change; "undo_change", Some(("POST", "/api/undo/{id}")), [("id", TEXT, "Undo ID from the answer to a change")],
        "Take back a change of the last ten minutes, as long as nobody changed the files since."),
    tool!(Destroy; "rdt_api", None,
        [
            ("method", "string:GET,POST,PUT,DELETE", ""), ("path", TEXT, "Starts with /api/"),
            ("body", "any?", "JSON body for POST/PUT"),
            ("confirm", TEXT_, "Needed for every method but GET: the same path again, after the user agreed"),
        ],
        "Call any RDT API endpoint directly, when no other tool fits: operating-systems, drivers, packages, os-import, autopilot, machines/import and others. path starts with /api/."),
    tool!(Destroy; "rdt_build", None,
        [("args", LIST, "The words of the command"), ("confirm", TEXT_, "Needed with --delete or --force: the same flag again, after the user agreed")],
        "Run an RDT build command and return its output, e.g. [\"share\",\"update\",<share>,\"--templates\",<dir>], [\"media\",\"update\",<share>,<media>], [\"boot\",\"wim\",...], [\"boot\",\"stage\",...], [\"boot\",\"iso\",...], [\"drivers\",\"sync\",<share>]. See `rdt --help`."),
];

impl Tool {
    pub fn required(&self) -> impl Iterator<Item = &'static str> {
        self.arguments
            .iter()
            .filter(|(_, kind, _)| !kind.ends_with('?'))
            .map(|(name, ..)| *name)
    }

    fn schema(&self) -> Value {
        let mut properties = Map::new();
        for (name, kind, meaning) in self.arguments {
            let kind = kind.trim_end_matches('?');
            let mut property = if let Some(item) = kind.strip_suffix("[]") {
                json!({ "type": "array", "items": { "type": item } })
            } else if let Some((kind, choice)) = kind.split_once(':') {
                json!({ "type": kind, "enum": choice.split(',').collect::<Vec<_>>() })
            } else if kind == "any" {
                json!({})
            } else {
                json!({ "type": kind })
            };
            if !meaning.is_empty() {
                property["description"] = json!(meaning);
            }
            properties.insert((*name).to_string(), property);
        }
        json!({ "type": "object", "properties": properties, "required": self.required().collect::<Vec<_>>() })
    }

    pub fn describe(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.schema(),
            "annotations": {
                "readOnlyHint": self.effect == Effect::Read,
                "destructiveHint": self.effect == Effect::Destroy,
                "openWorldHint": false,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_named_once_and_its_route_fits_its_arguments() {
        let mut names: Vec<&str> = TOOLS.iter().map(|t| t.name).collect();
        names.sort_unstable();
        assert!(names.windows(2).all(|pair| pair[0] != pair[1]));
        for tool in TOOLS {
            assert!(!tool.description.is_empty());
            let has = |name: &str| tool.arguments.iter().any(|(n, ..)| *n == name);
            assert_eq!(has("confirm"), tool.effect == Effect::Destroy, "{}", tool.name);
            let Some((method, path)) = tool.route else { continue };
            assert_eq!(method == "GET", tool.effect == Effect::Read, "{}", tool.name);
            for part in path.split('{').skip(1) {
                assert!(has(part.split('}').next().unwrap()), "{}: {path}", tool.name);
            }
        }
    }
}
