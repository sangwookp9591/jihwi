//! 세션이 실행한 명령을 세 CLI의 기록에서 읽는지 본다.

use jihwi_core::{
    ran::{End, Runs},
    session::Provider,
};
use serde_json::{Value, json};

fn read(provider: Provider, records: &[Value]) -> Runs {
    Runs::read(provider, records, false)
}

fn seen(runs: &Runs) -> Vec<(&str, &str, End, bool)> {
    let list = runs.list.iter();
    list.map(|r| (r.command.as_str(), r.output.as_str(), r.end, r.stale))
        .collect()
}

#[test]
fn claude_results_meet_their_commands() {
    let call = |id: &str, name: &str, input: Value| {
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": name, "input": input}]}})
    };
    let result = |id: &str, error: bool, content: Value| {
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": error, "content": content}]}})
    };
    let mut side = call("s", "Bash", json!({"command": "side"}));
    side["isSidechain"] = true.into();
    let records = [
        call("1", "Bash", json!({"command": "make test"})),
        call("2", "Bash", json!({"command": "false"})),
        call("1", "Bash", json!({"command": "make test"})),
        result("2", true, json!("Exit code 1")),
        result("1", false, json!([{"type": "text", "text": "ok"}])),
        side,
        call("3", "Edit", json!({"file_path": "a"})),
        result("3", false, json!("edited")),
        call("4", "Bash", json!({"command": "sleep 9"})),
    ];
    assert_eq!(
        seen(&read(Provider::Claude, &records)),
        [
            ("make test", "ok", End::Good, true),
            ("false", "Exit code 1", End::Bad, true),
            ("sleep 9", "", End::Unknown, false),
        ]
    );
}

#[test]
fn codex_skips_what_was_declined() {
    let item = |item: Value| json!({"payload": {"type": "item_completed", "item": item}});
    let command = |text: &str, status: &str, code: Value| {
        item(
            json!({"type": "CommandExecution", "command": ["/bin/zsh", "-lc", text],
            "status": status, "exit_code": code, "aggregated_output": "출력"}),
        )
    };
    let records = [
        command("ls", "completed", json!(0)),
        item(json!({"type": "FileChange"})),
        command("rm -r x", "declined", Value::Null),
        command("cargo test", "failed", json!(101)),
    ];
    assert_eq!(
        seen(&read(Provider::Codex, &records)),
        [
            ("ls", "출력", End::Good, true),
            ("cargo test", "출력", End::Bad, false)
        ]
    );
}

#[test]
fn agy_results_come_in_the_order_of_the_calls() {
    let result = |status: &str, code: Value, output: &str| {
        json!({"type": "GENERIC", "status": status, "exit_code": code,
            "content": format!("Created At: x\nCommand output:\n{output}\n")})
    };
    let records = [
        json!({"type": "PLANNER_RESPONSE", "tool_calls": [
            {"name": "read_file", "args": {"Path": "a"}},
            {"name": "run_command", "args": {"CommandLine": "\"echo \\\"hi\\\"\""}},
            {"name": "run_command", "args": {"CommandLine": "false"}}]}),
        result("DONE", Value::Null, "파일"),
        result("DONE", json!("0"), "hi"),
        result("ERROR", Value::Null, "거절"),
    ];
    let runs = read(Provider::Agy, &records);
    assert_eq!(runs.list[0].command, "echo \"hi\"");
    assert_eq!(
        (runs.list[0].output.as_str(), runs.list[0].end),
        ("hi", End::Good)
    );
    assert_eq!(
        (runs.list[1].output.as_str(), runs.list[1].end),
        ("거절", End::Bad)
    );
}

#[test]
fn what_is_shown_is_short_and_has_no_keys() {
    let records: Vec<Value> = (0..40)
        .flat_map(|n| {
            let id = n.to_string();
            let command = match n {
                3 => "git push origin main".to_owned(),
                _ => format!("step {n}"),
            };
            let output = format!("API_KEY=abc{n}\n{}\n끝 {n}", "가".repeat(9_000));
            [
                json!({"message": {"content": [{"type": "tool_use", "id": id, "name": "Bash",
                    "input": {"command": command}}]}}),
                json!({"message": {"content": [{"type": "tool_result", "tool_use_id": id,
                    "content": output}]}}),
            ]
        })
        .collect();
    let runs = read(Provider::Claude, &records);
    let shown = runs.shown();
    assert!(shown.chars().count() < 25_000);
    assert!(!shown.contains("abc39") && shown.contains("끝 39"));
    let at = |n: usize| shown.find(&format!("step {n}\n")).unwrap();
    assert!(at(38) < at(39), "실행한 차례대로 적는다");
    // 보여 주지 않는 앞의 명령도 앱이 훑는다.
    assert!(!shown.contains("push"));
    assert!(runs.sent_out().unwrap().ends_with(": git push origin main"));
    assert_eq!(Runs::default().sent_out(), None);
}
