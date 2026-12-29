use std::{path::Path, sync::atomic::AtomicBool, thread, time::Duration};

use jihwi_core::{
    model::{Batch, Fact},
    provider::agy::first_folder,
    session::{Line, Provider},
    transcript::{lines, parse, vitals},
    verify::{run, suggest},
};
use serde_json::json;

#[test]
fn claude_uses_the_latest_real_answer() {
    let answer = |model: &str, input: u64, side: bool| {
        json!({"type": "assistant", "effort": "high", "uuid": format!("u{input}"),
        "isSidechain": side, "message": {"model": model, "content": [{"type": "text", "text": "답"}],
        "usage": {"input_tokens": input, "cache_read_input_tokens": 1000, "output_tokens": 7}}})
    };
    let mut records = vec![
        json!({"type": "user", "message": {"content": "질문"}}),
        json!({"type": "user", "message": {"content": "<command-name>/x</command-name>"}}),
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "긴 출력"}]}}),
        answer("claude-opus-5-6", 39_000, false),
        answer("claude-haiku-5-5", 5, true),
        answer("<synthetic>", 0, false),
    ];
    let vital = parse(Provider::Claude, &records);
    assert_eq!(vital.model.as_deref(), Some("claude-opus-5-6"));
    assert_eq!(vital.effort.as_deref(), Some("high"));
    assert_eq!(vital.usage.unwrap().percent(), Some(10));
    assert_eq!(vital.answer.as_deref(), Some("u39000"));
    assert_eq!(
        lines(Provider::Claude, &records)[..2],
        [Line::You("질문".into()), Line::Agent("답".into())]
    );
    records.push(json!({"type": "system", "subtype": "compact_boundary"}));
    assert_eq!(parse(Provider::Claude, &records).usage, None);
}

#[test]
fn unknown_window_gives_no_percent() {
    let records =
        [json!({"type": "assistant", "message": {"model": "other", "usage": {"input_tokens": 5}}})];
    let usage = parse(Provider::Claude, &records).usage.unwrap();
    assert_eq!((usage.used, usage.percent()), (5, None));
}

#[test]
fn codex_knows_whether_it_is_working() {
    let mut records = vec![
        json!({"type": "turn_context", "payload": {"model": "gpt-6.2-sol", "effort": "medium"}}),
        json!({"type": "event_msg", "payload": {"type": "task_started"}}),
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
            "last_token_usage": {"total_tokens": 50}, "model_context_window": 200}}}),
        json!({"type": "event_msg", "payload": {"type": "item_completed", "item": {
            "type": "CommandExecution", "command": ["/bin/zsh", "-lc", "ls"]}}}),
    ];
    let vital = parse(Provider::Codex, &records);
    assert_eq!(
        (vital.working, vital.usage.unwrap().percent()),
        (Some(true), Some(25))
    );
    assert_eq!(vital.effort.as_deref(), Some("medium"));
    assert_eq!(lines(Provider::Codex, &records), [Line::Tool("ls".into())]);
    records.push(json!({"payload": {"type": "task_complete", "turn_id": "t1"}}));
    let vital = parse(Provider::Codex, &records);
    assert_eq!(vital.working, Some(false));
    assert_eq!(vital.answer.as_deref(), Some("t1"));
    records.push(json!({"payload": {"type": "turn_started"}}));
    assert_eq!(parse(Provider::Codex, &records).working, Some(true));
}

#[test]
fn small_codex_rollout_without_turn_events_is_not_idle() {
    let home = std::env::temp_dir().join(format!("jihwi-codex-open-{}", std::process::id()));
    let sessions = home.join(".codex/sessions/2026/12/29");
    std::fs::create_dir_all(&sessions).unwrap();
    let rollout = sessions.join("rollout-2026-12-29T00-00-00-s1.jsonl");
    std::fs::write(
        &rollout,
        json!({"type": "turn_context", "payload": {"model": "gpt-6.2-sol"}}).to_string(),
    )
    .unwrap();
    let db = rusqlite::Connection::open(home.join(".codex/state_5.sqlite")).unwrap();
    db.execute(
        "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, model TEXT, reasoning_effort TEXT)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO threads (id, rollout_path) VALUES (?1, ?2)",
        ("s1", rollout.display().to_string()),
    )
    .unwrap();
    drop(db);
    let mut batches = [Batch {
        source: format!("codex:{}", home.join(".codex").display()),
        facts: Ok(vec![Fact::Node {
            address: "codex:s1".into(),
            agent: "codex".into(),
            label: String::new(),
            state: "open".into(),
            cwd: None,
            pid: None,
            model: None,
        }]),
    }];
    let found = vitals(&home, &mut batches);
    std::fs::remove_dir_all(&home).unwrap();
    assert_eq!(found["codex:s1"].working, None);
    if let Fact::Node { state, .. } = &batches[0].facts.as_ref().unwrap()[0] {
        assert_eq!(
            state, "open",
            "작은 파일에 끝 표시가 없으면 idle로 바꾸지 않는다"
        );
    } else {
        panic!("노드가 없음");
    }
}

#[test]
fn agy_model_name_carries_the_effort() {
    let records = [
        json!({"type": "USER_INPUT", "content": "<USER_REQUEST>\n안녕\n</USER_REQUEST>\n<META>x</META>"}),
        json!({"type": "PLANNER_RESPONSE", "model": "gemini-4-neon-xhigh", "content": "네",
            "step_index": 5, "input_tokens": 1000, "cache_read_tokens": 500}),
    ];
    let vital = parse(Provider::Agy, &records);
    assert_eq!(vital.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(vital.effort.as_deref(), Some("xhigh"));
    assert_eq!(vital.usage.unwrap().used, 1500);
    assert_eq!(vital.answer.as_deref(), Some("5"));
    assert_eq!(
        lines(Provider::Agy, &records),
        [Line::You("안녕".into()), Line::Agent("네".into())]
    );
}

#[test]
fn agy_folder_is_decoded() {
    let folder = first_folder(r#"["file:///work/%EC%95%B1%20a"]"#);
    assert_eq!(folder.as_deref(), Some("/work/앱 a"));
    assert_eq!(first_folder("[]"), None);
}

#[test]
fn check_result_comes_from_the_exit_code() {
    let go = AtomicBool::new(false);
    let ok = run("echo 됨; echo 오류 >&2", Path::new("/"), &go).unwrap();
    assert!(ok.passed() && ok.output.contains("됨") && ok.output.contains("오류"));
    let bad = run("echo 모두 통과했습니다; exit 3", Path::new("/"), &go).unwrap();
    assert!(!bad.passed() && bad.code == Some(3));
}

#[test]
fn check_can_be_stopped_with_its_children() {
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        let running = s.spawn(|| run("sleep 30 & sleep 30; wait", Path::new("/"), &stop));
        thread::sleep(Duration::from_millis(300));
        stop.store(true, std::sync::atomic::Ordering::Release);
        assert!(running.join().unwrap().is_err());
    });
}

#[test]
fn test_command_is_suggested_from_the_folder() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert_eq!(suggest(here).as_deref(), Some("cargo test"));
    assert_eq!(suggest(Path::new("/")), None);
}

#[test]
fn live_sessions_and_subagents_are_read_from_their_files() {
    let home = std::env::temp_dir().join(format!("jihwi-vitals-{}", std::process::id()));
    let project = home.join(".claude/projects/p");
    let folder = project.join("s1/subagents");
    std::fs::create_dir_all(&folder).unwrap();
    let answer = |side: bool, model: &str| {
        json!({"type": "assistant", "effort": "low", "isSidechain": side, "message": {
            "model": model, "usage": {"input_tokens": 4000}}})
        .to_string()
    };
    std::fs::write(project.join("s1.jsonl"), answer(false, "claude-opus-5-6")).unwrap();
    std::fs::write(
        folder.join("agent-1.jsonl"),
        answer(true, "claude-haiku-5-5"),
    )
    .unwrap();
    let node = |address: &str| Fact::Node {
        address: address.into(),
        agent: "claude".into(),
        label: String::new(),
        state: "busy".into(),
        cwd: None,
        pid: None,
        model: None,
    };
    let mut batches = [Batch {
        source: format!("claude:{}", home.join(".claude").display()),
        facts: Ok(vec![node("claude:s1"), node("claude-sub:agent-1")]),
    }];
    let found = vitals(&home, &mut batches);
    std::fs::remove_dir_all(&home).unwrap();
    assert_eq!(found["claude:s1"].model.as_deref(), Some("claude-opus-5-6"));
    let sub = &found["claude-sub:agent-1"];
    assert_eq!(sub.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(sub.usage.unwrap().percent(), Some(1));
}

#[test]
fn stubborn_check_can_still_be_stopped() {
    let stop = AtomicBool::new(false);
    let started = std::time::Instant::now();
    std::thread::scope(|s| {
        let run = s.spawn(|| {
            run(
                "trap '' TERM; while :; do sleep 0.2; done",
                &std::env::temp_dir(),
                &stop,
            )
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        stop.store(true, std::sync::atomic::Ordering::Release);
        assert!(run.join().unwrap().is_err());
    });
    assert!(started.elapsed().as_secs() < 5);
}

#[test]
fn process_that_left_the_group_does_not_hold_the_result() {
    let started = std::time::Instant::now();
    // 새 묶음으로 옮겨 가 출력을 쥐고 있는 프로세스
    let outcome = run(
        "echo 결과; perl -e 'setpgrp(0,0); sleep 8' & sleep 0.3; exit 0",
        &std::env::temp_dir(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(outcome.passed() && outcome.output.contains("결과"));
    assert!(started.elapsed().as_secs() < 7);
}
