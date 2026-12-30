//! 다른 에이전트가 워크플로우를 읽고, 고치자고 제안하고, 부르는 MCP 서버. 표준 입출력으로 한 줄에 하나씩
//! 주고받는다.
//!
//! 고친 것은 제안으로만 남긴다. 워크플로우의 명령 단계는 묻지 않고 실행되므로, 다른 에이전트가 바로
//! 저장하게 하면 사람이 보지 않은 명령이 돌 수 있다.

use std::{
    io::{BufRead, Write},
    path::Path,
};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{
    hook,
    workflow::{Library, guide, schema},
};

/// `initialize` 없이 요청마다 판을 적는 규격
const MODERN: &str = "2026-07-28";
/// `initialize`로 시작하는 규격. 앞이 최신이다.
const LEGACY: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const VERSION: &str = "io.modelcontextprotocol/protocolVersion";

pub fn serve(library: &Library, input: impl BufRead, mut output: impl Write) -> Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str(&line) {
            Ok(message) => handle(library, &message),
            Err(_) => Some(error(&Value::Null, -32700, "JSON이 아님")),
        };
        if let Some(answer) = answer {
            writeln!(output, "{answer}")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// 알림이면 답하지 않는다.
pub fn handle(library: &Library, message: &Value) -> Option<Value> {
    let id = message.get("id")?;
    let method = message["method"].as_str()?;
    let params = &message["params"];
    if let Some(version) = params["_meta"][VERSION].as_str()
        && version != MODERN
        && !LEGACY.contains(&version)
    {
        let mut answer = error(id, -32022, "Unsupported protocol version");
        answer["error"]["data"] = json!({"supported": [MODERN], "requested": version});
        return Some(answer);
    }
    let about = json!({"name": "jihwi", "version": env!("CARGO_PKG_VERSION")});
    let mut result = match method {
        "initialize" => {
            let wanted = params["protocolVersion"].as_str();
            let wanted = wanted.filter(|w| LEGACY.contains(w)).unwrap_or(LEGACY[0]);
            json!({"protocolVersion": wanted, "capabilities": {"tools": {}}, "serverInfo": about})
        }
        "server/discover" => json!({
            "supportedVersions": [MODERN], "capabilities": {"tools": {}},
            "ttlMs": 3_600_000, "cacheScope": "private",
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools(), "ttlMs": 3_600_000, "cacheScope": "private"}),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            if !tools().iter().any(|t| t["name"] == name) {
                return Some(error(id, -32602, &format!("없는 도구: {name}")));
            }
            let done = call(library, name, &params["arguments"]);
            let failed = done.is_err();
            let text = match done {
                Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_default(),
                Err(e) => format!("{e:#}"),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": failed})
        }
        _ => return Some(error(id, -32601, &format!("없는 메서드: {method}"))),
    };
    if method != "initialize" {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({"io.modelcontextprotocol/serverInfo": about});
    }
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn tools() -> Vec<Value> {
    let text = |about: &str| json!({"type": "string", "description": about});
    let tool = |name: &str, about: String, fields: Value, needed: &[&str], reads: bool| {
        json!({
            "name": name, "description": about,
            "inputSchema": {"type": "object", "properties": fields, "required": needed,
                "additionalProperties": false},
            "annotations": {"readOnlyHint": reads, "destructiveHint": false, "openWorldHint": false},
        })
    };
    let id = text("워크플로우 ID");
    vec![
        tool(
            "list_workflows",
            "Jihwi 앱의 워크플로우와 봇 목록을 읽는다.".into(),
            json!({}),
            &[],
            true,
        ),
        tool(
            "get_workflow",
            "워크플로우 하나를 읽는다. 고치기 전에 반드시 읽고, 받은 version을 propose_workflow에 그대로 넘긴다.".into(),
            json!({"id": id}),
            &["id"],
            true,
        ),
        tool(
            "propose_workflow",
            format!(
                "워크플로우를 새로 만들거나 고치자고 제안한다. 바로 바뀌지 않는다. 사용자가 Jihwi 앱(⌘R)에서 그래프로 보고 저장해야 적용된다. \
                 고칠 때는 get_workflow로 받은 workflow 전체를 고쳐 다시 보낸다.\n\n{}",
                guide()
            ),
            json!({
                "id": text("고칠 워크플로우의 ID. 새로 만들면 뺀다"),
                "version": {"type": "integer", "description": "고칠 때 get_workflow가 준 version"},
                "folder": text("새로 만들 때 일할 폴더의 절대 경로"),
                "workflow": schema(),
            }),
            &["workflow"],
            false,
        ),
        tool(
            "run_workflow",
            "켜진 워크플로우를 시작한다. 앱이 켜져 있어야 하고 구독 사용량을 쓴다. 받은 call로 run_status를 부른다.".into(),
            json!({"id": id, "input": text("시작할 때 넘길 글")}),
            &["id"],
            false,
        ),
        tool(
            "run_status",
            "run_workflow로 시작한 실행의 상태를 읽는다. waiting이면 사람이 앱에서 정해야 한다.".into(),
            json!({"call": text("run_workflow가 준 값")}),
            &["call"],
            true,
        ),
    ]
}

fn call(library: &Library, name: &str, given: &Value) -> Result<Value> {
    let text = |key: &str| given[key].as_str().filter(|t| !t.trim().is_empty());
    let (flows, _) = library.flows();
    let find = |id: &str| {
        let flow = flows.iter().find(|f| f.id == id);
        flow.with_context(|| format!("없는 워크플로우: {id}"))
    };
    match name {
        "list_workflows" => {
            let flows: Vec<Value> = flows
                .iter()
                .map(|f| {
                    let triggers: Vec<String> = f.triggers.iter().map(|t| t.describe()).collect();
                    json!({"id": f.id, "name": f.name, "about": f.about, "enabled": f.enabled,
                        "folder": f.folder, "version": f.version, "triggers": triggers})
                })
                .collect();
            let (bots, _) = library.bots();
            let bots = bots
                .iter()
                .map(|b| json!({"id": b.id, "name": b.name, "role": b.role}));
            Ok(json!({"workflows": flows, "bots": bots.collect::<Vec<_>>()}))
        }
        "get_workflow" => {
            let flow = find(text("id").context("id가 없음")?)?;
            Ok(
                json!({"id": flow.id, "version": flow.version, "folder": flow.folder,
                "enabled": flow.enabled, "workflow": flow.sheet()}),
            )
        }
        "propose_workflow" => {
            let version = given["version"]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok());
            let made = library.propose(
                text("id"),
                version,
                text("folder").map(Path::new),
                given["workflow"].clone(),
            )?;
            Ok(json!({"proposed": made, "applied": false,
                "next": "사용자에게 Jihwi 앱에서 ⌘R을 누르고 왼쪽 위의 제안을 열어 저장하라고 알리세요."}))
        }
        "run_workflow" => {
            let flow = find(text("id").context("id가 없음")?)?;
            ensure!(flow.enabled, "꺼져 있음. 사용자가 앱에서 켜야 함");
            let name = format!("mcp-{}", &hook::new_token()?[..16]).to_lowercase();
            library.call(&name, &flow.id, text("input").unwrap_or_default())?;
            Ok(json!({"call": name}))
        }
        "run_status" => {
            let name = text("call").context("call이 없음")?;
            match library.answer(name)? {
                Some(state) => Ok(state),
                None => Ok(json!({"state": "unknown",
                    "reason": "앱이 아직 가져가지 않음. 30초가 지나도 그대로면 앱이 꺼진 것"})),
            }
        }
        _ => bail!("없는 도구: {name}"),
    }
}
