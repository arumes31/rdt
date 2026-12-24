//! Changes one value of a rule file and leaves every other line as it is.

/// The bracket ends the line, as for the PC: `[LENOVO] ; text` begins no section.
fn section_name(line: &str) -> Option<&str> {
    let line = line.trim();
    line.strip_prefix('[')?.strip_suffix(']').map(str::trim)
}

fn rule_name(line: &str) -> Option<&str> {
    let line = line.trim();
    if line.starts_with([';', '#', '[']) {
        return None;
    }
    line.split_once('=').map(|(name, _)| name.trim())
}

/// The text with the rule set to `value`, or without the rule for `None`.
pub fn change(text: &str, section: &str, name: &str, value: Option<&str>) -> Result<String, String> {
    let (section, name) = (section.trim(), name.trim());
    let one_line = |text: &str| !text.contains(['\r', '\n']);
    if section.is_empty() || section.contains(['[', ']']) || !one_line(section) {
        return Err("the section is a name without brackets, such as Default".into());
    }
    if name.is_empty() || name.contains(['=', '[', ']', ';', '#']) || !one_line(name) {
        return Err("the name of a rule has no brackets, no comment signs and no equals sign".into());
    }
    if !value.is_none_or(one_line) {
        return Err("a value has one line".into());
    }
    let mut out: Vec<String> = Vec::new();
    let mut inside = false;
    // Where the rule stands, and where a new one goes: behind the last filled line of the section.
    let (mut at, mut end) = (None, None);
    for line in text.trim_start_matches('\u{feff}').lines() {
        if let Some(other) = section_name(line) {
            inside = other.eq_ignore_ascii_case(section);
        } else if inside && rule_name(line).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            if value.is_none() {
                at = Some(0);
                continue;
            }
            at = Some(out.len());
        }
        out.push(line.to_string());
        if inside && !line.trim().is_empty() {
            end = Some(out.len());
        }
    }
    match (value, at, end) {
        (None, None, _) => return Err(format!("[{section}] has no rule {name}")),
        (None, ..) => {}
        (Some(value), Some(at), _) => out[at] = format!("{name}={value}"),
        (Some(value), None, Some(end)) => out.insert(end, format!("{name}={value}")),
        (Some(value), None, None) => {
            if out.last().is_some_and(|line| !line.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(format!("[{section}]"));
            out.push(format!("{name}={value}"));
        }
    }
    Ok(out.join("\r\n") + "\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(text: &str, section: &str, name: &str) -> Option<String> {
        let rules = rdt_core::settings::ini::Ini::parse(text);
        rules.get(section, name).map(str::to_string)
    }

    const TEXT: &str = "[Settings]\r\nPriority=Default\r\n\r\n[Default]\r\n; note\r\nTimeZoneName=UTC\r\ntimezonename=W. Europe Standard Time\r\n\r\n[PC-1]\r\nX=1\r\n";

    #[test]
    fn one_rule_changes_and_the_rest_stays() {
        assert_eq!(
            get(TEXT, "default", "TimeZoneName"),
            Some("W. Europe Standard Time".into())
        );
        let set = change(TEXT, "Default", "TimeZoneName", Some("UTC+1")).unwrap();
        // The last one counts, so that one changes.
        assert_eq!(
            set,
            TEXT.replace("timezonename=W. Europe Standard Time", "TimeZoneName=UTC+1")
        );
        let added = change(TEXT, "default", "JoinDomain", Some("example.com")).unwrap();
        assert!(
            added.contains("Standard Time\r\nJoinDomain=example.com\r\n\r\n[PC-1]"),
            "{added}"
        );
        let new = change(TEXT, "PC-2", "X", Some("")).unwrap();
        assert!(new.ends_with("X=1\r\n\r\n[PC-2]\r\nX=\r\n"), "{new}");
        let removed = change(TEXT, "Default", "TimeZoneName", None).unwrap();
        assert!(
            get(&removed, "Default", "TimeZoneName").is_none() && removed.contains("; note"),
            "{removed}"
        );
        assert_eq!(change("", "Default", "X", Some("1")).unwrap(), "[Default]\r\nX=1\r\n");
        // A PC reads no section there, so the rule gets one that counts.
        let text = "[Lenovo] ; laptops\r\nX=1\r\n";
        let added = change(text, "Lenovo", "X", Some("2")).unwrap();
        assert_eq!(added, format!("{text}\r\n[Lenovo]\r\nX=2\r\n"));
    }

    #[test]
    fn a_rule_cannot_bring_further_lines() {
        for (section, name, value) in [
            ("Default", "X", "1\r\nAdminPassword=x"),
            ("Default", "X=1\n[Y]", "1"),
            ("a]\n[b", "X", "1"),
            ("", "X", "1"),
            ("Default", "", "1"),
        ] {
            assert!(
                change(TEXT, section, name, Some(value)).is_err(),
                "{section} {name} {value}"
            );
        }
        assert!(change(TEXT, "Default", "Missing", None).is_err());
    }
}
