use std::{fs, path::Path};

use jihwi_core::{
    deed::{self, Deed},
    ledger::WorkEvent,
    model::{Batch, Certainty, Fact, LinkKind},
    run::Journal,
    session::Provider,
    talk,
};
use serde_json::{Value, json};

fn node(address: &str) -> Fact {
    Fact::Node {
        address: address.into(),
        agent: "claude".into(),
        label: "일".into(),
        state: "busy".into(),
        cwd: None,
        pid: None,
        model: None,
    }
}

fn link(from: &str, to: &str, kind: LinkKind, at: &str) -> Fact {
    Fact::Link {
        id: format!("{from}/{to}/{at}"),
        from: from.into(),
        to: to.into(),
        kind,
        certainty: Certainty::Confirmed,
        evidence: String::new(),
        at: Some(at.into()),
    }
}

fn told(text: &str) -> Value {
    json!({"type": "user", "timestamp": "2027-01-01T01:00:00Z", "message": {"content": text}})
}

fn said(id: &str, text: &str, stop: Option<&str>) -> Value {
    json!({"type": "assistant", "timestamp": "2027-01-01T02:00:00Z", "message": {
        "id": id, "stop_reason": stop, "content": [{"type": "text", "text": text}]}})
}

#[test]
fn claude_orders_and_reports_are_counted_once() {
    let result = json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "content": "파일 내용"}]}});
    let mut meta = told("알림");
    meta["isMeta"] = json!(true);
    let talk = talk::count(
        Provider::Claude,
        "claude:a",
        &[
            told("결제를 살펴봐"),
            said("1", "살펴보겠습니다", None),
            result,
            meta,
            told("<system-reminder>\n시간이 지남"),
            said("2", "찾았습니다", Some("end_turn")),
            said("2", "찾았습니다", Some("end_turn")),
            told("고쳐"),
        ],
    );
    assert_eq!((talk.orders, talk.reports), (2, 1));
    let notes: Vec<_> = talk.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(notes, ["결제를 살펴봐", "찾았습니다", "고쳐"]);
    assert_eq!(talk.last_at.as_deref(), Some("2027-01-01T01:00:00Z"));
}

#[test]
fn codex_counts_only_what_this_thread_was_told() {
    let meta = |path: Option<&str>| json!({"type": "session_meta", "payload": {"agent_path": path, "agent_nickname": "Darwin"}});
    let message = |from: &str, to: &str| {
        json!({"type": "response_item", "payload": {"type": "agent_message", "author": from,
            "recipient": to, "content": [{"type": "input_text", "text": "검토해"}]}})
    };
    let done = json!({"type": "event_msg", "payload": {
        "type": "task_complete", "last_agent_message": "이상 없음"}});
    let mut inherited = message("/root/other", "/root");
    inherited["metadata"] = json!({"inherited_user_message": true});
    let talk = talk::count(
        Provider::Codex,
        "codex:a",
        &[
            meta(Some("/root/check")),
            meta(None),
            // 갈라져 나오기 전에 위쪽 세션이 끝낸 차례
            done.clone(),
            inherited,
            message("/root", "/root/check"),
            message("/root/check", "/root/check/deep"),
            message("/root/check/deep", "/root/check"),
            done,
        ],
    );
    assert_eq!((talk.orders, talk.reports), (2, 1));
    assert_eq!(talk.name.as_deref(), Some("Darwin"));
}

#[test]
fn agy_counts_messages_between_the_two() {
    let system = |from: &str| {
        json!({"type": "SYSTEM_MESSAGE", "content": format!(
            "<SYSTEM_MESSAGE>\n[Message] sender={from} priority=HIGH content=그려\n</SYSTEM_MESSAGE>")})
    };
    let send = |to: &str| {
        json!({"type": "PLANNER_RESPONSE", "tool_calls": [{"name": "send_message",
            "args": {"Recipient": format!("\"{to}\""), "Message": "\"그렸음\""}}]})
    };
    let talk = talk::count(
        Provider::Agy,
        "agy:up",
        &[
            system("up"),
            system("timer"),
            send("up"),
            send("else"),
            json!({"type": "PLANNER_RESPONSE", "content": "끝"}),
        ],
    );
    assert_eq!((talk.orders, talk.reports), (1, 1));
    assert_eq!(talk.notes[0].text, "그려");
    assert_eq!(talk.notes[1].text, "그렸음");
}

#[test]
fn orca_messages_go_to_the_worker_of_the_coordinator() {
    let facts = [
        Fact::Alias {
            address: "orca:term".into(),
            target: "claude:head".into(),
        },
        link("orca:term", "run:1", LinkKind::Coordinates, "1"),
        link("run:1", "orca:worker", LinkKind::Spawned, "1"),
        link("orca:term", "orca:worker", LinkKind::Messaged, "2"),
        link("orca:worker", "orca:term", LinkKind::Messaged, "3"),
        link("orca:worker", "run:1", LinkKind::Messaged, "4"),
        link("orca:worker", "orca:stranger", LinkKind::Messaged, "5"),
    ];
    let talks = talk::messages(&facts);
    let talk = &talks["orca:worker"];
    assert_eq!(talks.len(), 1);
    assert_eq!(talk.parent, "claude:head");
    assert_eq!((talk.orders, talk.reports), (1, 2));
}

#[test]
fn a_growing_record_is_read_on_from_where_it_stopped() {
    let home = std::env::temp_dir().join(format!("jihwi-talk-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let folder = home.join(".claude/projects/shop/up/subagents");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("agent-x.jsonl");
    fs::write(
        file.with_extension("meta.json"),
        r#"{"description":"환불 조사"}"#,
    )
    .unwrap();
    let batch = || Batch {
        source: format!("claude:{}", home.join(".claude").display()),
        facts: Ok(vec![
            node("claude:up"),
            link("claude:up", "claude-sub:agent-x", LinkKind::Spawned, "1"),
            link("claude:gone", "claude-sub:agent-y", LinkKind::Spawned, "1"),
        ]),
    };
    let read = || {
        let talks = talk::talks(&home, &[batch()]);
        let talk = talks["claude-sub:agent-x"].clone();
        assert_eq!(talks.len(), 1, "부모가 끝난 것은 읽지 않는다");
        (talk.orders, talk.reports, talk.name)
    };
    let name = || Some("환불 조사".to_owned());
    let half = said("1", "찾음", Some("end_turn")).to_string();
    let (front, back) = half.split_at(20);
    fs::write(&file, format!("{}\n{front}", told("찾아"))).unwrap();
    assert_eq!(read(), (1, 0, name()));
    append(&file, &format!("{back}\n"));
    assert_eq!(read(), (1, 1, name()));
    assert_eq!(read(), (1, 1, name()), "읽은 것을 다시 세지 않는다");
    fs::write(&file, format!("{}\n", told("새로"))).unwrap();
    assert_eq!(read(), (1, 0, name()), "새로 쓴 파일은 처음부터 센다");
    fs::remove_dir_all(&home).unwrap();
}

fn append(file: &Path, text: &str) {
    let before = fs::read_to_string(file).unwrap();
    fs::write(file, before + text).unwrap();
}

#[test]
fn deeds_of_a_bot_are_kept_apart_from_other_events() {
    // SQLite가 옆에 만드는 파일까지 함께 지우도록 폴더에 둔다.
    let home = std::env::temp_dir().join(format!("jihwi-deed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    let journal = Journal::open(&home.join("runs.sqlite")).unwrap();
    let now = jiff::Timestamp::now().as_second();
    let add = |bot, deed, target| {
        journal
            .add_deed(now, bot, deed, target, "환불", "")
            .unwrap()
    };
    add("a", Deed::Heard, "new:1");
    add("a", Deed::Ordered, "new:1");
    add("a", Deed::Closed, "new:1");
    add("b", Deed::Heard, "claude:z");
    let event = WorkEvent {
        at: now,
        kind: "boot".into(),
        actor: "jihwi".into(),
        target: String::new(),
        summary: "켬".into(),
        detail: String::new(),
    };
    journal.record_event(&event).unwrap();
    assert_eq!(journal.recent_events(9).unwrap(), [event]);

    journal.move_deeds("new:1", "claude:y").unwrap();
    let deeds = journal.deeds(9).unwrap();
    assert_eq!(deeds.len(), 4);
    let talks = deed::talks("a", "bot:a", &deeds);
    assert_eq!(talks.len(), 1);
    assert_eq!(
        (talks["claude:y"].orders, talks["claude:y"].reports),
        (1, 1)
    );
    journal.forget_deeds("a").unwrap();
    assert_eq!(journal.deeds(9).unwrap().len(), 1);
    drop(journal);
    fs::remove_dir_all(&home).unwrap();
}
