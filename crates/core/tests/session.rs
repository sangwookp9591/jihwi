use std::{
    path::PathBuf,
    process::Command,
    sync::mpsc,
    time::{Duration, Instant},
};

use jihwi_core::session::{
    Agent, Ask, Grant, Line, Provider, Record, Session, Spec, State, Update, Wants, folders,
    protocol::{Driver, driver},
    risk,
};
use serde_json::{Value, json};

fn spec(provider: Provider) -> Spec {
    Spec {
        provider,
        model: Some("m".into()),
        resume: None,
        effort: Some("low".into()),
        cwd: std::env::temp_dir(),
        prompt: "파일을 만들어줘".into(),
        read_only: false,
        grant: Grant::Ask,
        wide: false,
    }
}

fn updates(driver: &mut dyn Driver, message: Value) -> Vec<Update> {
    driver.receive(&message).1
}

fn only_ask(updates: Vec<Update>) -> Ask {
    match updates.as_slice() {
        [Update::Ask(ask)] => ask.clone(),
        other => panic!("승인 요청이 아님: {other:?}"),
    }
}

#[test]
fn claude_turn_with_approval() {
    let mut d = driver(&spec(Provider::Claude));
    assert_eq!(d.open()[1]["message"]["content"], "파일을 만들어줘");
    assert_eq!(
        updates(
            &mut *d,
            json!({"type": "system", "subtype": "init", "session_id": "s1", "model": "claude-haiku-5-5"})
        ),
        [
            Update::Started {
                address: "claude:s1".into(),
                model: Some("claude-haiku-5-5".into())
            },
            Update::Working
        ]
    );
    let input = json!({"command": "touch hello.txt", "description": "Create"});
    let ask = only_ask(updates(
        &mut *d,
        json!({"type": "control_request", "request_id": "r1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "display_name": "Bash", "input": input}}),
    ));
    assert_eq!(
        (ask.detail.as_str(), ask.risk.as_deref()),
        ("touch hello.txt", None)
    );
    let reply = &d.answer(&ask.id, true)[0]["response"];
    assert_eq!(reply["request_id"], "r1");
    assert_eq!(
        reply["response"],
        json!({"behavior": "allow", "updatedInput": input})
    );
    assert!(
        d.answer(&ask.id, true).is_empty(),
        "같은 요청에 두 번 답하지 않는다"
    );
    assert_eq!(
        updates(
            &mut *d,
            json!({"type": "result", "subtype": "success", "is_error": false})
        ),
        [Update::Idle]
    );
}

#[test]
fn claude_ignores_subagent_text_and_reports_errors() {
    let mut d = driver(&spec(Provider::Claude));
    let text = |parent: Value| {
        json!({"type": "assistant", "parent_tool_use_id": parent,
        "message": {"content": [{"type": "text", "text": "안녕"}]}})
    };
    assert_eq!(
        updates(&mut *d, text(Value::Null)),
        [Update::Text("안녕".into())]
    );
    assert!(updates(&mut *d, text(json!("t1"))).is_empty());
    let failed = json!({"type": "result", "is_error": true, "result": "한도 초과"});
    assert_eq!(
        updates(&mut *d, failed.clone()),
        [Update::Error("한도 초과".into()), Update::Idle]
    );
    d.interrupt();
    assert_eq!(
        updates(&mut *d, failed),
        [Update::Idle],
        "직접 멈춘 것은 오류가 아니다"
    );
}

fn codex() -> Box<dyn Driver> {
    let mut d = driver(&spec(Provider::Codex));
    let start = d.open().pop().unwrap();
    assert_eq!(start["params"]["approvalPolicy"], "untrusted");
    let (replies, _) =
        d.receive(&json!({"id": 1, "result": {"thread": {"id": "t1"}, "model": "gpt-6-luna"}}));
    assert_eq!(replies[0]["method"], "turn/start");
    assert_eq!(replies[0]["params"]["effort"], "low");
    d.receive(
        &json!({"method": "turn/started", "params": {"threadId": "t1", "turn": {"id": "u1"}}}),
    );
    d
}

#[test]
fn codex_command_approval_and_interrupt() {
    let mut d = codex();
    let ask = only_ask(updates(
        &mut *d,
        json!({"id": 0, "method": "item/commandExecution/requestApproval", "params": {
            "threadId": "t1", "turnId": "u1", "itemId": "i1", "command": "/bin/zsh -lc 'git push'"}}),
    ));
    assert_eq!(ask.risk.as_deref(), Some("push"));
    assert_eq!(
        d.answer(&ask.id, false),
        [json!({"id": 0, "result": {"decision": "decline"}})]
    );
    assert_eq!(d.prompt("그리고")[0]["method"], "turn/steer");
    assert_eq!(
        d.interrupt()[0]["params"],
        json!({"threadId": "t1", "turnId": "u1"})
    );
    assert_eq!(
        updates(
            &mut *d,
            json!({"method": "turn/completed", "params": {"threadId": "t1", "turn": {"status": "interrupted"}}})
        ),
        [Update::Idle]
    );
    assert_eq!(d.prompt("다시")[0]["method"], "turn/start");
}

#[test]
fn a_command_too_long_to_show_is_never_allowed_lightly() {
    let mut d = codex();
    let mut ask = |command: String| {
        only_ask(updates(
            &mut *d,
            json!({"id": 0, "method": "item/commandExecution/requestApproval", "params": {
                "threadId": "t1", "turnId": "u1", "itemId": "i1", "command": command}}),
        ))
    };
    let whole = ask(format!("echo {}", "a".repeat(9_000)));
    assert!(whole.detail.chars().count() > 9_000 && whole.risk.is_none());
    let cut = ask(format!("echo {}", "a".repeat(30_000)));
    assert!(cut.detail.ends_with("자 더 있음)"));
    assert!(cut.risk.is_some(), "낱말을 적어야 허용된다");
}

#[test]
fn codex_file_approval_shows_the_change() {
    let mut d = codex();
    d.receive(
        &json!({"method": "item/started", "params": {"threadId": "t1", "item": {
        "type": "fileChange", "id": "i2", "changes": [{"path": "a.rs", "diff": "+x"}]}}}),
    );
    let ask = only_ask(updates(
        &mut *d,
        json!({"id": 7, "method": "item/fileChange/requestApproval", "params": {"threadId": "t1", "itemId": "i2"}}),
    ));
    assert!(ask.detail.contains("a.rs") && ask.detail.contains("+x"));
}

#[test]
fn codex_other_threads_do_not_end_our_turn() {
    let mut d = codex();
    let other = json!({"method": "turn/completed", "params": {"threadId": "child", "turn": {"status": "completed"}}});
    assert!(updates(&mut *d, other).is_empty());
}

fn agy() -> Box<dyn Driver> {
    let mut d = driver(&spec(Provider::Agy));
    d.open();
    assert_eq!(
        d.receive(&json!({"id": 0, "result": {}})).0[0]["method"],
        "session/new"
    );
    let (replies, _) = d.receive(&json!({"id": 1, "result": {"sessionId": "s"}}));
    assert_eq!(replies[0]["params"]["configId"], "model");
    d
}

#[test]
fn agy_sets_model_and_effort_before_the_prompt() {
    let mut d = agy();
    let (effort, started) = d.receive(
        &json!({"id": 2, "result": {"configOptions": [{"id": "model", "currentValue": "m"}]}}),
    );
    assert_eq!(effort[0]["params"]["configId"], "thought_level");
    assert_eq!(
        started,
        [Update::Started {
            address: "agy:s".into(),
            model: Some("m".into())
        }]
    );
    let (prompt, _) = d.receive(&json!({"id": 3, "result": {}}));
    assert_eq!(prompt[0]["method"], "session/prompt");

    let chunk = |id: &str, t: &str| {
        json!({"method": "session/update", "params": {"update": {
        "sessionUpdate": "agent_message_chunk", "messageId": id, "content": {"type": "text", "text": t}}}})
    };
    assert_eq!(
        updates(&mut *d, chunk("a", "안")),
        [Update::Text("안".into())]
    );
    assert_eq!(
        updates(&mut *d, chunk("a", "녕")),
        [Update::TextPart("녕".into())]
    );
    assert_eq!(
        updates(&mut *d, chunk("b", "끝")),
        [Update::Text("끝".into())]
    );
    assert_eq!(
        updates(
            &mut *d,
            json!({"id": 10, "result": {"stopReason": "end_turn"}})
        ),
        [Update::Idle]
    );
}

#[test]
fn agy_does_not_run_with_another_model() {
    let mut d = agy();
    let (replies, updates) =
        d.receive(&json!({"id": 2, "error": {"code": -32602, "message": "없는 모델"}}));
    assert!(replies.is_empty());
    assert_eq!(updates, [Update::Broken("없는 모델".into())]);
    assert!(
        d.prompt("그래도 해줘").is_empty(),
        "기본 모델로 보내지 않는다"
    );
}

#[test]
fn agy_edits_name_their_files() {
    let wants = |call: Value| {
        let request = json!({"id": "1", "method": "session/request_permission", "params": {
            "toolCall": call, "options": []}});
        only_ask(updates(&mut *agy(), request)).wants
    };
    let edit = |locations: Value| {
        json!({"name": "write_file", "kind": "edit", "title": "File a.txt",
            "locations": locations, "rawInput": {"Path": "/w/a.txt"}})
    };
    let files = json!([{"path": "/w/a.txt"}]);
    assert_eq!(wants(edit(files)), Wants::Edit(vec!["/w/a.txt".into()]));
    // 어느 파일인지 모르면 사람이 정한다.
    assert_eq!(wants(edit(json!([{}]))), Wants::Other);
    assert_eq!(
        wants(json!({"name": "write_file", "kind": "edit"})),
        Wants::Other
    );
}

#[test]
fn agy_interrupt_cancels_pending_approvals() {
    let mut d = agy();
    let request = |id: &str| {
        json!({"id": id, "method": "session/request_permission", "params": {
        "toolCall": {"name": "run_command", "title": "ls", "rawInput": {"CommandLine": "ls"}},
        "options": [{"optionId": "always", "kind": "allow_always"}, {"optionId": "allow", "kind": "allow_once"}]}})
    };
    let ask = only_ask(updates(&mut *d, request("1")));
    assert_eq!(
        d.answer(&ask.id, true)[0]["result"]["outcome"]["optionId"],
        "allow"
    );
    d.receive(&request("2"));
    let sent = d.interrupt();
    assert_eq!(sent[0]["method"], "session/cancel");
    assert_eq!(sent[1]["result"]["outcome"]["outcome"], "cancelled");
}

#[test]
fn risky_words_are_found_as_whole_words() {
    assert_eq!(risk("cd a && rm -rf b").as_deref(), Some("rm"));
    assert_eq!(risk("mcp__x__delete_file").as_deref(), Some("delete"));
    assert_eq!(risk("cargo test --format pretty"), None);
    assert_eq!(risk("docker run --rm app make check"), None);
    assert_eq!(risk("docker run --rm app rm a").as_deref(), Some("rm"));
    assert_eq!(risk("rsync --delete a b").as_deref(), Some("delete"));
}

#[test]
fn record_waits_for_approval_and_never_claims_success() {
    let mut r = Record::new(spec(Provider::Claude), "new:1".into());
    r.apply(Update::Ask(Ask {
        id: "1".into(),
        title: String::new(),
        detail: String::new(),
        risk: None,
        wants: Wants::Other,
    }));
    let state = |r: &Record| match r.fact() {
        jihwi_core::model::Fact::Node { state, .. } => state,
        _ => unreachable!(),
    };
    assert_eq!(state(&r), "waiting");
    r.apply(Update::Idle);
    assert_eq!((state(&r).as_str(), r.asks.len()), ("idle", 0));
    r.apply(Update::Exited(Some("죽음".into())));
    assert_eq!(r.state, State::Failed);
}

#[test]
fn folders_come_from_known_sessions_or_the_disk() {
    let root = std::env::temp_dir().join(format!("jihwi-folders-{}", std::process::id()));
    std::fs::create_dir_all(root.join("shop")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    let known = [PathBuf::from("/work/Shop"), PathBuf::from("/work/docs")];
    assert_eq!(folders("shop", &known, &root), [known[0].clone()]);
    assert_eq!(folders("~/sh", &known, &root), [root.join("shop")]);
    assert_eq!(folders("~", &known, &root).len(), 3);
    std::fs::remove_dir_all(root).unwrap();
}

/// 정해진 대로 답하는 모의 CLI. 구독 사용량 없이 프로세스 처리를 시험한다.
fn mock(script: &str) -> (Session, mpsc::Receiver<Update>) {
    let (tx, rx) = mpsc::channel();
    let session = Session::spawn(
        Command::new("/bin/sh").args(["-c", script]),
        driver(&spec(Provider::Claude)),
        move |u| drop(tx.send(u)),
    )
    .unwrap();
    (session, rx)
}

fn next(rx: &mpsc::Receiver<Update>) -> Update {
    rx.recv_timeout(Duration::from_secs(10)).unwrap()
}

#[test]
fn process_round_trip() {
    let (session, rx) = mock(
        r#"read a; read b
        echo '{"type":"control_request","request_id":"r","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}'
        read c; case "$c" in *allow*) echo '{"type":"result","is_error":false}';; esac
        read d"#,
    );
    let Update::Ask(ask) = next(&rx) else {
        panic!()
    };
    session.answer(&ask.id, true);
    assert_eq!(next(&rx), Update::Idle);
    session.close();
    assert_eq!(next(&rx), Update::Exited(None));
}

#[test]
fn crash_is_reported_with_its_reason() {
    let (_session, rx) = mock("echo 로그인 필요 >&2; exit 3");
    let Update::Exited(Some(reason)) = next(&rx) else {
        panic!()
    };
    assert!(reason.contains("로그인 필요"));
}

#[test]
fn close_also_stops_what_the_agent_started() {
    let (session, rx) = mock("sleep 60 & echo '{\"type\":\"result\"}'; wait");
    assert_eq!(next(&rx), Update::Idle);
    let started = Instant::now();
    session.close();
    // sleep이 살아 있으면 stdout이 닫히지 않아 종료가 오지 않는다.
    assert_eq!(next(&rx), Update::Exited(None));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn transcript_joins_streamed_parts() {
    let mut r = Record::new(spec(Provider::Agy), "new:1".into());
    r.apply(Update::Text("안".into()));
    r.apply(Update::TextPart("녕".into()));
    assert_eq!(r.lines[1], Line::Agent("안녕".into()));
}

#[test]
fn resume_continues_the_same_conversation() {
    let resumed = |provider| Spec {
        model: None,
        effort: None,
        resume: Some("old".into()),
        ..spec(provider)
    };
    let start = driver(&resumed(Provider::Codex)).open().pop().unwrap();
    assert_eq!(start["method"], "thread/resume");
    assert_eq!(start["params"]["threadId"], "old");
    assert_eq!(start["params"]["approvalPolicy"], "untrusted");

    let mut d = driver(&resumed(Provider::Agy));
    d.open();
    let (resume, _) = d.receive(&json!({"id": 0, "result": {}}));
    assert_eq!(resume[0]["method"], "session/resume");
    let (prompt, _) = d.receive(&json!({"id": 1, "result": {}}));
    assert_eq!(prompt[0]["params"]["sessionId"], "old");
}

#[test]
fn only_plain_session_ids_reach_a_command() {
    use jihwi_core::control::{can_end, session_id};
    assert_eq!(session_id("codex:01a-b"), Some((Provider::Codex, "01a-b")));
    for bad in [
        "codex:--all",
        "claude:../x",
        "claude:",
        "run:1",
        "claude-sub:a",
    ] {
        assert_eq!(session_id(bad), None, "{bad}");
    }
    assert!(can_end("claude:a", Some(1)) && can_end("term_1", None));
    assert!(!can_end("claude:a", None) && !can_end("run:1", None));
}

#[test]
fn context_usage_comes_from_each_cli() {
    use jihwi_core::transcript::Usage;
    let usage = |used, size| {
        Update::Usage(Usage {
            used,
            size: Some(size),
            assumed: false,
        })
    };
    let mut d = driver(&spec(Provider::Claude));
    let (ask, _) = d.receive(&json!({"type": "result", "is_error": false}));
    assert_eq!(ask[0]["request"]["subtype"], "get_context_usage");
    let answer = json!({"type": "control_response", "response": {"subtype": "success",
        "request_id": "context", "response": {"totalTokens": 40000, "maxTokens": 400000}}});
    assert_eq!(updates(&mut *d, answer), [usage(40000, 400000)]);

    let tokens = json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "t1",
        "tokenUsage": {"last": {"totalTokens": 5}, "total": {"totalTokens": 99}, "modelContextWindow": 10}}});
    assert_eq!(updates(&mut *codex(), tokens), [usage(5, 10)]);

    let used = json!({"method": "session/update", "params": {"update": {
        "sessionUpdate": "usage_update", "used": 3, "size": 9}}});
    assert_eq!(updates(&mut *agy(), used), [usage(3, 9)]);
}

#[test]
fn codex_that_cannot_start_says_so() {
    let mut d = driver(&spec(Provider::Codex));
    d.open();
    let failed = json!({"id": 1, "error": {"code": -1, "message": "없는 스레드"}});
    assert_eq!(
        updates(&mut *d, failed),
        [Update::Broken("없는 스레드".into())]
    );
}

#[test]
fn codex_steer_failure_does_not_end_the_turn_or_lose_the_message() {
    let done = json!({"method": "turn/completed", "params": {"threadId": "t1", "turn": {"status": "completed"}}});
    let failed = |id: &Value| json!({"id": id, "error": {"code": -1, "message": "덧붙일 수 없음"}});

    // 차례가 아직 돌면 끝난 뒤에 보낸다.
    let mut d = codex();
    let steer = d.prompt("추가 지시").remove(0);
    assert_eq!(steer["method"], "turn/steer");
    assert_eq!(d.receive(&failed(&steer["id"])), (vec![], vec![]));
    let (replies, updates) = d.receive(&done);
    assert_eq!(replies[0]["method"], "turn/start");
    assert_eq!(replies[0]["params"]["input"][0]["text"], "추가 지시");
    assert!(updates.is_empty(), "쉬는 중으로 바뀌지 않는다");

    // 그사이 차례가 끝났으면 바로 새 차례로 보낸다.
    let mut d = codex();
    let steer = d.prompt("추가 지시").remove(0);
    d.receive(&done);
    let (replies, _) = d.receive(&failed(&steer["id"]));
    assert_eq!(replies[0]["method"], "turn/start");
}

#[test]
fn broken_start_ends_the_process() {
    let (tx, rx) = mpsc::channel();
    let _session = Session::spawn(
        Command::new("/bin/sh").args([
            "-c",
            r#"echo '{"id":1,"error":{"message":"없음"}}'; sleep 60"#,
        ]),
        driver(&spec(Provider::Codex)),
        move |u| drop(tx.send(u)),
    )
    .unwrap();
    let mut record = Record::new(spec(Provider::Codex), "new:0".into());
    for _ in 0..2 {
        record.apply(next(&rx));
    }
    assert_eq!(record.state, State::Failed);
    assert_eq!(record.lines.len(), 2, "이유를 한 번만 적는다");
}

#[test]
fn close_ends_a_process_that_ignores_the_signal() {
    let (session, rx) =
        mock("trap '' TERM; echo '{\"type\":\"result\"}'; while :; do sleep 0.2; done");
    assert_eq!(next(&rx), Update::Idle);
    session.close();
    assert_eq!(next(&rx), Update::Exited(None));
}

#[test]
fn claude_reports_the_model_that_really_answered() {
    let mut d = driver(&spec(Provider::Claude));
    updates(
        &mut *d,
        json!({"type": "system", "subtype": "init", "session_id": "s1", "model": "claude-opus-5-6"}),
    );
    let answer = |model: &str| {
        json!({"type": "assistant", "parent_tool_use_id": null,
        "message": {"model": model, "content": [{"type": "text", "text": "안녕"}]}})
    };
    let text = Update::Text("안녕".into());
    let mut said = |model: &str| updates(&mut *d, answer(model));
    assert_eq!(
        said("claude-opus-5-6"),
        std::slice::from_ref(&text),
        "같으면 조용하다"
    );
    assert_eq!(
        said("claude-opus-5-5"),
        [Update::Model("claude-opus-5-5".into()), text.clone()]
    );
    assert_eq!(
        said("claude-opus-5-5"),
        std::slice::from_ref(&text),
        "한 번만 알린다"
    );
    assert_eq!(said("<synthetic>"), [text], "CLI가 만든 글은 모델이 아니다");
}

#[test]
fn conversation_is_kept_short() {
    let mut record = Record::new(spec(Provider::Claude), "new:0".into());
    record.lines = (0..500).map(|n| Line::Tool(n.to_string())).collect();
    record.lines.extend([Line::Tool("500".into())]);
    record.push(Line::Tool("501".into()));
    assert_eq!(record.lines.len(), 500);
    assert_eq!(record.lines[0], Line::Tool("2".into()));
}

#[test]
fn read_only_codex_reads_without_asking() {
    let reader = Spec {
        read_only: true,
        ..spec(Provider::Codex)
    };
    let start = driver(&reader).open().pop().unwrap();
    assert_eq!(start["params"]["sandbox"], "read-only");
    assert_eq!(start["params"]["approvalPolicy"], "never");
}

#[test]
fn codex_drops_its_sandbox_only_for_a_full_grant() {
    let opened = |grant, read_only| {
        let spec = Spec {
            grant,
            read_only,
            ..spec(Provider::Codex)
        };
        let start = driver(&spec).open().pop().unwrap();
        let word = |key: &str| start["params"][key].as_str().unwrap().to_owned();
        (word("approvalPolicy"), word("sandbox"))
    };
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    for grant in [Grant::Ask, Grant::Edits, Grant::Commands] {
        assert_eq!(opened(grant, false), pair("untrusted", "workspace-write"));
    }
    assert_eq!(
        opened(Grant::Full, false),
        pair("never", "danger-full-access")
    );
    assert_eq!(opened(Grant::Full, true), pair("never", "read-only"));
}

fn asked(ask: &Ask) -> Vec<(String, usize, bool)> {
    let Wants::Choose(questions) = &ask.wants else {
        panic!("물음이 아님: {ask:?}");
    };
    let each = questions.iter();
    each.map(|q| (q.text.clone(), q.options.len(), q.many))
        .collect()
}

#[test]
fn claude_questions_are_answered_by_their_text() {
    let mut d = driver(&spec(Provider::Claude));
    // 2.1.358이 실제로 보낸 모양
    let input = json!({"questions": [
        {"question": "과일은?", "header": "과일", "multiSelect": false,
         "options": [{"label": "사과", "description": "빨강"}, {"label": "배", "description": ""}]},
        {"question": "색은?", "header": "색", "multiSelect": true,
         "options": [{"label": "빨강", "description": ""}, {"label": "파랑", "description": ""}]}]});
    let request = |id: &str| {
        json!({"type": "control_request", "request_id": id, "request": {
            "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input}})
    };
    let ask = only_ask(updates(&mut *d, request("q1")));
    assert_eq!(
        asked(&ask),
        [("과일은?".into(), 2, false), ("색은?".into(), 2, true)]
    );
    assert!(!ask.harmless(jihwi_core::run::Auto::Commands, &std::env::temp_dir()));
    let answers = [vec!["귤".to_owned()], vec!["빨강".into(), "파랑".into()]];
    let sent = &d.reply("q1", &answers)[0]["response"]["response"];
    assert_eq!(sent["behavior"], "allow");
    assert_eq!(sent["updatedInput"]["questions"], input["questions"]);
    assert_eq!(
        sent["updatedInput"]["answers"],
        json!({"과일은?": "귤", "색은?": "빨강, 파랑"})
    );
    assert!(d.reply("q1", &answers).is_empty());
    only_ask(updates(&mut *d, request("q2")));
    let skipped = &d.answer("q2", false)[0]["response"]["response"];
    assert_eq!(skipped["behavior"], "deny");
    assert!(
        skipped["message"]
            .as_str()
            .unwrap()
            .contains("알맞게 정해서")
    );
}

/// 0.180.0이 실제로 보낸 모양. 답을 기다리지 않고 차례가 끝난다.
fn open_question() -> Value {
    json!({"method": "item/completed", "params": {"threadId": "t1", "item": {
        "type": "agentMessage", "id": "call_1", "text": "과일은?\n- 사과\n- 배", "delivery": "async",
        "questions": [{"title": "과일은?", "options": ["사과", "배"]}]}}})
}

fn turn(method: &str, id: &str, status: &str) -> Value {
    json!({"method": method, "params": {"threadId": "t1", "turn": {"id": id, "status": status}}})
}

#[test]
fn codex_is_not_idle_until_its_question_is_answered() {
    let mut d = codex();
    updates(&mut *d, turn("turn/started", "u1", "inProgress"));
    let seen = updates(&mut *d, open_question());
    let [Update::Text(_), Update::Ask(ask)] = &seen[..] else {
        panic!("{seen:?}");
    };
    assert_eq!(asked(ask), [("과일은?".into(), 2, false)]);
    assert!(updates(&mut *d, turn("turn/completed", "u1", "completed")).is_empty());
    let sent = &d.reply(&ask.id, &[vec!["배".into()]])[0];
    assert_eq!(sent["method"], "turn/start");
    assert_eq!(sent["params"]["input"][0]["text"], "과일은?\n→ 배");
    updates(&mut *d, turn("turn/started", "u2", "inProgress"));
    let done = updates(&mut *d, turn("turn/completed", "u2", "completed"));
    assert_eq!(done, [Update::Idle]);
}

#[test]
fn codex_question_can_be_skipped_stopped_or_talked_over() {
    let ask = |d: &mut dyn Driver| {
        updates(d, turn("turn/started", "u1", "inProgress"));
        updates(d, open_question());
    };
    let mut d = codex();
    ask(&mut *d);
    let sent = &d.answer("say:call_1", false)[0];
    assert_eq!(sent["method"], "turn/steer", "도는 차례에 덧붙인다");

    let mut d = codex();
    ask(&mut *d);
    updates(&mut *d, turn("turn/completed", "u1", "completed"));
    let stop = d.interrupt().remove(0);
    let refused = json!({"id": stop["id"], "error": {"message": "no active turn"}});
    assert_eq!(updates(&mut *d, refused), [Update::Idle]);

    let mut d = codex();
    ask(&mut *d);
    updates(&mut *d, turn("turn/completed", "u1", "completed"));
    assert_eq!(d.prompt("다른 말")[0]["method"], "turn/start");
    updates(&mut *d, turn("turn/started", "u2", "inProgress"));
    let done = updates(&mut *d, turn("turn/completed", "u2", "completed"));
    assert_eq!(done, [Update::Idle]);

    let mut record = Record::new(spec(Provider::Codex), "codex:t1".into());
    let mut d = codex();
    updates(&mut *d, turn("turn/started", "u1", "inProgress"));
    for update in updates(&mut *d, open_question()) {
        record.apply(update);
    }
    assert!(
        matches!(record.fact(), jihwi_core::model::Fact::Node { state, .. } if state == "waiting")
    );
    record.replied("say:call_1", &[vec!["사과".into()]]);
    assert!(record.asks.is_empty() && record.state == State::Working);
    assert_eq!(
        record.lines.last(),
        Some(&Line::You("과일은?\n→ 사과".into()))
    );
}

#[test]
fn codex_choice_request_is_answered_by_id() {
    let mut d = codex();
    let request = json!({"id": 7, "method": "item/tool/requestUserInput", "params": {
        "threadId": "t1", "turnId": "u1", "itemId": "i", "isBlocking": true, "questions": [
            {"id": "fruit", "header": "과일", "question": "과일은?",
             "options": [{"label": "사과", "description": "빨강"}]}]}});
    let ask = only_ask(updates(&mut *d, request));
    let sent = d.reply(&ask.id, &[vec!["사과".into()]]).remove(0);
    assert_eq!(
        sent,
        json!({"id": 7, "result": {"answers": {"fruit": {"answers": ["사과"]}}}})
    );
}
