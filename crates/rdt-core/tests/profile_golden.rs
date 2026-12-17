//! Escaped profile markup and nested path overrides.
use rdt_core::profile::Profile;

const PROFILES: &str = include_str!("data/SelectionProfiles.xml");

#[test]
fn parses_lab_profiles() {
    let profiles = Profile::parse_all(PROFILES).unwrap();
    assert_eq!(profiles.len(), 6);

    let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Studio", "Printers", "Audio", "Updates", "Empty", "Editors",]);

    let everything = &profiles[0];
    assert_eq!(everything.guid, "{00000000-0000-4000-8000-000000000001}");
    assert!(everything.enabled);
    assert!(everything.read_only);
    assert_eq!(everything.entries.len(), 5);
    assert!(everything.is_included("Applications\\Studio"));
    assert!(!everything.is_included("Scripts"));

    let nothing = &profiles[4];
    assert!(nothing.entries.is_empty());
    assert!(!nothing.is_included("Applications"));
    assert!(!nothing.is_included("Packages"));
}

#[test]
fn lab_profile_honours_last_match_wins() {
    let profiles = Profile::parse_all(PROFILES).unwrap();
    let sample = profiles.last().unwrap();
    assert!(!sample.read_only);
    assert!(sample.is_included("Applications\\Studio"));
    assert!(!sample.is_included("Applications\\Studio\\Audio"));
    assert!(sample.is_included("Applications\\Studio\\Audio\\Mix"));
    // The Mix include re-includes the whole subtree.
    assert!(sample.is_included("Applications\\Studio\\Audio\\Mix\\Session"));
    assert!(!sample.is_included("Operating Systems\\amd64"));
}
