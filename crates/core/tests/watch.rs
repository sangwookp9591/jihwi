//! 답 없는 질문, 조용한 세션, 교착 상태를 모의 관계로 만들어 찾는다.

use std::{collections::HashMap, time::Duration};

use jihwi_core::{
    graph,
    model::{Certainty, Fact, LinkKind},
    provider::orca,
    watch::{Trouble, troubles},
};
use serde_json::json;

fn node(address: &str, state: &str) -> Fact {
    Fact::Node {
        address: address.into(),
        agent: "claude".into(),
        label: format!("{address} 일"),
        state: state.into(),
        cwd: None,
        pid: None,
        model: None,
    }
}

fn link(from: &str, to: &str, kind: LinkKind, minutes: i64) -> Fact {
    let at = jiff::Timestamp::now() - jiff::SignedDuration::from_mins(minutes);
    Fact::Link {
        id: format!("{from}/{to}/{kind:?}"),
        from: from.into(),
        to: to.into(),
        kind,
        certainty: Certainty::Confirmed,
        evidence: String::new(),
        at: Some(at.to_string()),
    }
}

fn find(facts: &[Fact], minutes: &[(&str, u64)]) -> HashMap<String, Trouble> {
    let quiet: HashMap<&str, u64> = minutes.iter().copied().collect();
    troubles(&graph::build(facts), |address| {
        quiet.get(address).map(|m| Duration::from_secs(m * 60))
    })
}

#[test]
fn sessions_waiting_for_each_other_are_found() {
    let facts = [
        node("a", "idle"),
        node("b", "idle"),
        node("c", "idle"),
        link("a", "b", LinkKind::Asks, 1),
        link("b", "a", LinkKind::Asks, 1),
        link("c", "a", LinkKind::Asks, 1),
    ];
    let found = find(&facts, &[]);
    assert_eq!(found["a"], Trouble::Deadlock(vec!["b 일".into()]));
    assert_eq!(found["b"], Trouble::Deadlock(vec!["a 일".into()]));
    assert!(!found.contains_key("c"), "고리 밖에서 기다리는 세션이다");
}

#[test]
fn a_ring_through_a_run_is_found() {
    // 작업자는 묶음에 묻고, 묶음을 조정하는 세션은 그 작업자에게 묻는다.
    let facts = [
        node("boss", "idle"),
        node("run:1", "run"),
        node("worker", "idle"),
        link("boss", "run:1", LinkKind::Coordinates, 9),
        link("worker", "run:1", LinkKind::Asks, 1),
        link("boss", "worker", LinkKind::Asks, 1),
    ];
    let found = find(&facts, &[]);
    assert_eq!(found["boss"], Trouble::Deadlock(vec!["worker 일".into()]));
    assert!(!found.contains_key("run:1"));
}

#[test]
fn unanswered_questions_are_found_after_a_while() {
    let ask = |minutes| {
        [
            node("a", "idle"),
            node("b", "busy"),
            link("a", "b", LinkKind::Asks, minutes),
        ]
    };
    assert!(find(&ask(2), &[]).is_empty());
    assert!(matches!(find(&ask(7), &[])["a"], Trouble::Unanswered(_)));
    let gone = [node("a", "idle"), link("a", "b", LinkKind::Asks, 0)];
    assert_eq!(find(&gone, &[])["a"], Trouble::Gone);
    let approval = [node("a", "waiting")];
    assert!(find(&approval, &[("a", 1)]).is_empty());
    assert!(matches!(
        find(&approval, &[("a", 6)])["a"],
        Trouble::Unanswered(_)
    ));
}

#[test]
fn quiet_work_is_found_unless_its_child_is_working() {
    let mut facts = vec![node("a", "busy"), node("idle", "idle")];
    let minutes = [("a", 20), ("child", 1), ("idle", 99)];
    let found = find(&facts, &minutes);
    assert!(matches!(found["a"], Trouble::Quiet(_)));
    assert_eq!(found.len(), 1, "쉬는 세션은 조용해도 된다");
    assert!(find(&facts, &[]).is_empty(), "모르면 판단하지 않는다");
    facts.push(node("child", "active?"));
    facts.push(link("a", "child", LinkKind::Spawned, 20));
    assert!(find(&facts, &minutes).is_empty());
    assert_eq!(find(&facts, &[("a", 20), ("child", 20)]).len(), 1);
}

#[test]
fn only_a_pending_question_waits() {
    let message = |id: &str, kind: &str, status: &str| {
        json!({"id": id, "from_handle": "a", "to_handle": "b", "type": kind,
               "question_status": status, "created_at": "2026-12-28T00:00:00Z"})
    };
    let facts = orca::messages(&json!({"messages": [
        message("1", "question", "pending"),
        message("2", "question", "answered"),
        message("3", "status", ""),
    ]}));
    let kinds: Vec<LinkKind> = facts
        .iter()
        .filter_map(|f| match f {
            Fact::Link { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [LinkKind::Asks, LinkKind::Messaged, LinkKind::Messaged]
    );
}
