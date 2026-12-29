use std::collections::HashMap;

use jihwi_core::{
    control, graph,
    model::{Batch, Certainty, Fact, LinkKind},
    provider::{
        agy, orca,
        process::{self, Proc},
    },
    store::Store,
};
use petgraph::visit::{EdgeRef, IntoEdgeReferences};
use serde_json::json;

fn node(address: &str, pid: u32) -> Fact {
    Fact::Node {
        address: address.into(),
        agent: "claude".into(),
        label: address.into(),
        state: "busy".into(),
        cwd: None,
        pid: Some(pid),
        model: None,
    }
}

fn proc(parent: u32, handle: &str) -> Proc {
    Proc {
        parent: Some(parent),
        name: String::new(),
        env: HashMap::from([("ORCA_TERMINAL_HANDLE".into(), handle.into())]),
        server: false,
        agy_app: false,
    }
}

#[test]
fn dispatch_message_reaches_the_live_session() {
    let mut facts = vec![node("claude:a", 10)];
    facts.extend(process::process_links(
        &HashMap::from([(10, proc(1, "structworker_1"))]),
        &HashMap::from([(10, "claude:a".into())]),
    ));
    facts.extend(orca::workers(&json!({"workers": [
        {"dispatchId": "ctx_1", "runId": "run_1", "agentTerminalHandle": "structworker_1"}]})));
    facts.extend(orca::messages(&json!({"messages": [
        {"id": "m1", "from_handle": "dispatch:ctx_1", "to_handle": "run:run_1", "type": "status", "created_at": "1"},
        {"id": "m2", "from_handle": "structworker_1", "to_handle": "run:run_1", "type": "status", "created_at": "2"}]})));

    let g = graph::build(&facts);
    let e = g
        .edge_references()
        .find(|e| e.weight().kind == LinkKind::Messaged)
        .unwrap();
    assert_eq!(g[e.source()].address, "claude:a");
    assert_eq!(
        (e.weight().count, e.weight().last_at.as_deref()),
        (2, Some("2"))
    );
}

#[test]
fn child_does_not_steal_the_inherited_handle() {
    let procs = HashMap::from([(10, proc(1, "h")), (11, proc(10, "h")), (12, proc(11, "h"))]);
    let sessions = HashMap::from([(10, "claude:a".to_string()), (12, "codex:b".to_string())]);
    let facts = process::process_links(&procs, &sessions);
    let aliases: Vec<_> = facts
        .iter()
        .filter(|f| matches!(f, Fact::Alias { .. }))
        .collect();
    assert_eq!(
        aliases,
        [&Fact::Alias {
            address: "h".into(),
            target: "claude:a".into()
        }]
    );
    assert!(facts.iter().any(
        |f| matches!(f, Fact::Link { from, to, .. } if from == "claude:a" && to == "codex:b")
    ));
}

#[test]
fn handoff_coordination_is_only_inferred() {
    let facts = orca::messages(&json!({"messages": [
        {"id": "m", "run_id": "r", "from_handle": "orca_session_id:x", "to_handle": "dispatch:c", "type": "handoff"}]}));
    assert!(facts.iter().any(|f| matches!(
        f,
        Fact::Link {
            kind: LinkKind::Coordinates,
            certainty: Certainty::Inferred,
            ..
        }
    )));
}

#[test]
fn log_records_changes_and_keeps_sessions_when_a_collector_fails() {
    let mut store = Store::in_memory().unwrap();
    let batch = |facts| Batch {
        source: "s".into(),
        facts,
    };
    assert_eq!(store.record(&batch(Ok(vec![node("a", 1)])), 1).unwrap(), 1);
    assert_eq!(store.record(&batch(Ok(vec![node("a", 1)])), 2).unwrap(), 0);
    assert_eq!(
        store.record(&batch(Err(anyhow::anyhow!("x"))), 3).unwrap(),
        0
    );
    assert_eq!(store.current().unwrap().len(), 1);
    assert_eq!(store.record(&batch(Ok(vec![])), 4).unwrap(), 1);
    assert!(store.current().unwrap().is_empty());
}

#[test]
fn agy_conversations_are_attributed_to_their_process() {
    let files = process::parse_open_files(
        "p7\nn/tmp/x\nn/d/conversations/a.db\nn/d/conversations/a.db-wal\np8\nn/e/presence/b.lock\nn/e/presence\n",
    );
    let open = agy::open_conversations(&files);
    assert_eq!(open.len(), 2);
    assert_eq!(open["a"], (7, "/d".into()));
    assert_eq!(open["b"], (8, "/e".into()));
}

#[test]
fn disconnected_terminals_are_not_live() {
    let facts = orca::terminals(&json!({"terminals": [
        {"handle": "term_1", "connected": true}, {"handle": "term_2", "connected": false}]}));
    assert_eq!(facts.len(), 1);
}

#[test]
fn internal_processes_are_not_sessions() {
    let mut internal = proc(1, "h");
    internal.env.insert("JIHWI_INTERNAL".into(), "1".into());
    let procs = HashMap::from([(10, proc(1, "h")), (11, internal)]);
    let mut facts = vec![node("claude:a", 10), node("claude:b", 11)];
    process::drop_internal(&procs, &mut facts);
    assert_eq!(facts, [node("claude:a", 10)]);
}

#[test]
fn only_a_server_without_an_orca_session_is_shared() {
    let mut own = proc(1, "term_a");
    assert!(!own.shared_server());
    own.server = true;
    assert!(!own.shared_server(), "Orca는 세션마다 서버를 띄운다");
    own.env.clear();
    assert!(own.shared_server(), "데스크톱 앱의 서버");
}

#[test]
fn antigravity_app_sessions_are_marked_in_app() {
    let app = Proc {
        parent: Some(1),
        name: "language_server".into(),
        env: HashMap::new(),
        server: true,
        agy_app: true,
    };
    assert!(app.shared_server());
    assert!(control::in_app("agy:abc-123", None));
    assert!(!control::in_app("agy:abc-123", Some(42)));
}
