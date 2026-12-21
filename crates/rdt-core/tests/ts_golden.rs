//! Two deployment groups and one conditional branch exercise nested serialization.
use std::collections::HashMap;

use rdt_core::ts::model::{CondItem, Group, Node, Step};
use rdt_core::ts::{parse, write};

const CLIENT_TS: &str = include_str!("data/Client.xml");

fn collect_groups<'a>(nodes: &'a [Node], out: &mut Vec<&'a Group>) {
    for n in nodes {
        if let Node::Group(g) = n {
            out.push(g);
            collect_groups(&g.nodes, out);
        }
    }
}

fn collect_steps<'a>(nodes: &'a [Node], out: &mut Vec<&'a Step>) {
    for n in nodes {
        match n {
            Node::Group(g) => collect_steps(&g.nodes, out),
            Node::Step(s) => out.push(s),
        }
    }
}

/// Count `Or` nodes anywhere in a condition tree.
fn count_ors(items: &[CondItem]) -> usize {
    items
        .iter()
        .map(|item| match item {
            CondItem::Or(children) => 1 + count_ors(children),
            CondItem::And(children) => count_ors(children),
            CondItem::Expr(_) | CondItem::Registry(_) => 0,
        })
        .sum()
}

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn parses_lab_sequence() {
    let ts = parse(CLIENT_TS).expect("Client.xml must parse");
    assert_eq!(ts.version, "3.00");
    assert_eq!(ts.name, "Studio build");
    assert!(ts.description.contains("audio workstation"));

    assert_eq!(ts.nodes.len(), 2);
    assert!(matches!(ts.nodes[0], Node::Group(_)));

    let mut groups = Vec::new();
    collect_groups(&ts.nodes, &mut groups);
    assert_eq!(groups.len(), 3);

    let mut steps = Vec::new();
    collect_steps(&ts.nodes, &mut steps);
    assert_eq!(steps.len(), 3);

    // Known legacy steps survive intact.
    assert!(steps.iter().any(|s| s.step_type.as_deref() == Some("BDD_InstallOS")));
    assert!(steps.iter().any(|s| s.step_type.as_deref() == Some("BDD_Gather")));
    let next_phase = steps.iter().filter(|s| s.name == "Next Phase").count();
    assert_eq!(next_phase, 1, "phase-transition steps have no type attribute");
    assert!(steps.iter().all(|s| !s.action.is_empty()), "every step has an action");

    let mut var_count = ts.global_vars.len();
    for s in &steps {
        var_count += s.default_vars.len();
    }
    assert_eq!(var_count, 2);

    let mut conds = 0;
    let mut ors = 0;
    for g in &groups {
        if let Some(c) = &g.condition {
            conds += 1;
            ors += count_ors(&c.items);
        }
    }
    for s in &steps {
        if let Some(c) = &s.condition {
            conds += 1;
            ors += count_ors(&c.items);
        }
    }
    assert_eq!(conds, 2);
    assert_eq!(ors, 1);
}

#[test]
fn roundtrip_is_a_fixed_point() {
    let ts = parse(CLIENT_TS).unwrap();
    let xml = write(&ts);
    let ts2 = parse(&xml).unwrap();
    assert_eq!(ts, ts2, "model must survive write/parse");
    assert_eq!(xml, write(&parse(&xml).unwrap()), "serialization must be stable");
}

#[test]
fn conditions_evaluate_against_gathered_env() {
    let ts = parse(CLIENT_TS).unwrap();

    let mut groups = Vec::new();
    collect_groups(&ts.nodes, &mut groups);
    let prepare = groups
        .iter()
        .find(|g| g.name == "Stage tools")
        .expect("Stage tools group");
    let cond = prepare.condition.as_ref().expect("Stage tools is gated");
    assert!(cond.evaluate(&env(&[("Mode", "PREPARE")])));
    assert!(!cond.evaluate(&env(&[("Mode", "FULL")])));
    assert!(!cond.evaluate(&env(&[])), "missing variable must not satisfy the gate");

    let mut steps = Vec::new();
    collect_steps(&ts.nodes, &mut steps);
    let capture = steps
        .iter()
        .find(|s| s.name == "Copy presets")
        .expect("Copy presets step");
    let cond = capture.condition.as_ref().expect("Copy presets is gated");
    assert!(cond.evaluate(&env(&[("SkipPresets", "FALSE")])));
    assert!(!cond.evaluate(&env(&[("SkipPresets", "TRUE")])));
}
