//! 워크플로우 파일, 발동 조건, 웹훅, 실행 기록

use std::{
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use hmac::{Hmac, KeyInit, Mac};
use jiff::Zoned;
use jihwi_core::{
    cron::{self, Cron},
    hook::{self, Auth, Delivery, Hook, Hooks, Server},
    plan::Plan,
    run::{Auto, Journal, Merging, Run},
    session::{Ask, Wants},
    workflow::{
        Bot, Ending, Filter, Fire, Library, Trigger, Workflow, accept, cycle, example, followers,
        schema,
    },
};
use serde_json::{Value, json};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().canonicalize().unwrap();
        let path = path.join(format!("jihwi-flow-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn at(text: &str) -> Zoned {
    format!("{text}[Asia/Seoul]").parse().unwrap()
}

fn next(cron: &str, from: &str) -> String {
    let next = Cron::parse(cron).unwrap().next(&at(from)).unwrap();
    next.strftime("%Y-%m-%d %H:%M").to_string()
}

#[test]
fn cron_finds_the_next_time() {
    // 2026-12-30은 수요일이다.
    let now = "2026-12-30T09:00:00";
    assert_eq!(next("0 9 * * *", now), "2026-12-31 09:00", "지금은 뺀다");
    assert_eq!(next("0 9 * * 1", now), "2027-01-04 09:00");
    assert_eq!(next("*/30 0-7 * * *", now), "2026-12-31 00:00");
    assert_eq!(next("0 0 29 2 *", now), "2028-02-29 00:00");
    assert_eq!(next("0 0 1 * 5", now), "2027-01-01 00:00");
    assert_eq!(
        next("5 9 13 * 7", now),
        "2027-01-03 09:05",
        "둘 중 하나만 맞아도 된다"
    );
    for wrong in [
        "",
        "* * * *",
        "60 * * * *",
        "0 0 31 2 *",
        "*/0 * * * *",
        "9-3 * * * *",
    ] {
        assert!(Cron::parse(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn plain_words_become_cron_and_back() {
    for (words, cron, shown) in [
        ("매일 9:00", "0 9 * * *", "매일 오전 9:00"),
        ("평일 18:30", "30 18 * * 1-5", "평일 오후 6:30"),
        (
            "매주 월,수 0:05",
            "5 0 * * 1,3",
            "매주 월·수요일 오전 12:05",
        ),
        ("매월 1일 9:00", "0 9 1 * *", "매월 1일 오전 9:00"),
        ("30분마다", "*/30 * * * *", "30분마다"),
        ("매시", "0 * * * *", "매시 0분"),
    ] {
        assert_eq!(cron::from_words(words).as_deref(), Some(cron), "{words}");
        assert_eq!(Cron::describe(cron), shown);
        if words != "매시" {
            assert_eq!(cron::from_words(shown).as_deref(), Some(cron), "{shown}");
        }
    }
    for wrong in [
        "7분마다",
        "매주 9:00",
        "아무 때나",
        "매일 25:00",
        "매일 오후 13:00",
    ] {
        assert_eq!(cron::from_words(wrong), None, "{wrong}");
    }
    assert!(matches!(
        Trigger::from_words("release 끝나면"),
        Some(Trigger::After {
            ending: Ending::Any,
            ..
        })
    ));
    assert!(matches!(
        Trigger::from_words("웹훅 sentry"),
        Some(Trigger::Webhook {
            auth: Auth::Sentry,
            ..
        })
    ));
}

#[test]
fn a_workflow_survives_its_file_and_mistakes_are_named() {
    let folder = Folder::new("file");
    let library = Library::new(folder.0.clone());
    let made = example(folder.0.clone(), "cargo test");
    for bot in &made.bots {
        library.save_bot(bot).unwrap();
    }
    library.save(&made.flow).unwrap();
    let (flows, broken) = library.flows();
    assert_eq!(
        (flows.as_slice(), broken.len()),
        ([made.flow.clone()].as_slice(), 0)
    );
    assert_eq!(library.bots().0.len(), made.bots.len());

    std::fs::write(library.file("broken"), "name = 3").unwrap();
    let (flows, broken) = library.flows();
    assert_eq!((flows.len(), broken.len()), (1, 1), "나머지는 쓸 수 있다");

    let wrong = |change: fn(&mut Workflow)| {
        let mut flow = made.flow.clone();
        change(&mut flow);
        format!("{:#}", flow.check().unwrap_err())
    };
    assert!(wrong(|f| f.steps[5].when.as_mut().unwrap().is = "몰라".into()).contains("몰라"));
    assert!(wrong(|f| f.steps[0].after = vec!["qa".into()]).contains("앞에 없는"));
    assert!(wrong(|f| f.steps[1].key = "trace".into()).contains("겹침"));
    assert!(wrong(|f| f.id = "../x".into()).contains("ID"));

    let mut less = made.flow.clone();
    less.remove(5).unwrap();
    assert_eq!(
        less.steps[5].after,
        ["decide"],
        "뒤 단계는 그 앞을 기다린다"
    );
    assert!(less.clone().remove(0).is_ok());
}

#[test]
fn workflows_cannot_wait_for_each_other_forever() {
    let flow = |id: &str, after: &str| Workflow {
        id: id.into(),
        enabled: true,
        triggers: Trigger::from_words(&format!("{after} 성공하면"))
            .into_iter()
            .collect(),
        ..example("/tmp".into(), "").flow
    };
    let chain = [flow("b", "a"), flow("c", "b")];
    assert_eq!(cycle(&chain), None);
    assert_eq!(followers(&chain, "a", true).len(), 1);
    assert_eq!(followers(&chain, "a", false).len(), 0);
    let ring = [flow("a", "c"), flow("b", "a"), flow("c", "b")];
    assert_eq!(cycle(&ring).map(|c| c.len()), Some(3));

    let folder = Folder::new("ring");
    let library = Library::new(folder.0.clone());
    library.save(&ring[0]).unwrap();
    library.save(&ring[1]).unwrap();
    assert!(library.save(&ring[2]).is_err());
}

#[test]
fn calls_from_a_skill_are_taken_once() {
    let folder = Folder::new("inbox");
    let library = Library::new(folder.0.clone());
    let inbox = folder.0.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(
        inbox.join("call-1.json"),
        r#"{"workflow":"links","input":"봐줘"}"#,
    )
    .unwrap();
    std::fs::write(inbox.join("half.json"), r#"{"workf"#).unwrap();
    let (fires, broken) = library.take_inbox();
    assert_eq!(
        (fires.len(), broken.len()),
        (1, 0),
        "쓰는 중인 파일은 기다린다"
    );
    assert!(fires[0].external && fires[0].reply.as_deref() == Some("call-1"));
    assert_eq!(library.take_inbox().0, []);
    library
        .reply("call-1", &json!({"state": "running"}))
        .unwrap();
    assert!(folder.0.join("outbox/call-1.json").exists());
    assert!(library.reply("../x", &json!({})).is_err());
}

#[test]
fn secrets_stay_out_of_other_users_and_the_definition() {
    use std::os::unix::fs::PermissionsExt;
    let folder = Folder::new("secret");
    let library = Library::new(folder.0.clone());
    let flow = example(folder.0.clone(), "").flow;
    library.save(&flow).unwrap();
    library.set_secret(&flow.id, "비밀".into()).unwrap();
    let mode = std::fs::metadata(folder.0.join("hooks.json"))
        .unwrap()
        .permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
    assert!(
        !std::fs::read_to_string(library.file(&flow.id))
            .unwrap()
            .contains("비밀")
    );
    library.remove(&flow.id).unwrap();
    assert!(
        library.secrets().is_empty(),
        "지운 워크플로우의 비밀값도 지운다"
    );
}

fn sign(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let bytes = mac.finalize().into_bytes();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn send(port: u16, head: &str, body: &str) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "{head}\r\n\r\n{body}").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok();
    answer
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

#[test]
fn only_verified_requests_reach_the_app() {
    let hooks = Hooks::default();
    for (id, auth, secret) in [
        ("token", Auth::Token, "t0ken"),
        ("sentry", Auth::Sentry, "s3cret"),
        ("github", Auth::Github, "s3cret"),
        ("empty", Auth::Token, ""),
    ] {
        let secret = secret.into();
        hooks
            .write()
            .unwrap()
            .insert(id.into(), Hook { auth, secret });
    }
    let got: Arc<Mutex<Vec<Delivery>>> = Arc::default();
    let sink = got.clone();
    let server = Server::start(0, hooks, move |d| {
        sink.lock().unwrap().push(d);
        true
    })
    .unwrap();
    let port = server.port();
    let body = r#"{"data":{"event":{"issue_id":"7"}}}"#;
    let post = |id: &str, more: &str| {
        let length = body.len();
        send(
            port,
            &format!("POST /hook/{id} HTTP/1.1\r\nContent-Length: {length}\r\n{more}"),
            body,
        )
    };
    let good = sign("s3cret", body);
    assert_eq!(post("token", "Authorization: Bearer t0ken"), 202);
    assert_eq!(post("token", "X-Jihwi-Token: t0ken"), 202);
    assert_eq!(
        post(
            "sentry",
            &format!("Sentry-Hook-Signature: {good}\r\nSentry-Hook-Resource: event_alert")
        ),
        202
    );
    assert_eq!(
        post("github", &format!("X-Hub-Signature-256: sha256={good}")),
        202
    );
    assert_eq!(got.lock().unwrap().len(), 4);
    assert_eq!(got.lock().unwrap()[2].event, "event_alert");

    assert_eq!(post("token", "Authorization: Bearer t0kem"), 401);
    assert_eq!(post("token", "X-Nothing: 1"), 401);
    assert_eq!(
        post(
            "sentry",
            &format!("Sentry-Hook-Signature: {}", sign("other", body))
        ),
        401
    );
    assert_eq!(post("sentry", "Sentry-Hook-Signature: 한글"), 401);
    assert_eq!(
        post("empty", "Authorization: Bearer "),
        401,
        "비밀값이 없으면 받지 않는다"
    );
    assert_eq!(post("없음", "Authorization: Bearer t0ken"), 401);
    assert_eq!(
        post(
            "github",
            &format!("X-GitHub-Event: ping\r\nX-Hub-Signature-256: sha256={good}")
        ),
        200
    );
    assert_eq!(send(port, "GET /hook/token HTTP/1.1", ""), 405);
    assert_eq!(
        send(
            port,
            "POST /hook/token HTTP/1.1\r\nContent-Length: 9999999",
            ""
        ),
        413
    );
    let chunked = "POST /hook/token HTTP/1.1\r\nTransfer-Encoding: chunked\r\nX-Jihwi-Token: t0ken";
    assert_eq!(
        send(port, chunked, "4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n"),
        202
    );
    assert_eq!(send(port, chunked, "ffffffffffffffff\r\n"), 413);
    assert_eq!(got.lock().unwrap().len(), 5);
    drop(server);
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "놓으면 닫힌다"
    );
}

#[test]
fn an_alert_is_filtered_grouped_and_shortened() {
    let delivery = Delivery {
        workflow: "error-response".into(),
        id: None,
        event: "event_alert".into(),
        body: json!({"data": {"triggered_rule": "매우 중요", "event": {
            "title": "TypeError: x", "level": "error", "issue_id": 42,
            "exception": {"values": [{"type": "TypeError", "value": "x", "stacktrace": {"frames": [
                {"filename": "main.py", "lineno": 1, "function": "main"},
                {"filename": "pay.py", "lineno": 9, "function": "refund"}]}}]},
        }}}),
    };
    let filter = |path: &str, is: &str| Filter {
        path: path.into(),
        is: vec![is.into()],
    };
    assert!(hook::passes(
        &[
            filter("@event", "event_alert"),
            filter("data.event.level", "error")
        ],
        &delivery
    ));
    assert!(!hook::passes(
        &[filter("data.event.level", "warning")],
        &delivery
    ));
    assert!(!hook::passes(&[filter("data.no", "x")], &delivery));
    assert_eq!(
        hook::group("data.event.issue_id", &delivery).as_deref(),
        Some("42")
    );
    let text = hook::digest(&delivery);
    assert!(text.contains("규칙: 매우 중요") && text.contains("이슈: 42"));
    assert!(
        text.find("pay.py").unwrap() < text.find("main.py").unwrap(),
        "안쪽 호출이 먼저다"
    );
}

#[test]
fn only_edits_inside_the_folder_are_allowed_for_a_person() {
    let folder = Folder::new("inside");
    std::os::unix::fs::symlink("/tmp", folder.0.join("out")).unwrap();
    let ask = |wants: Wants, risk: Option<&str>| Ask {
        id: "1".into(),
        title: String::new(),
        detail: String::new(),
        risk: risk.map(Into::into),
        wants,
    };
    let edit =
        |file: &str| ask(Wants::Edit(vec![file.into()]), None).harmless(Auto::Edits, &folder.0);
    assert!(edit("src/new/a.rs"));
    assert!(edit(&folder.0.join("a.rs").display().to_string()));
    for outside in [
        "../a.rs",
        "/etc/hosts",
        "out/a",
        ".git/hooks/pre-commit",
        "a/../../b",
    ] {
        assert!(!edit(outside), "{outside}");
    }
    assert!(!ask(Wants::Edit(Vec::new()), None).harmless(Auto::Edits, &folder.0));
    assert!(!ask(Wants::Command, None).harmless(Auto::Edits, &folder.0));
    assert!(ask(Wants::Command, None).harmless(Auto::Commands, &folder.0));
    assert!(!ask(Wants::Command, Some("rm")).harmless(Auto::Commands, &folder.0));
    assert!(!ask(Wants::Other, None).harmless(Auto::Commands, &folder.0));
}

#[test]
fn the_check_a_person_chose_is_not_asked_again() {
    let folder = Folder::new("check");
    const CHECK: &str = "cargo fmt --check && cargo test --locked -p 'jihwi-core'";
    let fits = |command: &str| {
        let ask = Ask {
            id: "1".into(),
            title: String::new(),
            detail: command.into(),
            risk: jihwi_core::session::risk(command),
            wants: Wants::Command,
        };
        ask.is_check(CHECK, &folder.0)
    };
    assert!(fits(CHECK));
    assert!(fits(
        r#"/bin/zsh -lc "cargo test --locked -p jihwi-core 2>&1 | tail -n 20""#
    ));
    for other in [
        "cargo test",
        "cargo test --locked -p jihwi-core --config a",
        "X=1 cargo fmt --check",
        "cargo fmt --check > a",
        "cargo fmt --check; touch a",
    ] {
        assert!(!fits(other), "{other}");
    }
}

#[test]
fn a_reading_step_may_look_but_not_touch() {
    let folder = Folder::new("look");
    let reads = |command: &str| {
        let ask = Ask {
            id: "1".into(),
            title: String::new(),
            detail: command.into(),
            risk: jihwi_core::session::risk(command),
            wants: Wants::Command,
        };
        ask.only_reads(&folder.0)
    };
    for good in [
        "ls -la",
        "git log -n 10 --stat -p && ls -la",
        "git show HEAD~1 -- src/a.rs | head -50",
        "git diff HEAD~3..HEAD",
        "grep -rn \"initials\" . 2>/dev/null",
        "find . -name '*.py'",
        &format!("cat {}/a.py", folder.0.display()),
        // codex는 모든 명령을 셸로 감싸서 묻는다.
        r#"/bin/zsh -lc "sed -n '1,350p' src/audit.rs && sed -n '1,300p' tests/audit.rs""#,
        r#"/bin/zsh -lc "git status --short && rg --files -g 'AGENTS.md' -g '*audit.rs'""#,
        r#"/bin/zsh -lc 'rg -n "turns_check|doubts\(" src'"#,
        r#"/bin/zsh -lc "rg -n \"a|b\" src | head -5""#,
        "/bin/zsh -lc pwd",
        "rg -n 'a|b;c' src",
        "sed -n '1,5p;9,$p' a.rs",
        "ls -a && command -v cargo",
        "git status\nls",
    ] {
        assert!(reads(good), "{good}");
    }
    for bad in [
        "",
        "python3 a.py",
        "ls; curl example.com",
        "ls & touch a",
        "ls\ntouch a",
        "echo a > b",
        "cat $(touch a)",
        "cat `touch a`",
        "cat /etc/hosts",
        "cat ~/.ssh/id_ed25519",
        "cat ../secret",
        "cat .env",
        "grep -f/etc/hosts a",
        "grep --file=/etc/hosts a",
        "find . -exec touch a +",
        "find . -ex'e'c touch a +",
        "find . -ex\\ec touch a +",
        "find . -fprint a",
        "git log --output=a",
        "git -c core.pager=touch log",
        "git grep -Otouch a",
        "git checkout .",
        "rg --pre touch a",
        "X=1 ls",
        r#"/bin/zsh -lc "ls; touch a""#,
        r#"/bin/zsh -lc "cat /etc/hosts""#,
        r#"/bin/zsh -lc "echo \$(touch a)""#,
        r#"/bin/zsh -lc "ls" ; touch a"#,
        r#"/bin/zsh -lc "zsh -c 'touch a'""#,
        r#"/bin/zsh -ic "ls""#,
        "ls 2>&1a",
        "ls 2>/dev/null/../a",
        "ls |& touch a",
        "sed -i '' 's/a/b/' a",
        "sed -n '1w b' a",
        "command rm a",
        "command -v cargo -p rm",
        "sed -n '1,5p' -i a",
        "sed -n -e '1,5p' a",
        "ls 'a",
        "tail -f a",
    ] {
        assert!(!reads(bad), "{bad}");
    }
}

fn answer(command: &str) -> Value {
    let node = |key: &str, kind: &str, command: &str, after: &[&str]| {
        json!({"key": key, "title": key, "kind": kind, "bot": if kind == "agent" {"helper"} else {""},
            "task": "해", "command": command, "after": after, "choices": [], "check": "", "done": "",
            "duty": "t1-code", "topics": [], "debate": false, "read_only": false, "keep": false,
            "reviews": [], "when_step": "", "when_is": ""})
    };
    json!({"id": "links", "name": "링크 고치기", "about": "", "input": "",
        "steps": [node("fix", "agent", "", &[]), node("test", "command", command, &["fix"])],
        "triggers": [{"kind": "schedule", "cron": "0 9 * * 1", "workflow": "", "ending": "passed", "auth": "token", "key": ""}],
        "bots": [{"id": "helper", "name": "도우미", "role": "돕는다"}]})
}

#[test]
fn a_model_can_draw_a_flow_but_not_give_itself_power() {
    let folder = Path::new("/tmp");
    let made = accept(answer("cargo test"), None, folder, &[], &[]).unwrap();
    assert!(
        !made.flow.enabled && made.flow.merge == Merging::Person && made.flow.auto == Auto::Ask
    );
    assert_eq!((made.flow.version, made.bots.len()), (1, 1));
    let error = accept(answer("git push"), None, folder, &[], &[]).unwrap_err();
    assert!(error.to_string().contains("push"));
    let mut lonely = answer("cargo test");
    lonely["steps"][0]["keep"] = true.into();
    let lonely = accept(lonely, None, folder, &[], &[]).unwrap();
    assert!(!lonely.flow.steps[0].keep, "이어 쓸 앞 단계가 없음");

    let mut now = made.flow.clone();
    now.enabled = true;
    now.auto = Auto::Edits;
    now.triggers[0].flip();
    // 사람이 직접 넣은 명령은 고칠 때도 남는다.
    now.steps[1].command = "git push".into();
    let known = [Bot {
        id: "helper".into(),
        name: "내 봇".into(),
        ..Bot::default()
    }];
    let changed = accept(
        answer("git push"),
        Some(&now),
        folder,
        &[now.clone()],
        &known,
    )
    .unwrap();
    assert_eq!(
        (changed.flow.id.as_str(), changed.flow.version),
        ("links", 2)
    );
    assert!(
        changed.flow.enabled && !changed.flow.triggers[0].on(),
        "꺼 둔 발동은 꺼진 채로"
    );
    assert!(changed.bots.is_empty(), "있던 봇의 역할은 바꾸지 않는다");
    let other = accept(answer("true"), None, folder, &[made.flow], &known).unwrap();
    assert_eq!(other.flow.id, "links-2", "있던 것을 덮어쓰지 않는다");
}

#[test]
fn every_field_of_the_answer_is_required() {
    fn walk(value: &Value) {
        if value["type"] == "object" {
            let fields = value["properties"].as_object().unwrap();
            assert_eq!(value["required"].as_array().unwrap().len(), fields.len());
            assert_eq!(value["additionalProperties"], false);
            fields.values().for_each(walk);
        } else if value["type"] == "array" {
            walk(&value["items"]);
        }
    }
    walk(&schema());
}

#[test]
fn a_skill_explains_how_to_call_the_flow() {
    let skill = example("/tmp".into(), "").flow.skill();
    assert!(skill.starts_with("---\nname: jihwi-error-response\ndescription: \""));
    assert!(skill.contains(r#"{"workflow": "error-response", "input": "<입력>"}"#));
}

#[test]
fn history_numbers_marks_and_waiting_requests_survive() {
    let folder = Folder::new("log");
    let file = folder.0.join("runs.sqlite");
    let journal = Journal::open(&file).unwrap();
    let flow = example(folder.0.clone(), "").flow;
    let fire = Fire {
        workflow: flow.id.clone(),
        ..Fire::default()
    };
    for expected in 1..=2 {
        let number = journal.next_number(&flow.id).unwrap();
        assert_eq!(number, expected);
        let plan = Plan::from_flow("할 일".into(), Vec::new());
        let mut run = Run::new(format!("r{number}"), plan, folder.0.clone(), None);
        run.origin = Some(flow.origin(&fire, number));
        journal.save_flow(&run, number == 1, None).unwrap();
        journal.save_flow(&run, number == 1, Some(9)).unwrap();
    }
    let now = jiff::Timestamp::now().as_second();
    let list = journal.flow_entries(&flow.id, 10).unwrap();
    assert_eq!(list.iter().map(|e| e.number).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(
        journal.fired_today(&flow.id, now).unwrap(),
        1,
        "직접 시작한 것은 세지 않는다"
    );
    assert_eq!(journal.flow_run("r1").unwrap().unwrap().id, "r1");
    journal.forget_flow_run("r2").unwrap();
    assert_eq!(
        journal.next_number(&flow.id).unwrap(),
        3,
        "번호는 되풀이하지 않는다"
    );

    let id = journal.push_fire(&fire).unwrap();
    journal
        .set_mark("cron:error-response:0 9 * * *", 5)
        .unwrap();
    drop(journal);
    let journal = Journal::open(&file).unwrap();
    assert_eq!(journal.fires().unwrap(), [(id, fire)]);
    journal.drop_fire(id).unwrap();
    assert!(journal.fires().unwrap().is_empty());
    assert_eq!(
        journal.mark("cron:error-response:0 9 * * *").unwrap(),
        Some(5)
    );
    journal.forget_flow(&flow.id).unwrap();
    assert_eq!(journal.mark("cron:error-response:0 9 * * *").unwrap(), None);
    assert_eq!(journal.next_number(&flow.id).unwrap(), 1);
}

#[test]
fn a_picked_time_becomes_the_same_cron() {
    use jihwi_core::cron::Often;
    let same = [
        "0 9 * * *",
        "30 18 * * 1-5",
        "0 9 * * 1,3",
        "*/15 * * * *",
        "0 * * * *",
    ];
    for cron in same {
        assert_eq!(Often::read(cron).unwrap().cron(), cron);
    }
    for cron in [
        "0 9 1 * *",
        "0 9-17 * * *",
        "0,30 9 * * *",
        "7 * * * *",
        "틀림",
    ] {
        assert_eq!(Often::read(cron), None, "{cron}");
    }
    assert_eq!(Often::read("0 9 * * 7"), Often::read("0 9 * * 0"));
    assert_eq!(Often::default().cron(), "0 9 * * *");
}
