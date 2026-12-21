//! legacy selection profiles (`SelectionProfiles.xml`).
//!
//! A deployment share's update/media build copies content according to a
//! selection profile: a list of `Include`/`Exclude` folder paths evaluated
//! in order, last match wins, default excluded. The `Definition` element
//! carries that list as XML-escaped inner XML.

use quick_xml::events::{BytesText, Event};
use quick_xml::Reader;
use quick_xml::XmlVersion;

/// Unescape an XML text event into a `String`.
fn unescape_text(t: &BytesText<'_>) -> Result<String, ProfileError> {
    quick_xml::escape::unescape(t.as_ref())
        .map(|c| c.into_owned())
        .map_err(|e| ProfileError::Msg(e.to_string()))
}

#[derive(Debug)]
pub enum ProfileError {
    Xml(quick_xml::Error),
    Msg(String),
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProfileError::Xml(e) => write!(f, "xml: {e}"),
            ProfileError::Msg(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for ProfileError {}

impl From<quick_xml::Error> for ProfileError {
    fn from(e: quick_xml::Error) -> Self {
        ProfileError::Xml(e)
    }
}

/// One `Include`/`Exclude` entry of a profile definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `true` for `<Include>`, `false` for `<Exclude>`.
    pub include: bool,
    /// Share-relative folder path, normalized: `\` separators, no
    /// trailing separator, lowercased for case-insensitive comparison.
    pub path: String,
}

/// A parsed `<selectionProfile>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub guid: String,
    pub comments: String,
    pub read_only: bool,
    pub enabled: bool,
    pub entries: Vec<Entry>,
}

impl Profile {
    /// Parse a `SelectionProfiles.xml` document. Handles both the plural
    /// root (`<selectionProfiles>` with `<selectionProfile>` children)
    /// and a single `<selectionProfile>` root.
    pub fn parse_all(xml: &str) -> Result<Vec<Profile>, ProfileError> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(false);

        let mut profiles = Vec::new();
        let mut current: Option<Profile> = None;
        let mut profile_depth = 0usize;
        // Direct child element whose text we are capturing.
        let mut field = String::new();
        let mut field_text = String::new();
        // While inside `<Definition>`, accumulate its (unescaped) inner XML.
        let mut in_definition = false;
        let mut definition = String::new();

        // quick-xml's Reader does not expose depth; count elements manually.
        let mut depth = 0usize;
        loop {
            match reader.read_event()? {
                Event::Start(el) => {
                    depth += 1;
                    let name = el.local_name();
                    if name.as_ref() == "selectionProfile" && current.is_none() {
                        let mut p = Profile {
                            name: String::new(),
                            guid: String::new(),
                            comments: String::new(),
                            read_only: false,
                            enabled: true,
                            entries: Vec::new(),
                        };
                        for attr in el.attributes() {
                            let attr = attr.map_err(|e| ProfileError::Msg(e.to_string()))?;
                            match attr.key.local_name().as_ref() {
                                "guid" => p.guid = attr.normalized_value(XmlVersion::Explicit1_0)?.into_owned(),
                                "enable" => {
                                    p.enabled = attr
                                        .normalized_value(XmlVersion::Explicit1_0)?
                                        .eq_ignore_ascii_case("true")
                                }
                                _ => {}
                            }
                        }
                        current = Some(p);
                        profile_depth = depth;
                        field.clear();
                        field_text.clear();
                        in_definition = false;
                        definition.clear();
                    } else if current.is_some() && depth == profile_depth + 1 {
                        in_definition = name.as_ref() == "Definition";
                        field = name.as_ref().to_ascii_lowercase();
                        field_text.clear();
                        definition.clear();
                    }
                }
                Event::Text(t) => {
                    if current.is_some() && depth == profile_depth + 1 {
                        if in_definition {
                            // Keep escaped form so entity unescape at close restores inner XML.
                            definition.push_str(t.as_ref());
                        } else {
                            field_text.push_str(&unescape_text(&t)?);
                        }
                    }
                }
                Event::CData(t) => {
                    if current.is_some() && depth == profile_depth + 1 {
                        let inner = t.into_inner();
                        if in_definition {
                            definition.push_str(&quick_xml::escape::escape(&*inner));
                        } else {
                            field_text.push_str(&inner);
                        }
                    }
                }
                Event::GeneralRef(r) => {
                    if current.is_some() && depth == profile_depth + 1 {
                        if in_definition {
                            definition.push('&');
                            definition.push_str(r.as_ref());
                            definition.push(';');
                        } else if let Some(ch) = r.resolve_char_ref().map_err(|e| ProfileError::Msg(e.to_string()))? {
                            field_text.push(ch);
                        } else if let Some(decoded) = quick_xml::escape::resolve_xml_entity(r.as_ref()) {
                            field_text.push_str(decoded);
                        } else {
                            field_text.push('&');
                            field_text.push_str(r.as_ref());
                            field_text.push(';');
                        }
                    }
                }
                Event::End(el) => {
                    let name = el.local_name();
                    if name.as_ref() == "Definition" {
                        in_definition = false;
                        if let Some(p) = current.as_mut() {
                            let inner = quick_xml::escape::unescape(&definition)
                                .map_err(|e| ProfileError::Msg(e.to_string()))?;
                            p.entries = parse_definition(&inner)?;
                        }
                    } else if name.as_ref() == "selectionProfile" {
                        if let Some(p) = current.take() {
                            profiles.push(p);
                        }
                    } else if !field.is_empty() && depth == profile_depth + 1 {
                        if let Some(p) = current.as_mut() {
                            let trimmed = field_text.trim();
                            match field.as_str() {
                                "name" => p.name = trimmed.to_string(),
                                "comments" => p.comments = trimmed.to_string(),
                                "readonly" => p.read_only = trimmed.eq_ignore_ascii_case("true"),
                                _ => {}
                            }
                        }
                        field.clear();
                        field_text.clear();
                    }
                    depth = depth.saturating_sub(1);
                }
                Event::Eof => break,
                _ => {}
            }
        }

        if profiles.is_empty() && !xml.trim().is_empty() {
            return Err(ProfileError::Msg("no <selectionProfile> elements found".into()));
        }
        Ok(profiles)
    }

    /// Is `candidate` (a share-relative folder path) selected by this
    /// profile? Entries are evaluated in order; the last matching entry
    /// decides. A path matches the candidate if it equals it or is an
    /// ancestor of it. With no match the candidate is excluded.
    pub fn is_included(&self, candidate: &str) -> bool {
        let cand = normalize(candidate);
        let mut included = false;
        for entry in &self.entries {
            if cand == entry.path
                || cand
                    .strip_prefix(&entry.path)
                    .is_some_and(|rest| rest.starts_with('\\'))
            {
                included = entry.include;
            }
        }
        included
    }
}

fn normalize(path: &str) -> String {
    let mut s = path.replace('/', "\\");
    while let Some(rest) = s.strip_prefix(".\\").or_else(|| s.strip_prefix('\\')) {
        s = rest.to_string();
    }
    s.trim_end_matches('\\').to_lowercase()
}

/// Parse a single `<selectionProfile>` element's `Definition` into entries.
pub fn parse_definition(definition: &str) -> Result<Vec<Entry>, ProfileError> {
    let mut reader = Reader::from_str(definition);
    reader.config_mut().trim_text(true);

    let mut entries = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(el) | Event::Empty(el) => {
                let include = match el.local_name().as_ref() {
                    "Include" => true,
                    "Exclude" => false,
                    _ => continue,
                };
                let mut path = None;
                for attr in el.attributes() {
                    let attr = attr.map_err(|e| ProfileError::Msg(e.to_string()))?;
                    if attr.key.local_name().as_ref() == "path" {
                        path = Some(attr.normalized_value(XmlVersion::Explicit1_0)?.into_owned());
                    }
                }
                if let Some(path) = path {
                    let normalized = normalize(&path);
                    if !normalized.is_empty() {
                        entries.push(Entry {
                            include,
                            path: normalized,
                        });
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../tests/data/SelectionProfiles.xml");

    #[test]
    fn parses_all_profiles() {
        let profiles = Profile::parse_all(SAMPLE).unwrap();
        assert_eq!(profiles.len(), 6);
        assert_eq!(profiles[0].name, "Studio");
        assert!(profiles[0].read_only);
        assert_eq!(profiles[0].comments, "Shared lab software");
        assert_eq!(profiles[0].guid, "{00000000-0000-4000-8000-000000000001}");
        assert!(profiles[0].enabled);
        assert_eq!(profiles[5].name, "Editors");
        assert!(!profiles[5].read_only);
    }

    #[test]
    fn everything_profile_includes_content_folders() {
        let profiles = Profile::parse_all(SAMPLE).unwrap();
        let everything = &profiles[0];
        assert!(everything.is_included("Applications"));
        assert!(everything.is_included("Operating Systems\\x86"));
        assert!(everything.is_included("Out-of-Box Drivers\\Dell"));
        // Not listed: default excluded.
        assert!(!everything.is_included("Scripts"));
        assert!(!everything.is_included("Boot"));
    }

    #[test]
    fn sample_profile_last_match_wins() {
        let profiles = Profile::parse_all(SAMPLE).unwrap();
        let sample = &profiles[5];
        assert!(sample.is_included("Applications\\Studio"));
        assert!(!sample.is_included("Applications\\Studio\\Audio"));
        // Re-included after the exclude.
        assert!(sample.is_included("Applications\\Studio\\Audio\\Mix"));
        assert!(sample.is_included("Operating Systems\\x86"));
        assert!(!sample.is_included("Operating Systems\\amd64"));
    }

    #[test]
    fn matching_is_case_and_separator_tolerant() {
        let profiles = Profile::parse_all(SAMPLE).unwrap();
        let everything = &profiles[0];
        assert!(everything.is_included("applications"));
        assert!(everything.is_included("Applications/Studio"));
        assert!(everything.is_included("OPERATING SYSTEMS\\X86"));
    }

    #[test]
    fn reads_a_definition_written_as_cdata() {
        let xml = r#"<selectionProfiles><selectionProfile guid="{1}" enable="True"><Name>R &amp; D</Name><Comments><![CDATA[Lab]]></Comments>
<Definition>&lt;SelectionProfile&gt;&lt;Include path=".\Apps\R &amp;amp; D" /&gt;&lt;Include path="" /&gt;&lt;/SelectionProfile&gt;</Definition>
</selectionProfile></selectionProfiles>"#;
        let profiles = Profile::parse_all(xml).unwrap();
        assert_eq!(profiles[0].name, "R & D");
        assert_eq!(profiles[0].comments, "Lab");
        assert_eq!(profiles[0].entries.len(), 1);
        assert!(
            profiles[0].is_included(r".\Apps\R & D\Tool"),
            "{:?}",
            profiles[0].entries
        );
        assert!(!profiles[0].is_included("Apps"));
    }

    #[test]
    fn definition_entries_keep_order_and_normalize() {
        let entries = parse_definition(
            r#"<SelectionProfile><Include path="A" /><Exclude path="A\B\" /><Include path="A/B/C" /></SelectionProfile>"#,
        )
        .unwrap();
        assert_eq!(
            entries,
            vec![
                Entry {
                    include: true,
                    path: "a".into()
                },
                Entry {
                    include: false,
                    path: "a\\b".into()
                },
                Entry {
                    include: true,
                    path: "a\\b\\c".into()
                },
            ]
        );
    }
}
