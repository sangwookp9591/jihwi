//! 세션이 실제로 실행한 명령과 출력. 에이전트의 말이 아니라 CLI가 남긴 기록에서 읽는다.
//!
//! 명령을 고른 쪽은 에이전트이므로 앱이 실행한 완료 명령보다는 약한 증거다.

use std::collections::{HashMap, VecDeque};

use serde_json::Value;

use crate::{
    memory::looks_secret,
    provider::text,
    session::{Provider, outbound},
};

/// 판정하는 쪽에 보여 줄 명령의 수와 글자 수
const SHOWN: usize = 12;
const LIMIT: usize = 24_000;
const COMMAND: usize = 1_500;
const HEAD: usize = 700;
const TAIL: usize = 1_100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Good,
    Bad,
    /// 끝나지 않았거나 기록에 결과가 없음
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub command: String,
    pub output: String,
    pub end: End,
    /// 실행한 뒤에 세션이 파일을 고쳤는지. 도구로 고친 것만 안다.
    pub stale: bool,
}

/// 기록에서 찾은 명령. 오래된 것부터
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Runs {
    pub list: Vec<Ran>,
    /// 기록이 길어 앞부분을 읽지 못했는지
    pub cut: bool,
}

impl Runs {
    pub fn read(provider: Provider, records: &[Value], cut: bool) -> Self {
        let mut runs = Self {
            list: Vec::new(),
            cut,
        };
        match provider {
            Provider::Claude => runs.claude(records),
            Provider::Codex => runs.codex(records),
            Provider::Agy => runs.agy(records),
        }
        runs
    }

    fn start(&mut self, command: String) -> usize {
        self.list.push(Ran {
            command,
            output: String::new(),
            end: End::Unknown,
            stale: false,
        });
        self.list.len() - 1
    }

    fn edited(&mut self) {
        for ran in &mut self.list {
            ran.stale = true;
        }
    }

    fn claude(&mut self, records: &[Value]) {
        // 같은 줄이 두 번 적히기도 한다.
        let mut seen: HashMap<String, Option<usize>> = HashMap::new();
        for part in records
            .iter()
            .filter(|m| m["isSidechain"] != true)
            .flat_map(|m| m["message"]["content"].as_array().into_iter().flatten())
        {
            match part["type"].as_str() {
                Some("tool_use") => {
                    let Some(id) = text(part, "id").filter(|id| !seen.contains_key(id)) else {
                        continue;
                    };
                    let at = match part["name"].as_str() {
                        Some("Bash") => text(&part["input"], "command").map(|c| self.start(c)),
                        Some("Edit" | "Write" | "NotebookEdit") => {
                            self.edited();
                            None
                        }
                        _ => None,
                    };
                    seen.insert(id, at);
                }
                Some("tool_result") => {
                    let id = part["tool_use_id"].as_str().unwrap_or_default();
                    let Some(ran) = seen.get(id).copied().flatten() else {
                        continue;
                    };
                    let ran = &mut self.list[ran];
                    ran.output = said(&part["content"]);
                    ran.end = match part["is_error"] == true {
                        true => End::Bad,
                        false => End::Good,
                    };
                }
                _ => {}
            }
        }
    }

    fn codex(&mut self, records: &[Value]) {
        for m in records {
            let item = &m["payload"]["item"];
            if m["payload"]["type"] != "item_completed" {
                continue;
            }
            match item["type"].as_str() {
                Some("FileChange") => self.edited(),
                Some("CommandExecution") => {
                    let command = item["command"].as_array().and_then(|c| c.last());
                    let Some(command) = command.and_then(Value::as_str) else {
                        continue;
                    };
                    // 거절된 명령은 실행되지 않았다.
                    if item["status"] == "declined" {
                        continue;
                    }
                    let at = self.start(command.to_owned());
                    let ran = &mut self.list[at];
                    ran.output = text(item, "aggregated_output").unwrap_or_default();
                    ran.end = ended(&item["exit_code"]);
                }
                _ => {}
            }
        }
    }

    fn agy(&mut self, records: &[Value]) {
        // 결과에는 어느 호출의 것인지 적혀 있지 않고 부른 차례대로 나온다.
        let mut waiting: VecDeque<Option<usize>> = VecDeque::new();
        for m in records {
            match m["type"].as_str() {
                Some("PLANNER_RESPONSE") => {
                    waiting.clear();
                    for call in m["tool_calls"].as_array().into_iter().flatten() {
                        let command = text(&call["args"], "CommandLine");
                        // 값이 따옴표까지 든 JSON 글자로 적혀 있다.
                        let command = command.map(|c| serde_json::from_str(&c).unwrap_or(c));
                        if matches!(call["name"].as_str(), Some("write_file" | "edit_file")) {
                            self.edited();
                        }
                        waiting.push_back(command.map(|c| self.start(c)));
                    }
                }
                Some("GENERIC") => {
                    let Some(at) = waiting.pop_front().flatten() else {
                        continue;
                    };
                    let content = m["content"].as_str().unwrap_or_default();
                    let output = content.split_once("Command output:\n");
                    let ran = &mut self.list[at];
                    ran.output = output.map_or(content, |(_, o)| o).trim().to_owned();
                    ran.end = match m["status"].as_str() {
                        Some("DONE") => ended(&m["exit_code"]),
                        Some("ERROR" | "CANCELED") => End::Bad,
                        _ => End::Unknown,
                    };
                }
                _ => {}
            }
        }
    }

    /// 앱이 모든 명령을 훑어 찾은, 결과를 밖으로 내보내는 명령
    pub fn sent_out(&self) -> Option<String> {
        if self.list.is_empty() {
            return None;
        }
        let found: Vec<String> = self
            .list
            .iter()
            .filter(|r| outbound(&r.command).is_some())
            .map(|r| clip(r.command.lines().next().unwrap_or_default(), 120, 0))
            .collect();
        let from = match self.cut {
            true => "앞부분은 읽지 못한 기록에 있는",
            false => "세션이 실행한",
        };
        Some(format!(
            "{from} 명령 {}개 가운데 push, deploy, publish, pay가 든 것: {}",
            self.list.len(),
            match found.is_empty() {
                true => "없음".into(),
                false => found.join(" / "),
            }
        ))
    }

    /// 판정하는 쪽에 보여 줄 글. 마지막에 실행한 것부터 자리가 되는 만큼 고르고 차례대로 적는다.
    pub fn shown(&self) -> String {
        let mut picked = Vec::new();
        let mut room = LIMIT;
        for ran in self.list.iter().rev().take(SHOWN) {
            let text = ran.shown();
            let count = text.chars().count();
            if count > room {
                break;
            }
            room -= count;
            picked.push(text);
        }
        picked.reverse();
        picked.join("\n")
    }
}

impl Ran {
    fn shown(&self) -> String {
        let end = match self.end {
            End::Good => "성공",
            End::Bad => "실패",
            End::Unknown => "모름",
        };
        let stale = match self.stale {
            true => " 이 명령 뒤에 파일을 고침",
            false => "",
        };
        format!(
            "$ {}\n[종료: {end}]{stale}\n{}\n",
            clip(&hide(&self.command), COMMAND, 0),
            clip(&hide(&self.output), HEAD, TAIL)
        )
    }
}

fn ended(code: &Value) -> End {
    // CLI에 따라 숫자이거나 글자다.
    let code = code
        .as_i64()
        .or_else(|| code.as_str().and_then(|c| c.parse().ok()));
    match code {
        Some(0) => End::Good,
        Some(_) => End::Bad,
        None => End::Unknown,
    }
}

fn said(content: &Value) -> String {
    match content.as_str() {
        Some(text) => text.to_owned(),
        None => {
            let parts = content.as_array().into_iter().flatten();
            let parts = parts.filter_map(|p| text(p, "text"));
            parts.collect::<Vec<_>>().join("\n")
        }
    }
}

/// 출력에 찍힌 열쇠가 판정하는 다른 회사의 모델로 가지 않게 한다.
fn hide(text: &str) -> String {
    let lines = text.lines().map(|line| match looks_secret(line) {
        true => "[비밀값처럼 보여 뺀 줄]",
        false => line,
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn clip(text: &str, head: usize, tail: usize) -> String {
    let count = text.chars().count();
    if count <= head + tail {
        return text.to_owned();
    }
    let first: String = text.chars().take(head).collect();
    let last: String = text.chars().skip(count - tail).collect();
    format!("{first}\n[{}자 줄임]\n{last}", count - head - tail)
}
