//! Risky order of steps in a task sequence, and the rules a sequence is exempt from. The exemptions
//! are in `Control\TaskSequences.xml`, so they survive a rebuild of the sequence.

use rdt_share::tools::lint::{lint, rule_by_id, Hit};

use super::*;

const IGNORE: &str = "LintIgnore";

/// What the sequence page shows.
#[derive(Debug, serde::Serialize)]
pub struct Linting {
    pub hits: Vec<Hit>,
    /// Rules that are off for this sequence: ID and title.
    pub ignored: Vec<(String, String)>,
}

impl Share {
    pub fn lint_sequence(&self, id: &str) -> Result<Linting> {
        let doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let entry = Self::find_ts(&doc, id).ok_or_else(|| Error::NotFound(format!("task sequence {id} not found")))?;
        let ignored: Vec<String> = entry.children_named(IGNORE).map(Element::text).collect();
        let hits = match read_text(&self.ts_body_path(&entry.child_text("ID"))?) {
            Ok(xml) => lint(&xml, &ignored).map_err(|e| Error::Xml(e.to_string()))?,
            // The list of sequences already says that the body is missing.
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let title = |id: &String| rule_by_id(id).map_or(String::new(), |r| r.title.to_string());
        Ok(Linting {
            hits,
            ignored: ignored.iter().map(|id| (id.clone(), title(id))).collect(),
        })
    }

    /// Replace the list of rules that are off for one sequence.
    pub fn ignore_lint(&self, id: &str, rules: &[String]) -> Result<Linting> {
        let mut known = Vec::new();
        for rule in rules {
            let rule = rule_by_id(rule).ok_or_else(|| Error::Invalid(format!("there is no rule '{rule}'")))?;
            if !known.contains(&rule.id.to_string()) {
                known.push(rule.id.to_string());
            }
        }
        let mut doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let entry =
            Self::find_ts_mut(&mut doc, id).ok_or_else(|| Error::NotFound(format!("task sequence {id} not found")))?;
        entry.set_child_list(IGNORE, &known);
        self.save_doc(TS_INDEX, &doc)?;
        self.lint_sequence(id)
    }
}
