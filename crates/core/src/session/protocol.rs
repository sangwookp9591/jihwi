//! CLI별 실행 규격. 입출력 없이 메시지만 바꾸므로 기록한 메시지로 테스트할 수 있다.
//!
//! - claude: `stream-json`과 control 메시지 (Claude Code 2.1.358에서 확인)
//! - codex: `app-server`의 JSON-RPC (0.180.0)
//! - agy: Agent Client Protocol 1 (1.6.4)

use std::collections::HashMap;

use serde_json::{Value, json};

use super::{Ask, Provider, Spec, Update, Wants, risk};
use crate::{provider::text, transcript::Usage};

type Step = (Vec<Value>, Vec<Update>);

pub trait Driver: Send {
    fn open(&mut self) -> Vec<Value>;
    fn receive(&mut self, message: &Value) -> Step;
    fn prompt(&mut self, prompt: &str) -> Vec<Value>;
    fn answer(&mut self, ask: &str, allow: bool) -> Vec<Value>;
    fn interrupt(&mut self) -> Vec<Value>;
}

pub fn driver(spec: &Spec) -> Box<dyn Driver> {
    let spec = spec.clone();
    match spec.provider {
        Provider::Claude => Box::new(Claude {
            spec,
            asks: HashMap::new(),
            interrupts: 0,
            model: None,
        }),
        Provider::Codex => Box::new(Codex {
            spec,
            thread: None,
            turn: None,
            asks: HashMap::new(),
            changes: HashMap::new(),
            sent: HashMap::new(),
            held: Vec::new(),
            next: TURN,
        }),
        Provider::Agy => Box::new(Agy {
            spec,
            session: None,
            asks: HashMap::new(),
            turns: 0,
            next: PROMPT,
            message: None,
        }),
    }
}

/// 화면에 다 보여줄 수 없는 긴 입력을 자른다. 잘렸다는 것이 보여야 한다.
fn clip(text: &str) -> String {
    const LIMIT: usize = 1500;
    match text.char_indices().nth(LIMIT) {
        Some((end, _)) => format!(
            "{}\n… ({}자 더 있음)",
            &text[..end],
            text[end..].chars().count()
        ),
        None => text.to_owned(),
    }
}

fn client_info() -> Value {
    json!({"name": "jihwi", "title": "Jihwi", "version": env!("CARGO_PKG_VERSION")})
}

fn id_text(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

const CONTEXT: &str = "context";

fn usage_update(used: &Value, size: &Value) -> Option<Update> {
    Some(Update::Usage(Usage {
        used: used.as_u64()?,
        size: size.as_u64(),
        assumed: false,
    }))
}

struct Claude {
    spec: Spec,
    /// 요청 ID와 도구에 넘길 입력
    asks: HashMap<String, Value>,
    interrupts: u32,
    /// 마지막으로 답한 모델
    model: Option<String>,
}

impl Driver for Claude {
    fn open(&mut self) -> Vec<Value> {
        let mut messages = vec![json!({
            "type": "control_request",
            "request_id": "init",
            "request": {"subtype": "initialize"},
        })];
        messages.extend(self.prompt(&self.spec.prompt.clone()));
        messages
    }

    fn receive(&mut self, m: &Value) -> Step {
        let mut replies = Vec::new();
        let mut updates = Vec::new();
        match m["type"].as_str().unwrap_or_default() {
            "system" if m["subtype"] == "init" => {
                self.model = text(m, "model");
                if let Some(id) = text(m, "session_id") {
                    updates.push(Update::Started {
                        address: format!("claude:{id}"),
                        model: self.model.clone(),
                    });
                }
                updates.push(Update::Working);
            }
            // 하위 에이전트의 말은 그 세션의 것이므로 섞지 않는다.
            "assistant" if m["parent_tool_use_id"].is_null() => {
                // CLI가 스스로 만든 안내에는 `<synthetic>`이 적힌다.
                let model = text(&m["message"], "model").filter(|m| !m.starts_with('<'));
                if model.is_some() && model != self.model {
                    updates.extend(model.clone().map(Update::Model));
                    self.model = model;
                }
                for part in m["message"]["content"].as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("text") => updates.extend(text(part, "text").map(Update::Text)),
                        Some("tool_use") => {
                            let name = text(part, "name").unwrap_or_default();
                            updates.push(Update::Tool(claude_tool(&name, &part["input"]).0));
                        }
                        _ => {}
                    }
                }
            }
            "control_request" => {
                let id = text(m, "request_id").unwrap_or_default();
                let request = &m["request"];
                if request["subtype"] == "can_use_tool" {
                    let name = text(request, "tool_name").unwrap_or_default();
                    let (_, detail, risk) = claude_tool(&name, &request["input"]);
                    self.asks.insert(id.clone(), request["input"].clone());
                    let input = &request["input"];
                    let wants = match name.as_str() {
                        "Bash" => Wants::Command,
                        "Read" => text(input, "file_path").map_or(Wants::Other, Wants::Read),
                        "Edit" | "Write" | "MultiEdit" => {
                            Wants::Edit(text(input, "file_path").into_iter().collect())
                        }
                        "NotebookEdit" => {
                            Wants::Edit(text(input, "notebook_path").into_iter().collect())
                        }
                        _ => Wants::Other,
                    };
                    updates.push(Update::Ask(Ask {
                        id,
                        title: text(request, "display_name").unwrap_or(name),
                        detail,
                        risk,
                        wants,
                    }));
                } else {
                    replies.push(json!({"type": "control_response", "response": {
                        "subtype": "error", "request_id": id, "error": "지원하지 않는 요청"}}));
                }
            }
            "control_cancel_request" => {
                if let Some(id) = text(m, "request_id") {
                    self.asks.remove(&id);
                    updates.push(Update::Settled(id));
                }
            }
            "control_response" if m["response"]["request_id"] == CONTEXT => {
                let usage = &m["response"]["response"];
                updates.extend(usage_update(&usage["totalTokens"], &usage["maxTokens"]));
            }
            "control_response" if m["response"]["subtype"] == "error" => {
                updates.push(Update::Error(
                    text(&m["response"], "error").unwrap_or_default(),
                ));
            }
            "result" => {
                self.asks.clear();
                if m["is_error"] == true && self.interrupts == 0 {
                    let reason = text(m, "result")
                        .or_else(|| text(m, "subtype"))
                        .unwrap_or_default();
                    updates.push(Update::Error(reason));
                }
                self.interrupts = 0;
                updates.push(Update::Idle);
                // `summary`는 토큰을 세는 요청을 따로 보내지 않는다.
                replies.push(json!({
                    "type": "control_request",
                    "request_id": CONTEXT,
                    "request": {"subtype": "get_context_usage", "detail": "summary"},
                }));
            }
            _ => {}
        }
        (replies, updates)
    }

    fn prompt(&mut self, prompt: &str) -> Vec<Value> {
        vec![json!({"type": "user", "message": {"role": "user", "content": prompt}})]
    }

    fn answer(&mut self, ask: &str, allow: bool) -> Vec<Value> {
        let Some(input) = self.asks.remove(ask) else {
            return Vec::new();
        };
        let decision = if allow {
            json!({"behavior": "allow", "updatedInput": input})
        } else {
            json!({"behavior": "deny", "message": "사용자가 거부함"})
        };
        vec![json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": ask, "response": decision}})]
    }

    fn interrupt(&mut self) -> Vec<Value> {
        self.interrupts += 1;
        vec![json!({
            "type": "control_request",
            "request_id": format!("interrupt-{}", self.interrupts),
            "request": {"subtype": "interrupt"},
        })]
    }
}

/// 한 줄 요약, 승인할 때 보여줄 전체 내용, 위험한 낱말
pub(crate) fn claude_tool(name: &str, input: &Value) -> (String, String, Option<String>) {
    if let Some(command) = text(input, "command") {
        return (command.clone(), clip(&command), risk(&command));
    }
    let target = ["file_path", "path", "url", "pattern", "description"]
        .iter()
        .find_map(|key| text(input, key))
        .unwrap_or_default();
    let detail = serde_json::to_string_pretty(input).unwrap_or_default();
    (format!("{name} {target}"), clip(&detail), risk(name))
}

const THREAD: u64 = 1;
const TURN: u64 = 2;

struct Codex {
    spec: Spec,
    thread: Option<String>,
    turn: Option<String>,
    /// 요청 ID 원본과 method, params
    asks: HashMap<String, (Value, String, Value)>,
    /// 파일 변경 승인 요청에는 내용이 없어 앞서 온 항목을 기억한다.
    /// 바꿀 내용과 파일
    changes: HashMap<String, (String, Vec<String>)>,
    /// 답을 기다리는 요청
    sent: HashMap<u64, Sent>,
    /// 도는 차례에 덧붙이지 못해 끝난 뒤에 보낼 말
    held: Vec<String>,
    next: u64,
}

enum Sent {
    Turn,
    Steer(String),
    Interrupt,
}

/// ACP의 도구 요청이 고치려는 파일. 하나라도 어디인지 모르면 없다고 본다.
fn edited(call: &Value) -> Option<Vec<String>> {
    let places = call["locations"]
        .as_array()
        .filter(|_| call["kind"] == "edit")?;
    places.iter().map(|p| text(p, "path")).collect()
}

impl Driver for Codex {
    fn open(&mut self) -> Vec<Value> {
        let (approval, sandbox) = match self.spec.read_only {
            true => ("never", "read-only"),
            false if self.spec.unchecked() => ("never", "danger-full-access"),
            // 문서는 `untrusted`를 폐지했다고 하지만 app-server 0.180.0은 받는다.
            // `on-request`는 물을지를 모델이 정해서 묻지 않고 넘어가기도 한다.
            false => ("untrusted", "workspace-write"),
        };
        let mut params = json!({
            "cwd": self.spec.cwd,
            "approvalPolicy": approval,
            "sandbox": sandbox,
        });
        if let Some(model) = &self.spec.model {
            params["model"] = json!(model);
        }
        let method = match &self.spec.resume {
            Some(id) => {
                params["threadId"] = json!(id);
                params["excludeTurns"] = json!(true);
                "thread/resume"
            }
            None => "thread/start",
        };
        vec![
            json!({"id": 0, "method": "initialize", "params": {"clientInfo": client_info()}}),
            json!({"method": "initialized"}),
            json!({"id": THREAD, "method": method, "params": params}),
        ]
    }

    fn receive(&mut self, m: &Value) -> Step {
        let mut replies = Vec::new();
        let mut updates = Vec::new();
        let params = &m["params"];
        let Some(method) = m["method"].as_str() else {
            let sent = m["id"].as_u64().and_then(|id| self.sent.remove(&id));
            if let Some(error) = text(&m["error"], "message") {
                match sent {
                    Some(Sent::Turn) => updates.extend([Update::Error(error), Update::Idle]),
                    // 요청만 실패했고 하던 차례는 그대로 돈다.
                    Some(Sent::Interrupt) => updates.push(Update::Error(error)),
                    Some(Sent::Steer(text)) if self.turn.is_some() => self.held.push(text),
                    Some(Sent::Steer(text)) => replies = self.prompt(&text),
                    None => updates.push(Update::Broken(error)),
                }
            } else if m["id"] == THREAD
                && let Some(id) = text(&m["result"]["thread"], "id")
            {
                updates.push(Update::Started {
                    address: format!("codex:{id}"),
                    model: text(&m["result"], "model"),
                });
                self.thread = Some(id);
                replies = self.prompt(&self.spec.prompt.clone());
            }
            return (replies, updates);
        };
        // 하위 에이전트의 스레드도 같은 연결로 온다.
        let ours =
            params["threadId"].is_null() || params["threadId"].as_str() == self.thread.as_deref();
        if let Some(id) = m.get("id") {
            let key = id_text(id);
            let item = params["itemId"].as_str().unwrap_or_default();
            let reason = text(params, "reason");
            let ask = match method {
                "item/commandExecution/requestApproval" => {
                    let command = text(params, "command").or(reason).unwrap_or_default();
                    Some(("명령 실행", clip(&command), risk(&command), Wants::Command))
                }
                "item/fileChange/requestApproval" => {
                    let (change, files) = match self.changes.get(item).cloned() {
                        Some((change, files)) => (Some(change), files),
                        None => (reason, Vec::new()),
                    };
                    // 폴더 밖에 쓸 권한까지 달라는 요청은 사람이 정한다.
                    let wants = if params["grantRoot"].is_null() {
                        Wants::Edit(files)
                    } else {
                        Wants::Other
                    };
                    Some(("파일 변경", change.unwrap_or_default(), None, wants))
                }
                "item/permissions/requestApproval" => {
                    let wanted = serde_json::to_string_pretty(&params["permissions"]);
                    Some((
                        "권한 추가",
                        clip(&wanted.unwrap_or_default()),
                        None,
                        Wants::Other,
                    ))
                }
                _ => None,
            };
            match ask {
                Some((title, detail, risk, wants)) => {
                    self.asks
                        .insert(key.clone(), (id.clone(), method.to_owned(), params.clone()));
                    updates.push(Update::Ask(Ask {
                        id: key,
                        title: title.into(),
                        detail,
                        risk,
                        wants,
                    }));
                }
                None => replies.push(json!({"id": id, "error": {
                    "code": -32601, "message": "지원하지 않는 요청"}})),
            }
            return (replies, updates);
        }
        match method {
            "serverRequest/resolved" => {
                let key = id_text(&params["requestId"]);
                self.asks.remove(&key);
                updates.push(Update::Settled(key));
            }
            _ if !ours => {}
            "turn/started" => {
                self.turn = text(&params["turn"], "id");
                updates.push(Update::Working);
            }
            "item/started" => {
                let item = &params["item"];
                match item["type"].as_str() {
                    Some("commandExecution") => {
                        updates.extend(text(item, "command").map(Update::Tool));
                    }
                    Some("fileChange") => {
                        let mut paths = Vec::new();
                        let mut detail = String::new();
                        for change in item["changes"].as_array().into_iter().flatten() {
                            let path = text(change, "path").unwrap_or_default();
                            let diff = text(change, "diff").unwrap_or_default();
                            detail += &format!("{path}\n{diff}\n");
                            paths.push(path);
                        }
                        if let Some(id) = text(item, "id") {
                            self.changes.insert(id, (clip(&detail), paths.clone()));
                        }
                        updates.push(Update::Tool(format!("파일 변경 {}", paths.join(", "))));
                    }
                    _ => {}
                }
            }
            "item/completed" if params["item"]["type"] == "agentMessage" => {
                updates.extend(text(&params["item"], "text").map(Update::Text));
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"];
                updates.extend(usage_update(
                    &usage["last"]["totalTokens"],
                    &usage["modelContextWindow"],
                ));
            }
            "model/rerouted" => {
                let to = text(params, "toModel").unwrap_or_default();
                updates.push(Update::Error(format!("다른 모델이 응답함: {to}")));
                updates.push(Update::Model(to));
            }
            "error" => updates.extend(text(&params["error"], "message").map(Update::Error)),
            "turn/completed" => {
                self.turn = None;
                self.asks.clear();
                if params["turn"]["status"] == "failed" {
                    let error = text(&params["turn"]["error"], "message");
                    updates.push(Update::Error(error.unwrap_or_else(|| "실패함".into())));
                }
                let held = std::mem::take(&mut self.held).join("\n\n");
                if held.is_empty() {
                    updates.push(Update::Idle);
                } else if params["turn"]["status"] == "interrupted" {
                    updates.push(Update::Error(format!("멈춰서 보내지 않은 말: {held}")));
                    updates.push(Update::Idle);
                } else {
                    replies = self.prompt(&held);
                }
            }
            _ => {}
        }
        (replies, updates)
    }

    fn prompt(&mut self, prompt: &str) -> Vec<Value> {
        let Some(thread) = &self.thread else {
            return Vec::new();
        };
        let id = self.next;
        self.next += 1;
        let mut params = json!({
            "threadId": thread,
            "input": [{"type": "text", "text": prompt}],
        });
        if let Some(effort) = &self.spec.effort {
            params["effort"] = json!(effort);
        }
        // 도는 중에 보낸 말은 새 차례가 아니라 지금 차례에 덧붙인다.
        let method = match &self.turn {
            Some(turn) => {
                self.sent.insert(id, Sent::Steer(prompt.to_owned()));
                params = json!({
                    "threadId": thread,
                    "expectedTurnId": turn,
                    "input": params["input"],
                });
                "turn/steer"
            }
            None => {
                self.sent.insert(id, Sent::Turn);
                "turn/start"
            }
        };
        vec![json!({"id": id, "method": method, "params": params})]
    }

    fn answer(&mut self, ask: &str, allow: bool) -> Vec<Value> {
        let Some((id, method, params)) = self.asks.remove(ask) else {
            return Vec::new();
        };
        let result = if method == "item/permissions/requestApproval" {
            let granted = if allow {
                params["permissions"].clone()
            } else {
                json!({})
            };
            json!({"permissions": granted})
        } else {
            json!({"decision": if allow { "accept" } else { "decline" }})
        };
        vec![json!({"id": id, "result": result})]
    }

    fn interrupt(&mut self) -> Vec<Value> {
        let (Some(thread), Some(turn)) = (&self.thread, &self.turn) else {
            return Vec::new();
        };
        let id = self.next;
        self.next += 1;
        self.sent.insert(id, Sent::Interrupt);
        vec![json!({"id": id, "method": "turn/interrupt",
            "params": {"threadId": thread, "turnId": turn}})]
    }
}

const SESSION: u64 = 1;
const MODEL: u64 = 2;
const EFFORT: u64 = 3;
const PROMPT: u64 = 10;

struct Agy {
    spec: Spec,
    session: Option<String>,
    /// 요청 ID 원본과 선택지
    asks: HashMap<String, (Value, Value)>,
    /// 아직 답이 오지 않은 지시의 수
    turns: u32,
    next: u64,
    /// 지금 받고 있는 글의 ID
    message: Option<String>,
}

impl Agy {
    fn configure(&self, id: u64, option: &str, value: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": "session/set_config_option", "params": {
            "sessionId": self.session, "configId": option, "value": value}})
    }
}

impl Driver for Agy {
    fn open(&mut self) -> Vec<Value> {
        vec![
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": 1, "clientCapabilities": {}, "clientInfo": client_info()}}),
        ]
    }

    fn receive(&mut self, m: &Value) -> Step {
        let mut replies = Vec::new();
        let mut updates = Vec::new();
        let params = &m["params"];
        let Some(method) = m["method"].as_str() else {
            let id = m["id"].as_u64().unwrap_or_default();
            if id >= PROMPT {
                self.turns = self.turns.saturating_sub(1);
                self.message = None;
            }
            if let Some(error) = text(&m["error"], "message") {
                if id < PROMPT {
                    // 고른 모델을 쓸 수 없으면 다른 모델로 조용히 진행하지 않고 끝낸다.
                    self.session = None;
                    updates.push(Update::Broken(error));
                } else {
                    updates.push(Update::Error(error));
                    if self.turns == 0 {
                        self.asks.clear();
                        updates.push(Update::Idle);
                    }
                }
                return (replies, updates);
            }
            match id {
                0 => {
                    let mut params = json!({"cwd": self.spec.cwd, "mcpServers": []});
                    let method = match &self.spec.resume {
                        Some(id) => {
                            params["sessionId"] = json!(id);
                            "session/resume"
                        }
                        None => "session/new",
                    };
                    replies.push(json!({
                        "jsonrpc": "2.0", "id": SESSION, "method": method, "params": params}));
                }
                SESSION => {
                    self.session = text(&m["result"], "sessionId").or(self.spec.resume.clone());
                    if let Some(id) = &self.session {
                        updates.push(Update::Started {
                            address: format!("agy:{id}"),
                            model: None,
                        });
                    }
                    match &self.spec.model {
                        Some(model) => replies.push(self.configure(MODEL, "model", model)),
                        None => {
                            updates.push(Update::Working);
                            replies = self.prompt(&self.spec.prompt.clone());
                        }
                    }
                }
                MODEL | EFFORT => {
                    let options = m["result"]["configOptions"].as_array();
                    let model = options
                        .into_iter()
                        .flatten()
                        .find(|o| o["id"] == "model")
                        .and_then(|o| text(o, "currentValue"));
                    if let (Some(id), Some(model)) = (&self.session, model) {
                        updates.push(Update::Started {
                            address: format!("agy:{id}"),
                            model: Some(model),
                        });
                    }
                    match &self.spec.effort {
                        Some(effort) if id == MODEL => {
                            replies.push(self.configure(EFFORT, "thought_level", effort));
                        }
                        _ => {
                            updates.push(Update::Working);
                            replies = self.prompt(&self.spec.prompt.clone());
                        }
                    }
                }
                PROMPT.. if self.turns == 0 => {
                    self.asks.clear();
                    updates.push(Update::Idle);
                }
                _ => {}
            }
            return (replies, updates);
        };
        match (method, m.get("id")) {
            ("session/request_permission", Some(id)) => {
                let call = &params["toolCall"];
                let title = text(call, "title").unwrap_or_default();
                let command = text(&call["rawInput"], "CommandLine");
                let detail = command.clone().unwrap_or_else(|| {
                    serde_json::to_string_pretty(&call["rawInput"]).unwrap_or_default()
                });
                let key = id_text(id);
                self.asks
                    .insert(key.clone(), (id.clone(), params["options"].clone()));
                updates.push(Update::Ask(Ask {
                    id: key,
                    risk: risk(command.as_deref().unwrap_or(&title)),
                    title: text(call, "name").unwrap_or(title),
                    detail: clip(&detail),
                    wants: match command {
                        Some(_) => Wants::Command,
                        None => edited(call).map_or(Wants::Other, Wants::Edit),
                    },
                }));
            }
            (_, Some(id)) => replies.push(json!({"jsonrpc": "2.0", "id": id, "error": {
                "code": -32601, "message": "지원하지 않는 요청"}})),
            ("session/update", None) => {
                let update = &params["update"];
                match update["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") => {
                        if let Some(part) = update["content"]["text"].as_str() {
                            let id = text(update, "messageId");
                            let part = part.to_owned();
                            updates.push(if self.message == id && id.is_some() {
                                Update::TextPart(part)
                            } else {
                                Update::Text(part)
                            });
                            self.message = id;
                        }
                    }
                    Some("usage_update") => {
                        updates.extend(usage_update(&update["used"], &update["size"]));
                    }
                    Some("tool_call") => {
                        updates.extend(text(update, "title").map(Update::Tool));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        (replies, updates)
    }

    fn prompt(&mut self, prompt: &str) -> Vec<Value> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let id = self.next;
        self.next += 1;
        self.turns += 1;
        vec![
            json!({"jsonrpc": "2.0", "id": id, "method": "session/prompt", "params": {
            "sessionId": session, "prompt": [{"type": "text", "text": prompt}]}}),
        ]
    }

    fn answer(&mut self, ask: &str, allow: bool) -> Vec<Value> {
        let Some((id, options)) = self.asks.remove(ask) else {
            return Vec::new();
        };
        let kind = if allow { "allow_once" } else { "reject_once" };
        let option = options
            .as_array()
            .into_iter()
            .flatten()
            .find(|o| o["kind"] == kind)
            .and_then(|o| text(o, "optionId"));
        let outcome = match option {
            Some(option) => json!({"outcome": "selected", "optionId": option}),
            // 한 번만 허용하는 선택지가 없으면 더 넓은 허용으로 바꾸지 않고 취소한다.
            None => json!({"outcome": "cancelled"}),
        };
        vec![json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}})]
    }

    fn interrupt(&mut self) -> Vec<Value> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let mut messages = vec![json!({"jsonrpc": "2.0", "method": "session/cancel",
            "params": {"sessionId": session}})];
        // 규격에 따라 기다리던 승인 요청에는 취소로 답해야 한다.
        messages.extend(self.asks.drain().map(|(_, (id, _))| {
            json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}})
        }));
        messages
    }
}
