//! Reports of the PCs on their way to the master. What the master cannot take now waits here.

use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

use rusqlite::OptionalExtension;

use super::store::Store;
use super::Agent;
use crate::https::{call, refused, Response};
use crate::master::index::sql;
use crate::protocol::Report;

const EVENT: &str = "event";
/// Older progress makes room for newer. Everything else was promised to a PC and stays.
const MAX_EVENTS: i64 = 5000;
/// All waiting reports together: hundreds of summaries with their logs, and less than the space left free.
const MAX_BYTES: u64 = 512 * 1024 * 1024;
/// When a report is tried again that the master could not take. The others do not wait for it.
const AGAIN: Duration = Duration::from_secs(5 * 60);

impl Store {
    /// Keep a report for the master until it answers. `false`: there is no room for it.
    pub fn queue_report(&self, report: &Report) -> io::Result<bool> {
        self.queue(report, MAX_BYTES)
    }

    fn queue(&self, report: &Report, max: u64) -> io::Result<bool> {
        let body = serde_json::to_string(report)?;
        let db = self.db();
        let used: i64 = db
            .query_row("SELECT COALESCE(SUM(octet_length(body)), 0) FROM reports", [], |row| {
                row.get(0)
            })
            .map_err(sql)?;
        if used as u64 + body.len() as u64 > max {
            return Ok(false);
        }
        db.execute(
            "INSERT INTO reports (kind, body) VALUES (?1, ?2)",
            [&report.kind, &body],
        )
        .map_err(sql)?;
        db.execute(
            "DELETE FROM reports WHERE kind = ?1 AND id <=
               (SELECT id FROM reports WHERE kind = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
            rusqlite::params![EVENT, MAX_EVENTS],
        )
        .map_err(sql)?;
        Ok(true)
    }

    /// ID and kind of the reports that wait, in the order they came.
    pub fn waiting_reports(&self) -> io::Result<Vec<(i64, String)>> {
        let db = self.db();
        let mut statement = db.prepare("SELECT id, kind FROM reports ORDER BY id").map_err(sql)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    fn waiting_report(&self, id: i64) -> io::Result<Option<Report>> {
        let body: Option<String> = self
            .db()
            .query_row("SELECT body FROM reports WHERE id = ?1", [id], |row| row.get(0))
            .optional()
            .map_err(sql)?;
        Ok(body.map(|body| serde_json::from_str(&body)).transpose()?)
    }

    fn report_done(&self, id: i64) -> io::Result<()> {
        self.db()
            .execute("DELETE FROM reports WHERE id = ?1", [id])
            .map(drop)
            .map_err(sql)
    }
}

impl Agent {
    /// Pass on a report of a PC. Progress can wait. For everything else the PC wants the answer now.
    pub fn report(&self, report: &Report) -> io::Result<Response> {
        let deployment = ["uniqueID", "uniqueId"]
            .iter()
            .find_map(|name| report.body[*name].as_str())
            .or_else(|| report.body["summary"]["UniqueId"].as_str())
            .unwrap_or_default();
        self.store.alive(deployment, false, self.time())?;
        if report.kind != EVENT {
            match call::<_, serde_json::Value>(&self.endpoint, "POST", "/agent/v1/events", Some(report)) {
                Ok(answer) => return Ok(Response::json(200, &answer)),
                // 403: the agent waits for its approval, or an older master is read-only. Both pass.
                Err(error) if refused(&error).is_some_and(|s| s < 500 && s != 403) => {
                    return Ok(Response::error(502, &error.to_string()))
                }
                // A PC waits for its domain join: keeping the question for later would lose the answer.
                Err(error) if report.kind == "offline-join" => {
                    return Ok(Response::error(502, &format!("the master does not answer: {error}")))
                }
                Err(_) => {}
            }
        }
        if !self.store.queue_report(report)? {
            return Ok(Response::error(
                507,
                "the master does not take reports, and this rdt-anywhere agent has no room for more",
            ));
        }
        Ok(Response::json(202, &serde_json::json!({ "queued": true })))
    }

    /// Send what waits. `later`: reports the master could not take, and when that was.
    pub(super) fn flush_reports(&self, later: &mut HashMap<i64, Instant>) -> io::Result<()> {
        later.retain(|_, since| since.elapsed() < AGAIN);
        let waiting = self.store.waiting_reports()?;
        for (id, kind) in &waiting {
            if later.contains_key(id) {
                continue;
            }
            let Some(report) = self.store.waiting_report(*id)? else {
                continue;
            };
            if let Err(error) = call::<_, serde_json::Value>(&self.endpoint, "POST", "/agent/v1/events", Some(&report))
            {
                match refused(&error) {
                    // No answer, or this agent is not let in: the others would fare no better.
                    None | Some(401 | 403) => return Err(error),
                    // The server is read-only: reports of this kind have to wait.
                    Some(503) => {
                        let same = waiting.iter().filter(|(_, other)| other == kind);
                        later.extend(same.map(|(id, _)| (*id, Instant::now())));
                        continue;
                    }
                    Some(500..) => {
                        later.insert(*id, Instant::now());
                        continue;
                    }
                    // The master will never take this one.
                    Some(_) => eprintln!("rdt-anywhere: the master refuses a report ({}): {error}", report.kind),
                }
            }
            self.store.report_done(*id)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(kind: &str, text: &str) -> Report {
        Report {
            kind: kind.into(),
            body: serde_json::json!({ "text": text }),
        }
    }

    #[test]
    fn progress_makes_room_and_what_was_promised_stays() {
        let dir = tempfile::tempdir().unwrap();
        // The queue of an older agent, which knew no kinds.
        {
            std::fs::create_dir_all(dir.path().join("private")).unwrap();
            let db = rusqlite::Connection::open(dir.path().join("private/agent.db")).unwrap();
            db.execute_batch(
                r#"CREATE TABLE reports (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
                   INSERT INTO reports (body) VALUES ('{"kind":"wipe","body":{"text":"old"}}');"#,
            )
            .unwrap();
        }
        let store = Store::open(dir.path()).unwrap();
        assert!(store.queue_report(&report("summary", "first")).unwrap());
        store
            .db()
            .execute_batch(
                "INSERT INTO reports (kind, body)
                 WITH RECURSIVE n(v) AS (SELECT 1 UNION ALL SELECT v + 1 FROM n WHERE v < 5010) SELECT 'event', '{}' FROM n",
            )
            .unwrap();
        assert!(store.queue_report(&report("event", "last")).unwrap());
        let waiting = store.waiting_reports().unwrap();
        assert_eq!(waiting.len(), 2 + MAX_EVENTS as usize);
        assert_eq!((waiting[0].0, waiting[1].1.as_str()), (1, "summary"));
        assert_eq!(store.waiting_report(1).unwrap().unwrap().kind, "wipe");
        let last = waiting.last().unwrap().0;
        assert_eq!(store.waiting_report(last).unwrap().unwrap().body["text"], "last");
        store.report_done(1).unwrap();
        assert!(store.waiting_report(1).unwrap().is_none());

        // A PC cannot fill the disk of the box, and hears that nothing was kept.
        let before = store.waiting_reports().unwrap().len();
        assert!(!store.queue(&report("summary", &"x".repeat(100)), 100).unwrap());
        assert_eq!(store.waiting_reports().unwrap().len(), before);
    }
}
