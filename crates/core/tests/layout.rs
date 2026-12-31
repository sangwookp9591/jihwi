use std::collections::HashSet;

use jihwi_core::{
    graph,
    layout::{Layout, Step, layout},
    model::{Certainty, Fact, LinkKind},
};

fn node(address: &str, agent: &str) -> Fact {
    Fact::Node {
        address: address.into(),
        agent: agent.into(),
        label: address.into(),
        state: "idle".into(),
        cwd: None,
        pid: None,
        model: None,
    }
}

fn link(from: &str, to: &str, kind: LinkKind) -> Fact {
    Fact::Link {
        id: format!("{from}>{to}/{kind:?}"),
        from: from.into(),
        to: to.into(),
        kind,
        certainty: Certainty::Confirmed,
        evidence: String::new(),
        at: None,
    }
}

fn sample() -> Layout {
    use LinkKind::*;
    layout(&graph::build(&[
        node("lead", "claude"),
        node("run", "orca-run"),
        node("unused-run", "orca-run"),
        node("w1", "claude"),
        node("w2", "codex"),
        node("solo", "agy"),
        link("lead", "run", Coordinates),
        link("run", "w1", Spawned),
        link("run", "w2", Spawned),
        link("w1", "gone", Messaged),
        link("w1", "lead", Messaged),
    ]))
}

#[test]
fn hierarchy_flows_from_coordinator_to_worker() {
    let l = sample();
    let depth = |a: &str| l.nodes[l.position(a).unwrap()].depth;
    assert_eq!(
        (depth("lead"), depth("run"), depth("w1"), depth("solo")),
        (0, 1, 2, 0)
    );
    assert!(l.position("unused-run").is_none());
}

#[test]
fn ended_peers_are_counted_not_drawn() {
    let l = sample();
    assert!(l.position("gone").is_none());
    assert_eq!(l.nodes[l.position("w1").unwrap()].ended, 1);
    assert!(l.links.iter().any(|k| k.kind == LinkKind::Messaged));
}

#[test]
fn every_node_is_reachable_with_arrows() {
    let l = sample();
    let mut seen = HashSet::from([0]);
    let mut queue = vec![0];
    while let Some(i) = queue.pop() {
        for step in [Step::Up, Step::Down, Step::Left, Step::Right] {
            if let Some(n) = l.step(i, step).filter(|n| seen.insert(*n)) {
                queue.push(n);
            }
        }
    }
    assert_eq!(seen.len(), l.nodes.len());
}

#[test]
fn nodes_in_a_column_do_not_overlap() {
    let l = sample();
    for (i, a) in l.nodes.iter().enumerate() {
        for b in &l.nodes[i + 1..] {
            assert!(a.depth != b.depth || (a.row - b.row).abs() >= 1.0);
        }
    }
}

#[test]
fn cycles_do_not_hide_nodes() {
    let l = layout(&graph::build(&[
        node("a", "claude"),
        node("b", "claude"),
        link("a", "b", LinkKind::Spawned),
        link("b", "a", LinkKind::Spawned),
    ]));
    assert_eq!(l.nodes.len(), 2);
}

#[test]
fn terminal_hosting_a_known_session_is_not_duplicated() {
    let g = graph::build(&[
        node("agy:1", "agy"),
        node("term_1", "antigravity"),
        Fact::Alias {
            address: "term_1".into(),
            target: "agy:1".into(),
        },
    ]);
    assert_eq!(g.node_count(), 1);
}

#[test]
fn a_bot_stands_alone_and_never_replaces_a_leader() {
    let facts = [
        node("bot:a", "bot"),
        node("bot:b", "bot"),
        node("lead", "claude"),
        node("w", "codex"),
        node("own", "claude"),
        link("bot:a", "w", LinkKind::Coordinates),
        link("bot:a", "own", LinkKind::Spawned),
        link("lead", "w", LinkKind::Spawned),
    ];
    let made = layout(&graph::build(&facts));
    let at = |a: &str| &made.nodes[made.position(a).unwrap()];
    assert_eq!(made.nodes.len(), 5, "하는 일이 없는 봇도 보인다");
    let parent = |a: &str| at(a).parent.map(|p| made.nodes[p].node.address.as_str());
    assert_eq!(parent("w"), Some("lead"));
    assert_eq!(parent("own"), Some("bot:a"));
}
