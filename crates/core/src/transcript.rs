//! CLI가 남긴 대화 기록에서 모델, effort, 컨텍스트 사용량과 지난 대화를 읽는다.
//!
//! 공개된 규격이 아닌 파일이라 모르는 형식은 건너뛴다. 읽은 대화는 저장하지 않는다.

use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context as _, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;

use crate::{
    control::session_id,
    model::{Batch, Fact},
    provider::text,
    ran::Runs,
    session::{Line, Provider, protocol::claude_tool},
};

/// 기록이 수백 MB일 수 있어 끝부분만 읽는다.
const TAIL: u64 = 512 * 1024;
const LONG_TAIL: u64 = 4 * 1024 * 1024;
const HISTORY: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub used: u64,
    /// 모르면 비우고 비율을 계산하지 않는다.
    pub size: Option<u64>,
    /// `size`가 CLI가 알려준 값이 아니라 문서의 기본값인지
    pub assumed: bool,
}

impl Usage {
    pub fn percent(&self) -> Option<u64> {
        let size = self.size.filter(|s| *s > 0)?;
        Some((self.used * 100 / size).min(100))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Vital {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub usage: Option<Usage>,
    pub working: Option<bool>,
    /// 기록이 마지막으로 늘어난 뒤 지난 시간
    pub quiet: Option<Duration>,
    /// 마지막 답을 가리키는 값. 바뀌었으면 그사이 새로 답했다. 파일의 크기나 시각은 답이
    /// 끝난 뒤에도 바뀌어서 쓸 수 없다.
    pub answer: Option<String>,
}

/// 파일 크기가 그대로면 다시 읽지 않는다.
type Seen = HashMap<String, (PathBuf, u64, Vital)>;

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// 살아 있는 세션의 상태를 읽고, 수집기가 모르는 Codex의 작업 여부를 채운다.
pub fn vitals(home: &Path, batches: &mut [Batch]) -> HashMap<String, Vital> {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let previous = seen.take().unwrap_or_default();
    let mut next = HashMap::new();
    for batch in batches {
        let root = batch
            .source
            .strip_prefix("claude:")
            .map_or_else(|| home.join(".claude"), PathBuf::from);
        for fact in batch.facts.iter_mut().flatten() {
            let Fact::Node {
                address,
                state,
                model,
                ..
            } = fact
            else {
                continue;
            };
            let sub = address.strip_prefix("claude-sub:");
            let Some((provider, id)) = sub
                .map(|id| (Provider::Claude, id))
                .or_else(|| session_id(address))
            else {
                continue;
            };
            let known = previous.get(address);
            let path = known.map(|(path, ..)| path.clone()).or_else(|| match sub {
                Some(id) => locate_sub(&root, id),
                None => locate(home, &root, provider, id),
            });
            let Some(path) = path else {
                continue;
            };
            let meta = std::fs::metadata(&path).ok();
            let size = meta.as_ref().map_or(0, |m| m.len());
            let mut vital = match known {
                Some((_, old, vital)) if *old == size => vital.clone(),
                _ => {
                    let mut vital = read(provider, &path);
                    // 긴 차례에서는 설정 줄이 읽은 범위보다 앞에 있다.
                    if provider == Provider::Codex {
                        let column = |name| codex_thread(home, id, name);
                        vital.model = vital.model.or_else(|| column("model"));
                        vital.effort = vital.effort.or_else(|| column("reasoning_effort"));
                    }
                    vital
                }
            };
            let changed = meta.and_then(|m| m.modified().ok());
            vital.quiet = changed.and_then(|at| at.elapsed().ok());
            if let (true, Some(working)) = (state == "open", vital.working) {
                *state = if working { "busy" } else { "idle" }.into();
            }
            if model.is_none() {
                model.clone_from(&vital.model);
            }
            next.insert(address.clone(), (path, size, vital));
        }
    }
    let vitals = next
        .iter()
        .map(|(address, (_, _, vital))| (address.clone(), vital.clone()))
        .collect();
    *seen = Some(next);
    vitals
}

/// 사람과 에이전트가 주고받은 최근 대화
pub fn history(address: &str) -> Result<Vec<Line>> {
    let (provider, path) = file(address)?;
    let mut lines = lines(provider, &tail(&path, LONG_TAIL)?);
    let extra = lines.len().saturating_sub(HISTORY);
    lines.drain(..extra);
    Ok(lines)
}

/// 세션이 실행한 명령과 출력. 그림을 읽으면 기록이 빠르게 커져서 더 길게 읽는다.
pub fn runs(address: &str) -> Result<Runs> {
    const RUNS_TAIL: u64 = 32 * 1024 * 1024;
    let (provider, path) = file(address)?;
    let cut = std::fs::metadata(&path)?.len() > RUNS_TAIL;
    Ok(Runs::read(provider, &tail(&path, RUNS_TAIL)?, cut))
}

fn file(address: &str) -> Result<(Provider, PathBuf)> {
    let home = std::env::home_dir().context("홈 폴더를 찾을 수 없음")?;
    let (provider, id) = session_id(address).context("대화 기록이 없는 세션")?;
    let known = SEEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|seen| Some(seen.get(address)?.0.clone()));
    let path = known
        .or_else(|| locate(&home, &home.join(".claude"), provider, id))
        .context("대화 기록을 찾을 수 없음")?;
    Ok((provider, path))
}

pub(crate) fn locate(home: &Path, claude: &Path, provider: Provider, id: &str) -> Option<PathBuf> {
    match provider {
        Provider::Claude => std::fs::read_dir(claude.join("projects"))
            .ok()?
            .flatten()
            .map(|project| project.path().join(format!("{id}.jsonl")))
            .find(|path| path.is_file()),
        Provider::Codex => codex_thread(home, id, "rollout_path").map(PathBuf::from),
        Provider::Agy => [
            home.join(".gemini/antigravity-cli/brain"),
            home.join(".gemini/antigravity/brain"),
        ]
        .into_iter()
        .map(|base| {
            base.join(id)
                .join(".system_generated/logs/transcript.jsonl")
        })
        .find(|path| path.is_file()),
    }
}

pub(crate) fn locate_sub(claude: &Path, id: &str) -> Option<PathBuf> {
    let folders = |path: PathBuf| std::fs::read_dir(path).into_iter().flatten().flatten();
    folders(claude.join("projects"))
        .flat_map(|project| folders(project.path()))
        .map(|session| session.path().join(format!("subagents/{id}.jsonl")))
        .find(|path| path.is_file())
}

fn codex_thread(home: &Path, id: &str, column: &str) -> Option<String> {
    let path = home.join(".codex/state_5.sqlite");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.query_row(
        &format!("SELECT {column} FROM threads WHERE id = ?1"),
        [id],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .ok()??
}

fn tail(path: &Path, limit: u64) -> Result<Vec<Value>> {
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(limit);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    // 중간부터 읽었으면 첫 줄은 잘려 있고, 쓰는 중이면 마지막 줄이 덜 써졌을 수 있다.
    Ok(bytes
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect())
}

fn read(provider: Provider, path: &Path) -> Vital {
    let mut vital = Vital::default();
    let mut read = 0;
    for limit in [TAIL, LONG_TAIL] {
        read = limit;
        let mut records = tail(path, limit).unwrap_or_default();
        if path.parent().is_some_and(|p| p.ends_with("subagents")) {
            // 하위 에이전트의 기록은 모든 줄에 곁가지 표시가 있다.
            for record in &mut records {
                record["isSidechain"] = false.into();
            }
        }
        vital = parse(provider, &records);
        if vital.usage.is_some() {
            break;
        }
    }
    // 긴 차례에서는 시작 표시가 읽은 범위보다 앞에 있다. 끝 표시가 없으니 아직 도는 중이다.
    // 파일이 작고 시작/끝 표시가 없으면 상태를 단정하지 않고 None(열려 있음)으로 둔다.
    if provider == Provider::Codex && vital.working.is_none() {
        let size = std::fs::metadata(path).map_or(0, |m| m.len());
        if size > read {
            vital.working = Some(true);
        }
    }
    vital
}

pub fn parse(provider: Provider, records: &[Value]) -> Vital {
    match provider {
        Provider::Claude => claude(records),
        Provider::Codex => codex(records),
        Provider::Agy => agy(records),
    }
}

fn sum(value: &Value, keys: &[&str]) -> u64 {
    keys.iter().filter_map(|k| value[k].as_u64()).sum()
}

fn claude(records: &[Value]) -> Vital {
    for m in records.iter().rev() {
        // 압축한 뒤 아직 답이 없으면 지금 사용량을 알 수 없다.
        if m["subtype"] == "compact_boundary" {
            break;
        }
        let message = &m["message"];
        if m["type"] != "assistant" || m["isSidechain"] == true || message["model"] == "<synthetic>"
        {
            continue;
        }
        let model = text(message, "model");
        let used = sum(
            &message["usage"],
            &[
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
            ],
        );
        return Vital {
            usage: Some(Usage {
                used,
                size: model.as_deref().and_then(|m| claude_window(m, used)),
                assumed: true,
            }),
            effort: text(m, "effort"),
            model,
            answer: text(m, "uuid"),
            ..Vital::default()
        };
    }
    Vital::default()
}

/// 1M 창을 쓰는 모델은 기본 설정에서 40만 토큰 근처에서 압축한다.
/// <https://code.claude.com/docs/en/model-config>
fn claude_window(model: &str, used: u64) -> Option<u64> {
    const LARGE: [&str; 6] = [
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-fable-5",
        "claude-haiku-5",
        "claude-opus-4-7",
        "claude-opus-4-8",
    ];
    let large = LARGE.iter().any(|m| model.starts_with(m));
    large.then_some(if used > 400_000 { 1_000_000 } else { 400_000 })
}

fn codex(records: &[Value]) -> Vital {
    let mut vital = Vital::default();
    for m in records {
        let payload = &m["payload"];
        if m["type"] == "turn_context" {
            vital.model = text(payload, "model");
            vital.effort = text(payload, "effort");
        }
        match payload["type"].as_str() {
            Some("task_started" | "turn_started") => vital.working = Some(true),
            Some("task_complete" | "turn_aborted") => {
                vital.working = Some(false);
                vital.answer = text(payload, "turn_id").or(vital.answer);
            }
            Some("token_count") => {
                let info = &payload["info"];
                if let Some(used) = info["last_token_usage"]["total_tokens"].as_u64() {
                    vital.usage = Some(Usage {
                        used,
                        size: info["model_context_window"].as_u64(),
                        assumed: false,
                    });
                }
            }
            _ => {}
        }
    }
    vital
}

fn agy(records: &[Value]) -> Vital {
    let last = records
        .iter()
        .rev()
        .find(|m| m["type"] == "PLANNER_RESPONSE" && m["model"].is_string());
    let Some(last) = last else {
        return Vital::default();
    };
    let id = text(last, "model").unwrap_or_default();
    let effort = ["low", "medium", "xhigh", "high"]
        .into_iter()
        .find(|e| id.ends_with(&format!("-{e}")));
    let model = effort.map_or(id.as_str(), |e| &id[..id.len() - e.len() - 1]);
    Vital {
        usage: Some(Usage {
            used: sum(last, &["input_tokens", "cache_read_tokens"]),
            // ACP가 Gemini 모델에 알려준 값. 다른 모델은 확인하지 못했다.
            size: model.starts_with("gemini-").then_some(1_048_576),
            assumed: true,
        }),
        model: Some(model.to_owned()),
        effort: effort.map(Into::into),
        answer: last["step_index"].as_u64().map(|n| n.to_string()),
        ..Vital::default()
    }
}

pub fn lines(provider: Provider, records: &[Value]) -> Vec<Line> {
    let mut lines = Vec::new();
    for m in records {
        match provider {
            Provider::Claude => claude_lines(m, &mut lines),
            Provider::Codex => {
                let item = &m["payload"]["item"];
                if m["payload"]["type"] != "item_completed" {
                    continue;
                }
                match item["type"].as_str() {
                    Some("UserMessage") => lines.extend(joined(&item["content"]).map(Line::You)),
                    Some("AgentMessage") => {
                        lines.extend(joined(&item["content"]).map(Line::Agent));
                    }
                    Some("CommandExecution") => {
                        let command = item["command"].as_array().and_then(|c| c.last());
                        let command = command.and_then(Value::as_str);
                        lines.extend(command.map(|c| Line::Tool(c.to_owned())));
                    }
                    _ => {}
                }
            }
            Provider::Agy => {
                let content = m["content"].as_str().unwrap_or_default();
                match m["type"].as_str() {
                    Some("USER_INPUT") => {
                        let asked = content
                            .split_once("<USER_REQUEST>")
                            .and_then(|(_, rest)| rest.split_once("</USER_REQUEST>"))
                            .map_or(content, |(asked, _)| asked);
                        lines.push(Line::You(asked.trim().to_owned()));
                    }
                    Some("PLANNER_RESPONSE") => {
                        if !content.trim().is_empty() {
                            lines.push(Line::Agent(content.trim().to_owned()));
                        }
                        for call in m["tool_calls"].as_array().into_iter().flatten() {
                            let command = text(&call["args"], "CommandLine");
                            lines.extend(command.or(text(call, "name")).map(Line::Tool));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    lines
}

fn joined(content: &Value) -> Option<String> {
    let parts = content.as_array()?.iter().filter_map(|c| text(c, "text"));
    let joined = parts.collect::<Vec<_>>().join("\n");
    (!joined.trim().is_empty()).then_some(joined)
}

fn claude_lines(m: &Value, lines: &mut Vec<Line>) {
    if m["isSidechain"] == true || m["isMeta"] == true || m["isCompactSummary"] == true {
        return;
    }
    let content = &m["message"]["content"];
    match m["type"].as_str() {
        Some("user") => {
            let said = content.as_str().map(str::to_owned).or(joined(content));
            // `<command-name>`처럼 CLI가 넣은 글은 사람이 한 말이 아니다.
            lines.extend(said.filter(|t| !t.starts_with('<')).map(Line::You));
        }
        Some("assistant") => {
            for part in content.as_array().into_iter().flatten() {
                match part["type"].as_str() {
                    Some("text") => lines.extend(text(part, "text").map(Line::Agent)),
                    Some("tool_use") => {
                        let name = text(part, "name").unwrap_or_default();
                        lines.push(Line::Tool(claude_tool(&name, &part["input"]).0));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}
