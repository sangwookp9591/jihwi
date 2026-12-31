//! 그래프를 직접 고치는 일과 밖의 에이전트가 MCP로 보내는 제안

use std::path::PathBuf;

use jihwi_core::{
    edit::Field,
    mcp,
    plan::Kind,
    workflow::{Bot, Library, Workflow, example},
};
use serde_json::{Value, json};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().canonicalize().unwrap();
        let path = path.join(format!("jihwi-edit-{}-{name}", std::process::id()));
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

fn keys(flow: &Workflow) -> Vec<&str> {
    flow.steps.iter().map(|n| n.key.as_str()).collect()
}

fn flow() -> Workflow {
    let mut flow = Workflow::blank("check", "/tmp".into());
    flow.add(None, Kind::Agent, "고장을 찾아").unwrap();
    flow.add(Some(0), Kind::Agent, "$ cargo test").unwrap();
    flow.add(Some(1), Kind::Agent, "? 배포할까요").unwrap();
    flow
}

#[test]
fn steps_are_added_linked_and_kept_in_order() {
    let mut flow = flow();
    // 고른 종류의 표시를 또 적어도 한 번만 뗀다.
    let mut chosen = flow.clone();
    let at = chosen.add(None, Kind::Command, "$ ls").unwrap();
    assert_eq!(chosen.steps[at].command, "ls");
    let at = chosen.add(None, Kind::Approval, "끝낼까요").unwrap();
    assert_eq!(chosen.steps[at].kind, Kind::Approval);
    let kinds: Vec<Kind> = flow.steps.iter().map(|n| n.kind).collect();
    assert_eq!(kinds, [Kind::Agent, Kind::Command, Kind::Approval]);
    assert_eq!(flow.steps[1].command, "cargo test");
    let late = flow.add(None, Kind::Agent, "기록을 읽어").unwrap();
    assert_eq!((late, keys(&flow)[3]), (3, "step-4"));
    assert!(flow.link(3, 0).unwrap());
    assert_eq!(keys(&flow), ["step-4", "step-1", "step-2", "step-3"]);
    flow.check().unwrap();
    let before = flow.clone();
    let why = flow.link(3, 0).unwrap_err().to_string();
    assert!(why.contains("서로를 기다리게"), "{why}");
    assert_eq!(flow, before, "실패하면 그대로 둔다");
    assert!(!flow.link(0, 1).unwrap(), "이은 것을 다시 이으면 끊는다");
    assert!(
        flow.steps
            .iter()
            .all(|n| n.key != "step-1" || n.after.is_empty())
    );
}

#[test]
fn a_condition_follows_its_words_and_leaves_with_its_link() {
    let mut flow = flow();
    assert!(flow.turn(1, Field::When, &[]).is_err(), "고를 말이 없다");
    flow.write(0, Field::Choices, "복구, 두기").unwrap();
    flow.turn(1, Field::When, &[]).unwrap();
    assert_eq!(flow.steps[1].when.as_ref().unwrap().is, "복구");
    flow.write(0, Field::Choices, "고침, 두기").unwrap();
    assert_eq!(flow.steps[1].when.as_ref().unwrap().is, "고침");
    assert!(
        flow.write(0, Field::Choices, "").is_err(),
        "조건이 쓰는 말은 지울 수 없다"
    );
    flow.link(0, 1).unwrap();
    assert_eq!(flow.steps[1].when, None);
}

#[test]
fn turning_a_field_never_runs_the_instructions() {
    let mut flow = flow();
    flow.turn(0, Field::Kind, &[]).unwrap();
    assert_eq!(flow.steps[0].kind, Kind::Command);
    assert_eq!(
        flow.steps[0].command, "true",
        "지침을 명령으로 옮기지 않는다"
    );
    let bots = [Bot {
        id: "judge".into(),
        name: "판정".into(),
        role: "판단".into(),
        ..Bot::default()
    }];
    flow.turn(0, Field::Kind, &bots).unwrap();
    flow.turn(0, Field::Kind, &bots).unwrap();
    assert_eq!(flow.steps[0].kind, Kind::Agent);
    flow.turn(0, Field::Bot, &bots).unwrap();
    assert_eq!(flow.shown(0, Field::Bot, &bots), "판정");
    flow.turn(0, Field::Bot, &bots).unwrap();
    assert_eq!(flow.steps[0].bot, None);
    assert!(flow.write(0, Field::Title, "").is_err());
}

fn ask(library: &Library, name: &str, given: Value) -> (bool, Value) {
    let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": given}});
    let answer = mcp::handle(library, &message).unwrap();
    let result = &answer["result"];
    let text = result["content"][0]["text"].as_str().unwrap();
    let value = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
    (result["isError"] == false, value)
}

#[test]
fn both_generations_of_clients_are_answered() {
    let folder = Folder::new("wire");
    let library = Library::new(folder.0.clone());
    let version = "io.modelcontextprotocol/protocolVersion";
    let lines = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "server/discover",
            "params": {"_meta": {version: "2026-07-28"}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list",
            "params": {"_meta": {version: "1900-01-01"}}}),
        json!({"jsonrpc": "2.0", "id": "네", "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "resources/list"}),
    ];
    let input = lines.map(|l| l.to_string()).join("\n") + "\n깨진 줄\n";
    let mut output = Vec::new();
    mcp::serve(&library, input.as_bytes(), &mut output).unwrap();
    let text = String::from_utf8(output).unwrap();
    let answers: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(answers.len(), 6, "알림에는 답하지 않는다");
    assert_eq!(answers[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(answers[1]["result"]["supportedVersions"][0], "2026-07-28");
    assert_eq!(answers[2]["error"]["code"], -32022);
    assert_eq!(answers[2]["error"]["data"]["requested"], "1900-01-01");
    assert_eq!(answers[3]["id"], "네");
    assert_eq!(answers[3]["result"]["tools"].as_array().unwrap().len(), 5);
    assert_eq!(answers[4]["error"]["code"], -32601);
    assert_eq!(answers[5]["error"]["code"], -32700);
}

#[test]
fn an_agent_can_only_propose_a_change() {
    let folder = Folder::new("propose");
    let library = Library::new(folder.0.clone());
    let made = example(folder.0.clone(), "true");
    made.bots.iter().for_each(|b| library.save_bot(b).unwrap());
    library.save(&made.flow).unwrap();
    let id = made.flow.id.as_str();
    let (_, read) = ask(&library, "get_workflow", json!({"id": id}));
    let mut sheet = read["workflow"].clone();
    sheet["name"] = json!("새 이름");
    let given = json!({"id": id, "version": read["version"], "workflow": sheet});
    let (ok, said) = ask(&library, "propose_workflow", given.clone());
    assert!(ok, "{said}");
    assert_eq!(
        library.flows().0[0].name,
        made.flow.name,
        "바로 바뀌지 않는다"
    );
    let (offers, broken) = library.proposals();
    assert_eq!((offers.len(), broken.len()), (1, 0));
    let offered = &offers[0].1.flow;
    assert_eq!(offered.name, "새 이름");
    assert_eq!(
        offered.steps, made.flow.steps,
        "고치지 않은 단계는 그대로다"
    );
    assert_eq!(offered.triggers, made.flow.triggers);

    let mut bad = given.clone();
    bad["workflow"]["steps"][0]["kind"] = json!("command");
    bad["workflow"]["steps"][0]["command"] = json!("git push --force");
    let (ok, said) = ask(&library, "propose_workflow", bad);
    assert!(!ok, "{said}");

    let mut newer = made.flow.clone();
    newer.version += 1;
    library.save(&newer).unwrap();
    let (offers, broken) = library.proposals();
    assert_eq!(
        (offers.len(), broken.len()),
        (0, 1),
        "낡은 제안은 쓰지 않는다"
    );
    let (ok, said) = ask(&library, "propose_workflow", given);
    assert!(!ok && said.to_string().contains("그사이"), "{said}");
}

#[test]
fn an_agent_can_start_only_what_a_person_turned_on() {
    let folder = Folder::new("call");
    let library = Library::new(folder.0.clone());
    let mut flow = flow();
    flow.folder = folder.0.clone();
    library.save(&flow).unwrap();
    let (ok, said) = ask(&library, "run_workflow", json!({"id": "check"}));
    assert!(!ok, "{said}");
    flow.enabled = true;
    library.save(&flow).unwrap();
    let (ok, said) = ask(
        &library,
        "run_workflow",
        json!({"id": "check", "input": "해"}),
    );
    assert!(ok, "{said}");
    let call = said["call"].as_str().unwrap();
    assert_eq!(library.take_inbox().0.len(), 1);
    let (ok, said) = ask(&library, "run_status", json!({"call": call}));
    assert!(ok && said["state"] == "unknown", "{said}");
    let (ok, _) = ask(&library, "run_status", json!({"call": "../../x"}));
    assert!(!ok, "폴더 밖은 읽지 않는다");
}

#[test]
fn a_value_is_picked_from_what_is_shown() {
    let mut flow = flow();
    let bots = [Bot {
        id: "judge".into(),
        name: "판정".into(),
        role: "판단".into(),
        ..Bot::default()
    }];
    assert_eq!(
        flow.options(0, Field::Bot, &bots),
        (vec!["없음".to_owned(), "판정".to_owned()], Some(0))
    );
    flow.choose(0, Field::Bot, 1, &bots).unwrap();
    assert_eq!(flow.steps[0].bot.as_deref(), Some("judge"));
    assert_eq!(flow.options(0, Field::Bot, &bots).1, Some(1));
    // 없어진 봇을 가리키면 고른 것이 없다.
    assert_eq!(flow.options(0, Field::Bot, &[]).1, None);
    assert!(flow.choose(0, Field::Bot, 2, &bots).is_err());
    assert!(flow.choose(0, Field::Title, 0, &bots).is_err());
    assert!(
        flow.choose(0, Field::Keep, 1, &bots).is_err(),
        "앞 단계가 없으면 이어 쓸 대화가 없다"
    );
    assert_eq!(flow.options(1, Field::When, &[]).0, ["항상"]);
}
