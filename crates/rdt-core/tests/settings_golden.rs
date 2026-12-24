use rdt_core::settings::engine::Engine;
use rdt_core::settings::ini::Ini;
use rdt_core::settings::variable::VariableStore;

fn resolve(text: &str, seed: &[(&str, &str)]) -> VariableStore {
    let mut eng = Engine::new(Ini::parse(text));
    for (k, v) in seed {
        eng.env_mut().set(k, *v);
    }
    eng.resolve().env
}

#[test]
fn default_section_is_processed() {
    let env = resolve(
        "[Settings]\nPriority=Default\n[Default]\nOSInstall=Y\nSkipCapture=YES\n",
        &[],
    );
    assert_eq!(env.get("OSInstall"), Some("Y"));
    assert_eq!(env.get("SkipCapture"), Some("YES"));
}

#[test]
fn priority_cascades_in_order() {
    let text = "\
[Settings]
Priority=Make,Model,Default
[HP]
OSInstall=Y
[6305]
OSDComputerName=LAP6305
[Default]
DomainAdmin=domain\\admin
";
    let env = resolve(text, &[("Make", "HP"), ("Model", "6305")]);
    assert_eq!(env.get("OSInstall"), Some("Y"));
    assert_eq!(env.get("OSDComputerName"), Some("LAP6305"));
    assert_eq!(env.get("DomainAdmin"), Some("domain\\admin"));
}

#[test]
fn first_section_wins_per_key() {
    let text = "\
[Settings]
Priority=First,Second
[First]
OSInstall=Y
[Second]
OSInstall=N
";
    let env = resolve(text, &[]);
    assert_eq!(env.get("OSInstall"), Some("Y"));
}

#[test]
fn variable_substitution_in_values() {
    let text = "\
[Settings]
Priority=Default
[Default]
OSDComputerName=%MachineName%-PC
";
    let env = resolve(text, &[("MachineName", "WS001")]);
    assert_eq!(env.get("OSDComputerName"), Some("WS001-PC"));
}

#[test]
fn custom_properties_are_declared() {
    let text = "\
[Settings]
Priority=Default
Properties=MyCustomProperty,MoreStuff
[Default]
MyCustomProperty=hello
MoreStuff=world
";
    let env = resolve(text, &[]);
    assert_eq!(env.get("MyCustomProperty"), Some("hello"));
    assert_eq!(env.get("MoreStuff"), Some("world"));
}

#[test]
fn list_property_accumulates() {
    let text = "\
[Settings]
Priority=Default
Properties=Applications(*)
[Default]
Applications1=AppOne
Applications2=AppTwo
";
    let env = resolve(text, &[]);
    assert_eq!(env.numbered_items("Applications"), ["AppOne", "AppTwo"]);
}

/// The engine reads the same file in `Audit.Features.ps1`: the simulator must say what the PC does.
#[test]
fn rules_resolve_as_on_the_pc() {
    let text = include_str!("data/RuleCases.ini");
    let ini = Ini::parse(text);
    let entries = |name: &str| ini.section(name).unwrap().entries.clone();
    let mut engine = Engine::new(Ini::parse(text));
    for (name, value) in entries("Given") {
        engine.env_mut().set(&name, value);
    }
    let env = engine.resolve().env;
    let expected = entries("Expected");
    assert!(expected.len() > 5);
    for (name, value) in expected {
        assert_eq!(env.get(&name).unwrap_or("not set"), value, "{name}");
    }
}

#[test]
fn include_section_via_subsection() {
    let text = "\
[Settings]
Priority=Default
[Default]
Subsection=Shared
OSInstall=Y
[Shared]
SkipBDDWelcome=YES
";
    let env = resolve(text, &[]);
    assert_eq!(env.get("SkipBDDWelcome"), Some("YES"));
    assert_eq!(env.get("OSInstall"), Some("Y"));
}

#[test]
fn missing_priority_key_is_tolerated() {
    let env = resolve("[Default]\nOSInstall=Y\n", &[]);
    // No [Settings]/Priority: nothing processed, no panic.
    assert_eq!(env.get("OSInstall"), None);
}

#[test]
fn seed_values_visible_to_substitution() {
    let text = "\
[Settings]
Priority=Default
[Default]
OSDComputerName=%Seed%
";
    let env = resolve(text, &[("Seed", "seeded")]);
    assert_eq!(env.get("OSDComputerName"), Some("seeded"));
}
