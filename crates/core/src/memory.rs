//! 봇의 기억. 봇은 후보만 남기고, 사람이 승인한 것만 다음 일에 쓴다.
//!
//! 틀린 기억이나 밖에서 읽은 지시가 저절로 다음 실행까지 이어지지 않게 하려는 것이다.

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::workflow::{Library, write};

/// 봇 하나가 쓰는 기억과 후보의 수. 넘치면 오래된 후보부터 버린다.
pub const MEMORIES: usize = 40;
/// 버린 기억을 남겨 두는 수. 같은 것을 다시 제안하지 않게 한다.
const ARCHIVED: usize = 100;
/// 이만큼 확인하지 않은 기억은 오래됐다고 적어서 준다.
pub const STALE_DAYS: i64 = 30;
const DAY: i64 = 24 * 60 * 60;
const LENGTH: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// 봇이 남겼고 사람이 아직 보지 않음
    Candidate,
    Active,
    /// 쓰지 않지만 지우지 않음
    Archived,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub text: String,
    pub status: Status,
    /// 어디서 알게 됐는지
    pub source: String,
    /// 처음 남긴 때(초)
    pub at: i64,
    /// 사람이 마지막으로 맞다고 한 때(초)
    #[serde(default)]
    pub checked: Option<i64>,
}

impl Memory {
    pub fn stale(&self, now: i64) -> bool {
        self.checked.is_none_or(|at| now - at > STALE_DAYS * DAY)
    }
}

/// 답에서 찾은 것
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Found {
    /// 새로 남긴 후보
    pub new: usize,
    /// 비밀값처럼 보여 남기지 않은 것
    pub hidden: usize,
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// 비밀번호와 토큰은 승인을 기다리는 동안에도 파일에 남기지 않는다.
pub(crate) fn looks_secret(text: &str) -> bool {
    let low = text.to_lowercase();
    let marks = [
        "sk-",
        "ghp_",
        "gho_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "akia",
        "-----begin",
        "bearer ",
    ];
    // `task-list`처럼 낱말 가운데 든 것은 열쇠가 아니다.
    let starts = |mark: &str| {
        low.match_indices(mark).any(|(at, _)| {
            !low[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
        })
    };
    let named = [
        "password",
        "passwd",
        "비밀번호",
        "secret",
        "token",
        "토큰",
        "api key",
        "api_key",
    ];
    let given = |name: &&str| {
        low.match_indices(*name).any(|(at, _)| {
            let rest = low[at + name.len()..].trim_start_matches(['은', '는', '이', '가', ' ']);
            let value = rest.strip_prefix([':', '=']).map(str::trim_start);
            value.is_some_and(|v| !v.is_empty())
        })
    };
    marks.iter().any(|m| starts(m)) || named.iter().any(given)
}

impl Library {
    fn memory_file(&self, bot: &str) -> PathBuf {
        self.bots_folder().join(format!("{bot}.json"))
    }

    /// 승인 없이 쌓던 때의 기억
    fn old_memory_file(&self, bot: &str) -> PathBuf {
        self.bots_folder().join(format!("{bot}.md"))
    }

    /// 남긴 순서대로. 옛 형식의 기억은 쓰고 있던 것이므로 그대로 쓴다.
    pub fn memories(&self, bot: &str) -> Result<Vec<Memory>> {
        let file = self.memory_file(bot);
        match std::fs::read(&file) {
            Ok(bytes) => {
                return serde_json::from_slice(&bytes)
                    .with_context(|| format!("기억을 읽지 못함: {}", file.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("기억을 읽지 못함"),
        }
        let old = std::fs::read_to_string(self.old_memory_file(bot)).unwrap_or_default();
        let facts = old.lines().filter_map(|l| l.strip_prefix("- "));
        Ok(facts
            .map(|text| Memory {
                text: text.to_owned(),
                status: Status::Active,
                source: "승인을 받지 않던 때의 기억".into(),
                at: 0,
                checked: None,
            })
            .collect())
    }

    /// 봇에게 줄 글. 승인한 것만 든다.
    pub fn memory(&self, bot: &str) -> String {
        let now = now();
        let all = self.memories(bot).unwrap_or_default();
        let used = all.iter().filter(|m| m.status == Status::Active);
        used.map(|m| match m.stale(now) {
            true => format!("- {} (확인한 지 {STALE_DAYS}일이 넘음)\n", m.text),
            false => format!("- {}\n", m.text),
        })
        .collect()
    }

    fn keep_memories(&self, bot: &str, mut all: Vec<Memory>) -> Result<()> {
        for (status, most) in [(Status::Candidate, MEMORIES), (Status::Archived, ARCHIVED)] {
            let count = all.iter().filter(|m| m.status == status).count();
            let mut extra = count.saturating_sub(most);
            all.retain(|m| {
                let drop = extra > 0 && m.status == status;
                extra -= usize::from(drop);
                !drop
            });
        }
        write(&self.memory_file(bot), &serde_json::to_string_pretty(&all)?)?;
        std::fs::remove_file(self.old_memory_file(bot)).ok();
        Ok(())
    }

    /// 답에 적은 `기억:` 줄을 후보로 남긴다. 이미 있거나 사람이 버린 것은 다시 남기지 않는다.
    pub fn remember(&self, bot: &str, answer: &str, source: &str) -> Result<Found> {
        let lines = answer.lines().filter_map(|l| {
            let fact = l.trim().trim_start_matches("- ").strip_prefix("기억:")?;
            Some(fact.trim().chars().take(LENGTH).collect::<String>())
        });
        let mut found = Found::default();
        let mut all = self.memories(bot)?;
        for text in lines.filter(|f| !f.is_empty()) {
            if looks_secret(&text) {
                found.hidden += 1;
            } else if !all.iter().any(|m| m.text == text) {
                found.new += 1;
                all.push(Memory {
                    text,
                    status: Status::Candidate,
                    source: source.to_owned(),
                    at: now(),
                    checked: None,
                });
            }
        }
        if found.new > 0 {
            self.keep_memories(bot, all)?;
        }
        Ok(found)
    }

    /// 사람이 직접 알려 준다. 바로 쓴다.
    pub fn teach(&self, bot: &str, text: &str) -> Result<()> {
        let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        ensure!(!text.is_empty(), "기억할 것을 적으세요");
        ensure!(
            text.chars().count() <= LENGTH,
            "기억 하나는 {LENGTH}자까지 적을 수 있음"
        );
        ensure!(
            !looks_secret(&text),
            "비밀번호나 토큰처럼 보여 기억에 남기지 않음"
        );
        let mut all = self.memories(bot)?;
        all.retain(|m| m.text != text);
        all.push(Memory {
            text: text.clone(),
            status: Status::Archived,
            source: "사람이 적음".into(),
            at: now(),
            checked: None,
        });
        self.turn_memory(bot, all, &text, Status::Active)
    }

    /// 후보를 쓰거나, 쓰던 것을 다시 확인하거나, 버린다.
    pub fn settle_memory(&self, bot: &str, text: &str, status: Status) -> Result<()> {
        self.turn_memory(bot, self.memories(bot)?, text, status)
    }

    fn turn_memory(&self, bot: &str, mut all: Vec<Memory>, text: &str, to: Status) -> Result<()> {
        let others = all.iter().filter(|m| m.text != text);
        let used = others.filter(|m| m.status == Status::Active).count();
        ensure!(
            to != Status::Active || used < MEMORIES,
            "쓰는 기억이 {MEMORIES}개라 더할 수 없음. 안 쓰는 것을 먼저 버리세요"
        );
        let mut found = all.iter_mut();
        let memory = found.find(|m| m.text == text).context("없는 기억")?;
        memory.status = to;
        if to == Status::Active {
            memory.checked = Some(now());
        }
        self.keep_memories(bot, all)
    }

    pub fn erase_memory(&self, bot: &str, text: &str) -> Result<()> {
        let mut all = self.memories(bot)?;
        all.retain(|m| m.text != text);
        self.keep_memories(bot, all)
    }

    pub fn forget_memory(&self, bot: &str) -> Result<()> {
        for file in [self.memory_file(bot), self.old_memory_file(bot)] {
            if file.exists() {
                std::fs::remove_file(file)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_told_from_facts() {
        for secret in [
            "토큰은 ghp_abcdef",
            "비밀번호: hunter2",
            "API_KEY=abc",
            "키는 sk-ant-123",
        ] {
            assert!(looks_secret(secret), "{secret}");
        }
        for fact in [
            "토큰은 Keychain에서 읽는다",
            "비밀번호 입력 화면은 login.rs에 있다",
            "task-list는 docs에 있다",
        ] {
            assert!(!looks_secret(fact), "{fact}");
        }
    }
}
