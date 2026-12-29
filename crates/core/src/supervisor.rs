//! 전체 세션을 관찰하는 감독 봇 프롬프트와 `@세션` 멘션 해석.

use std::{
    collections::{HashMap, HashSet},
    sync::atomic::AtomicBool,
};

use anyhow::{Context as _, Result, ensure};
use serde_json::json;

use crate::{
    ledger::LedgerSummary,
    metrics::{HostMetrics, format_bytes, format_cpu, format_memory_pair},
};

const MAX_TAG_CHARS: usize = 20;
const HISTORY_LIMIT: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionBrief {
    pub address: String,
    pub tag: String,
    pub label: String,
    pub agent: String,
    pub model: Option<String>,
    pub state: String,
    pub cwd: Option<String>,
    pub cpu_percent: Option<f32>,
    pub memory_bytes: Option<u64>,
    pub since: Option<String>,
    pub context_percent: Option<u8>,
    pub trouble: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotRole {
    User,
    Bot,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotTurn {
    pub role: BotRole,
    pub text: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionState {
    None,
    Picking { query: String },
    Target { tag: String, message: String },
}

fn sanitize_tag(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| *c != '@')
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .take(MAX_TAG_CHARS)
        .collect();
    cleaned.trim_matches('-').to_owned()
}

/// `(address, label, cwd)` 목록에서 겹치지 않는 `@태그`를 만든다.
pub fn build_tags(items: &[(String, String, Option<String>)]) -> HashMap<String, String> {
    let mut used: HashSet<String> = HashSet::new();
    let mut tags: HashMap<String, String> = HashMap::with_capacity(items.len());
    for (address, label, cwd) in items {
        let from_cwd = cwd
            .as_deref()
            .and_then(|c| c.rsplit('/').find(|part| !part.is_empty()))
            .map(sanitize_tag)
            .filter(|s| !s.is_empty());
        let from_label = label
            .split_whitespace()
            .next()
            .map(sanitize_tag)
            .filter(|s| !s.is_empty());
        let base = from_cwd
            .or(from_label)
            .unwrap_or_else(|| sanitize_tag(address));
        let base = if base.is_empty() {
            "session".to_owned()
        } else {
            base
        };
        let mut candidate = base.clone();
        let mut suffix = 2_usize;
        while !used.insert(candidate.to_lowercase()) {
            candidate = format!("{base}-{suffix}");
            suffix += 1;
        }
        tags.insert(address.clone(), candidate);
    }
    tags
}

/// 입력줄의 앞부분 `@세션` 멘션을 해석한다. 끝에 선택적으로 붙인 `@end`는 떼어낸다.
pub fn parse_mention(input: &str) -> MentionState {
    let trimmed = input.trim_start();
    let Some(after_at) = trimmed.strip_prefix('@') else {
        return MentionState::None;
    };
    let Some(split_at) = after_at.find(char::is_whitespace) else {
        return MentionState::Picking {
            query: after_at.to_lowercase(),
        };
    };
    let tag = &after_at[..split_at];
    if tag.is_empty() {
        return MentionState::None;
    }
    let mut message = after_at[split_at..].trim();
    if message == "@end" {
        message = "";
    } else if let Some(prefix) = message.strip_suffix("@end")
        && prefix.chars().last().is_some_and(char::is_whitespace)
    {
        message = prefix.trim_end();
    }
    MentionState::Target {
        tag: tag.to_owned(),
        message: message.to_owned(),
    }
}

/// 기존 `@...` 접두어가 있으면 새 태그로 바꾸고, 없으면 앞에 `@{tag} `를 붙인다.
pub fn replace_mention_prefix(input: &str, tag: &str) -> String {
    let trimmed = input.trim_start();
    if let Some(after_at) = trimmed.strip_prefix('@') {
        if let Some(split_at) = after_at.find(char::is_whitespace) {
            let rest = after_at[split_at..].trim_start();
            if rest.is_empty() {
                format!("@{tag} ")
            } else {
                format!("@{tag} {rest}")
            }
        } else {
            format!("@{tag} ")
        }
    } else if trimmed.is_empty() {
        format!("@{tag} ")
    } else {
        format!("@{tag} {trimmed}")
    }
}

pub fn supervisor_prompt(
    host: HostMetrics,
    sessions: &[SessionBrief],
    history: &[BotTurn],
    user_message: &str,
) -> String {
    supervisor_prompt_with_ledger(host, sessions, history, user_message, None)
}

pub fn supervisor_prompt_with_ledger(
    host: HostMetrics,
    sessions: &[SessionBrief],
    history: &[BotTurn],
    user_message: &str,
    ledger: Option<&LedgerSummary>,
) -> String {
    let mut text = String::from(
        "당신은 코딩 에이전트 세션 전체를 지켜보는 Jihwi 감독 봇입니다. \
         도구와 명령을 실행하지 말고 아래 실시간 상태와 공유 작업 원장만 근거로 한국어로 간결하게 답하세요. \
         워커 세션의 완료 주장보다 검증 증거(proofs)와 원장 상태를 우선 근거로 삼으세요. \
         직접 지시가 필요하면 사용자에게 `@태그 메시지`로 보낼 수 있다고 안내하세요.\n\n",
    );
    if host.total_memory > 0 {
        text.push_str(&format!(
            "PC: CPU {}, 메모리 {} ({}%), 프로세스 {}개\n",
            format_cpu(host.cpu_percent),
            format_memory_pair(host.used_memory, host.total_memory),
            host.memory_percent(),
            host.process_count
        ));
    }
    text.push_str(&format!("\n세션 {}개:\n", sessions.len()));
    for s in sessions {
        let model = s.model.as_deref().unwrap_or(&s.agent);
        let res = match (s.cpu_percent, s.memory_bytes) {
            (Some(cpu), Some(mem)) => {
                format!(", CPU {}, 메모리 {}", format_cpu(cpu), format_bytes(mem))
            }
            _ => String::new(),
        };
        let since = s
            .since
            .as_deref()
            .map(|t| format!(", {t}"))
            .unwrap_or_default();
        let ctx = s
            .context_percent
            .map(|p| format!(", 컨텍스트 {p}%"))
            .unwrap_or_default();
        let trouble = s
            .trouble
            .as_deref()
            .map(|t| format!(", 주의: {t}"))
            .unwrap_or_default();
        text.push_str(&format!(
            "- @{} ({}) [{} · {}]{res}{since}{ctx}{trouble}\n",
            s.tag, s.label, s.state, model
        ));
    }
    if let Some(ledger) = ledger {
        text.push_str("\n공유 작업 원장 (SQLite + 파일):\n");
        if let Some(path) = &ledger.ledger_file {
            text.push_str(&format!("- 원장 파일: {}\n", path.display()));
        }
        let add_group = |out: &mut String, label: &str, items: &[String]| {
            if !items.is_empty() {
                out.push_str(&format!("- {label}:\n"));
                for item in items {
                    out.push_str(&format!("  - {item}\n"));
                }
            }
        };
        add_group(&mut text, "진행 중 작업", &ledger.runs);
        add_group(&mut text, "최근 검증 증거(proofs)", &ledger.proofs);
        add_group(&mut text, "최근 파일 패킷", &ledger.packets);
        add_group(&mut text, "최근 3계층 인계", &ledger.handoffs);
        add_group(&mut text, "활성 규칙", &ledger.rules);
    }
    let recent_start = history.len().saturating_sub(HISTORY_LIMIT);
    let recent = &history[recent_start..];
    if !recent.is_empty() {
        text.push_str("\n최근 대화:\n");
        for turn in recent {
            let who = match turn.role {
                BotRole::User => "사용자",
                BotRole::Bot => "감독 봇",
                BotRole::System => "기록",
            };
            text.push_str(&format!("- {who}: {}\n", turn.text));
        }
    }
    text.push_str(&format!("\n사용자 질문:\n{user_message}\n"));
    text
}

pub fn ask(request: &crate::planner::Request, prompt: &str, stop: &AtomicBool) -> Result<String> {
    let schema = json!({
        "type": "object",
        "properties": {"reply": {"type": "string"}},
        "required": ["reply"],
        "additionalProperties": false,
    });
    let answer = crate::planner::ask(request, prompt, &schema, stop)?;
    let reply = answer["reply"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("감독 봇 답이 비어 있음")?;
    ensure!(reply.len() <= 4000, "감독 봇 답이 너무 김");
    Ok(reply.to_owned())
}
