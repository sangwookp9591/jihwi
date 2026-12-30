//! 앱이 꺼져도 세션이 남는지 실제 프로세스로 본다. CLI는 셸로 만든 가짜를 쓴다.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use jihwi_core::{
    host::{Back, Found, Hosts},
    session::{Agent, Grant, Provider, Spec, State, Update},
};

/// 지시를 받으면 1초 뒤에 답한다. `물어봐`가 들어 있으면 명령을 허락받아야 답한다.
const CLAUDE: &str = r#"#!/bin/sh
echo $$ > "$PWD/pid"
say() { printf '%s\n' "$1"; }
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      say '{"type":"system","subtype":"init","session_id":"s1","model":"m"}'
      case "$line" in
        *물어봐*) say '{"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"cargo test"}}}' ;;
        *) sleep 1
           say '{"type":"assistant","parent_tool_use_id":null,"message":{"model":"m","content":[{"type":"text","text":"다 했음"}]}}'
           say '{"type":"result","is_error":false}' ;;
      esac ;;
    *'"behavior":"allow"'*)
      say '{"type":"assistant","parent_tool_use_id":null,"message":{"model":"m","content":[{"type":"text","text":"허락받음"}]}}'
      say '{"type":"result","is_error":false}' ;;
  esac
done
"#;

struct Desk {
    folder: PathBuf,
    hosts: Hosts,
}

impl Desk {
    fn new(name: &str) -> Self {
        // 소켓 경로는 짧아야 한다.
        let folder = PathBuf::from(format!("/tmp/jihwi-{name}-{}", std::process::id()));
        fs::remove_dir_all(&folder).ok();
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::create_dir_all(folder.join("work")).unwrap();
        let claude = folder.join("bin/claude");
        fs::write(&claude, CLAUDE).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        let program = PathBuf::from(env!("CARGO_BIN_EXE_jihwi"));
        let mut hosts = Hosts::new(folder.join("h"), program).unwrap();
        hosts.path = Some(format!("{}:/usr/bin:/bin", folder.join("bin").display()));
        Self { folder, hosts }
    }

    fn start(&self, prompt: &str, grant: Grant) -> (Box<dyn Agent>, Receiver<Update>) {
        let (tx, rx) = channel();
        let spec = Spec {
            provider: Provider::Claude,
            model: None,
            effort: None,
            cwd: self.folder.join("work"),
            resume: None,
            prompt: prompt.into(),
            read_only: false,
            grant,
            wide: false,
        };
        let agent = self.hosts.start(&spec, move |u| drop(tx.send(u))).unwrap();
        (agent, rx)
    }

    fn attach(&self, id: &str) -> (Found, Receiver<Update>) {
        let (tx, rx) = channel();
        (self.hosts.attach(id, move |u| drop(tx.send(u))), rx)
    }

    fn cli_alive(&self) -> bool {
        let pid = fs::read_to_string(self.folder.join("work/pid")).unwrap();
        let sent = Command::new("/bin/kill").args(["-0", pid.trim()]).output();
        sent.unwrap().status.success()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.folder).ok();
    }
}

fn wait(rx: &Receiver<Update>, wanted: impl Fn(&Update) -> bool) -> Vec<Update> {
    let mut seen = Vec::new();
    loop {
        let update = rx.recv_timeout(Duration::from_secs(10)).expect("소식 없음");
        let found = wanted(&update);
        seen.push(update);
        if found {
            return seen;
        }
    }
}

fn until(what: &str, ready: impl Fn() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 떨어져 있는 동안의 일을 모두 더한 상태
fn now(back: Back) -> jihwi_core::session::Record {
    let mut record = back.base;
    back.missed.into_iter().for_each(|u| record.apply(u));
    record
}

/// 앱처럼 세션을 끝내지 않고 연결만 끊는다. 손잡이를 버려도 읽던 스레드는 남으므로 새로 붙어 밀어낸다.
#[test]
fn a_session_outlives_the_app_and_is_joined_again() {
    let desk = Desk::new("live");
    let (agent, rx) = desk.start("가", Grant::Ask);
    let id = agent.host().unwrap().to_owned();
    wait(&rx, |u| matches!(u, Update::Started { .. }));
    drop(agent);

    let (Found::Live(agent, back), again) = desk.attach(&id) else {
        panic!("붙지 못함");
    };
    assert_eq!(back.base.address, "claude:s1");
    let record = now(back);
    assert!(record.working(), "일이 끊기지 않았다");
    wait(&again, |u| *u == Update::Idle);
    agent.send("나");
    wait(&again, |u| *u == Update::Idle);

    agent.close();
    until("CLI가 남음", || agent.closed() && !desk.cli_alive());
    assert!(
        matches!(desk.attach(&id).0, Found::Gone),
        "끝낸 세션은 남지 않는다"
    );
}

#[test]
fn work_goes_on_while_the_app_is_away() {
    let desk = Desk::new("away");
    // 앱이 갑자기 꺼진 것처럼 다른 프로세스에서 띄우고 그 프로세스를 끝낸다.
    let spec = serde_json::json!({"provider": "claude", "model": null, "effort": null,
        "cwd": desk.folder.join("work"), "resume": null, "prompt": "물어봐", "read_only": false,
        "grant": serde_json::to_value(Grant::Commands).unwrap(), "wide": false});
    fs::write(desk.folder.join("h/x.json"), spec.to_string()).unwrap();
    let path = desk.hosts.path.clone().unwrap();
    let mut host = Command::new(env!("CARGO_BIN_EXE_jihwi"))
        .arg("host")
        .args([desk.folder.join("h").as_os_str(), "x".as_ref()])
        .env("PATH", path)
        .env("JIHWI_HOST_KEEP_MS", "700")
        .spawn()
        .unwrap();
    // 고른 권한 안의 명령은 앱이 없어도 허락하고, 일이 끝나 쉬면 프로세스를 거둔다.
    assert!(host.wait().unwrap().success());
    until("CLI가 남음", || !desk.cli_alive());
    let strays = desk.hosts.strays(&[]);
    assert_eq!(strays.len(), 1, "적어 두지 못한 세션도 찾는다");
    let Found::Ended(back) = desk.attach("x").0 else {
        panic!("남긴 상태가 없음");
    };
    let record = now(back);
    assert_eq!(record.state, State::Idle);
    assert_eq!(record.address, "claude:s1");
    let lines = format!("{:?}", record.lines);
    assert!(
        lines.contains("허락받음") && lines.contains("앱이 허용함"),
        "{lines}"
    );
}

#[test]
fn what_needs_a_person_waits_for_the_app() {
    let desk = Desk::new("asks");
    let (agent, rx) = desk.start("물어봐", Grant::Ask);
    let id = agent.host().unwrap().to_owned();
    wait(&rx, |u| matches!(u, Update::Ask(_)));
    drop(agent);
    let (Found::Live(agent, back), again) = desk.attach(&id) else {
        panic!("붙지 못함");
    };
    let record = now(back);
    assert_eq!(record.asks.len(), 1, "묻던 것이 그대로 남는다");
    agent.answer(&record.asks[0].id, true);
    let seen = wait(&again, |u| *u == Update::Idle);
    assert!(seen.contains(&Update::Text("허락받음".into())));
    agent.close();
    until("CLI가 남음", || agent.closed() && !desk.cli_alive());
}
