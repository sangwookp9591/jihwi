//! 봇이 한 일의 기록. `work_events`에 함께 두고 30일 동안 남긴다.

use anyhow::Result;
use rusqlite::params;

use crate::{
    ledger::WorkEvent,
    run::Journal,
    talk::{Note, Talk, Talks},
};

/// 작업 기록의 `kind`에 붙는 앞부분
pub(crate) const HEAD: &str = "bot:";

/// 봇이 한 일의 종류
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Deed {
    /// 돌보는 세션이 답했다.
    Heard,
    /// 맡긴 일이 끝났다고 봤다.
    Closed,
    /// 세션에 다음 지시를 보냈다.
    Ordered,
    /// 하자고 했고 사람의 허락을 기다린다.
    Offered,
    /// 사람이 정하도록 물었다.
    Asked,
    /// 워크플로우를 시작했다.
    Launched,
    /// 일을 맡았다.
    Took,
    /// 맡은 일을 시작했다.
    Began,
    /// 세션에서 명령을 실행하거나 파일을 고쳤다.
    Worked,
    /// 완료 기준에 맞지 않아 다시 했다.
    Again,
    Finished,
    Stopped,
    /// 판단하거나 시작하지 못했다.
    Failed,
}

impl Deed {
    pub const ALL: [Self; 13] = [
        Self::Heard,
        Self::Closed,
        Self::Ordered,
        Self::Offered,
        Self::Asked,
        Self::Launched,
        Self::Took,
        Self::Began,
        Self::Worked,
        Self::Again,
        Self::Finished,
        Self::Stopped,
        Self::Failed,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Heard => "heard",
            Self::Closed => "closed",
            Self::Ordered => "ordered",
            Self::Offered => "offered",
            Self::Asked => "asked",
            Self::Launched => "launched",
            Self::Took => "took",
            Self::Began => "began",
            Self::Worked => "worked",
            Self::Again => "again",
            Self::Finished => "finished",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Heard => "보고 받음",
            Self::Closed => "끝났다고 봄",
            Self::Ordered => "지시함",
            Self::Offered => "제안함",
            Self::Asked => "사람에게 물음",
            Self::Launched => "워크플로우 시작",
            Self::Took => "일을 맡음",
            Self::Began => "일을 시작함",
            Self::Worked => "도구를 씀",
            Self::Again => "다시 함",
            Self::Finished => "일을 끝냄",
            Self::Stopped => "그만둠",
            Self::Failed => "하지 못함",
        }
    }

    pub fn part(self) -> Part {
        match self {
            Self::Heard | Self::Ordered | Self::Closed | Self::Launched => Part::Talk,
            Self::Offered | Self::Asked | Self::Failed => Part::Person,
            _ => Part::Work,
        }
    }
}

/// 활동을 추려 보는 묶음
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// 세션과 주고받은 것
    Talk,
    /// 직접 한 일
    Work,
    /// 사람이 봐야 하는 것
    Person,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    pub at: i64,
    pub bot: String,
    /// 상대 세션의 주소. 없으면 비어 있다.
    pub target: String,
    pub deed: Deed,
    /// 무엇에 대해서인지
    pub about: String,
    pub detail: String,
}

impl Journal {
    pub fn add_deed(
        &self,
        at: i64,
        bot: &str,
        deed: Deed,
        target: &str,
        about: &str,
        detail: &str,
    ) -> Result<()> {
        self.record_event(&WorkEvent {
            at,
            kind: format!("{HEAD}{}", deed.key()),
            actor: bot.into(),
            target: target.into(),
            summary: about.into(),
            detail: crate::leak::redact(detail).0.trim_end().to_owned(),
        })
    }

    /// 모든 봇의 최근 활동. 새것부터
    pub fn deeds(&self, limit: usize) -> Result<Vec<Entry>> {
        let mut query = self.db.prepare(
            "SELECT id, at, kind, actor, target, summary, detail FROM work_events
             WHERE kind LIKE 'bot:%' ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = query.query_map([limit as i64], |r| {
            let kind: String = r.get(2)?;
            let deed = Deed::ALL
                .into_iter()
                .find(|d| kind[HEAD.len()..] == *d.key());
            Ok(deed.map(|deed| {
                Ok(Entry {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    deed,
                    bot: r.get(3)?,
                    target: r.get(4)?,
                    about: r.get(5)?,
                    detail: r.get(6)?,
                })
            }))
        })?;
        let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .flatten()
            .collect::<rusqlite::Result<_>>()?)
    }

    /// 세션을 이어받아 주소가 바뀌면 활동도 따라간다.
    pub fn move_deeds(&self, old: &str, new: &str) -> Result<()> {
        self.db.execute(
            "UPDATE work_events SET target = ?2 WHERE target = ?1 AND kind LIKE 'bot:%'",
            params![old, new],
        )?;
        Ok(())
    }

    pub fn forget_deeds(&self, bot: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM work_events WHERE actor = ?1 AND kind LIKE 'bot:%'",
            [bot],
        )?;
        Ok(())
    }
}

/// 봇 하나가 세션마다 몇 번 시키고 보고받았는지. `entries`는 새것부터다.
pub fn talks(bot: &str, parent: &str, entries: &[Entry]) -> Talks {
    let mut talks = Talks::new();
    for entry in entries.iter().rev().filter(|e| e.bot == bot) {
        let order = match entry.deed {
            Deed::Ordered | Deed::Began | Deed::Again => true,
            Deed::Heard | Deed::Finished => false,
            _ => continue,
        };
        if entry.target.is_empty() {
            continue;
        }
        let talk = talks.entry(entry.target.clone()).or_insert_with(|| Talk {
            parent: parent.into(),
            name: Some(entry.about.clone()),
            ..Talk::default()
        });
        let at = jiff::Timestamp::from_second(entry.at).ok();
        talk.push(Note {
            order,
            at: at.map(|at| at.to_string()),
            text: match entry.detail.as_str() {
                "" => entry.about.clone(),
                detail => detail.to_owned(),
            },
        });
    }
    talks
}
