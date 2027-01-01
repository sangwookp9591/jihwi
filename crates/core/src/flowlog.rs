//! 워크플로우의 실행 기록과 발동 상태. 작업과 같은 DB에 둔다.

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::{
    run::{Journal, Merging, Phase, Run},
    workflow::Fire,
};

/// 실행 기록을 남겨 두는 날수
pub const FLOW_DAYS: i64 = 30;
const DAY: i64 = 24 * 60 * 60;

pub(crate) const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS flow_runs (
        id TEXT PRIMARY KEY,
        workflow TEXT NOT NULL,
        number INTEGER NOT NULL,
        version INTEGER NOT NULL,
        trigger TEXT NOT NULL,
        by_hand INTEGER NOT NULL,
        at INTEGER NOT NULL,
        ended INTEGER,
        state TEXT NOT NULL,
        attention INTEGER NOT NULL,
        run TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS flow_runs_by_workflow ON flow_runs (workflow, number);
    CREATE TABLE IF NOT EXISTS flow_marks (
        key TEXT PRIMARY KEY,
        at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS flow_numbers (
        workflow TEXT PRIMARY KEY,
        last INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS flow_queue (
        id INTEGER PRIMARY KEY,
        fire TEXT NOT NULL
    );";

/// 목록에 보여줄 실행 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub number: u32,
    pub version: u32,
    pub trigger: String,
    pub at: i64,
    pub ended: Option<i64>,
    pub state: String,
    pub attention: bool,
}

impl Entry {
    pub fn failed(&self) -> bool {
        self.state.ends_with(FAILED)
    }
}

const FAILED: &str = " 실패";
const WOULD: &str = "앱이라면 합침";
const WOULD_NOT: &str = "앱이라면 사람에게 넘김";
const LANDED: &str = "사람이 합침";
const DROPPED: &str = "사람이 버림";

/// 시험 운영에서 앱이 했을 일과 사람이 한 일
fn judged(would: bool, landed: Option<bool>) -> String {
    let would = if would { WOULD } else { WOULD_NOT };
    match landed {
        None => would.into(),
        Some(true) => format!("{would} · {LANDED}"),
        Some(false) => format!("{would} · {DROPPED}"),
    }
}

/// 시험 운영한 결과를 센 것
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Trials {
    /// 앱이 합쳤을 것
    pub would: usize,
    /// 그 가운데 사람이 버린 것
    pub dropped: usize,
    /// 사람에게 넘겼을 것
    pub held: usize,
}

impl Trials {
    pub fn count(entries: &[Entry]) -> Self {
        let mut made = Self::default();
        for entry in entries {
            if entry.state.starts_with(WOULD_NOT) {
                made.held += 1;
            } else if entry.state.starts_with(WOULD) {
                made.would += 1;
                made.dropped += usize::from(entry.state.ends_with(DROPPED));
            }
        }
        made
    }
}

/// 기록에 남길 한 줄 상태와 사람이 볼 것이 있는지
pub fn outcome(run: &Run) -> (String, bool) {
    let find = |fits: fn(&Phase) -> bool| {
        let mut parts = run.parts.iter().zip(&run.plan.steps);
        parts.find(|(p, _)| fits(&p.phase)).map(|(_, s)| &s.title)
    };
    if let Some(title) = find(|p| matches!(p, Phase::Failed(_))) {
        (format!("{title}{FAILED}"), true)
    } else if let Some(title) = find(|p| matches!(p, Phase::Doubtful(_))) {
        (format!("{title}: 사람을 기다림"), true)
    } else if run.reworked() {
        ("고침, PR에 올리기 전".into(), true)
    } else if let Some(watch) = run.watch.as_ref().filter(|_| run.done()) {
        let over = run.origin.as_ref().is_some_and(|o| o.landed.is_some());
        match over && watch.over.is_none() {
            true => (format!("PR #{}을 더 지켜보지 않음", watch.number), false),
            false => (
                watch.status(),
                watch.over.is_none() && watch.trouble().is_some(),
            ),
        }
    } else if run.done() {
        let trial = run.origin.as_ref().filter(|o| o.merge == Merging::Trial);
        match trial.filter(|_| run.changed()) {
            Some(origin) => (judged(run.clean(), origin.landed), false),
            None => ("모두 끝남".into(), false),
        }
    } else if run.halted {
        ("멈춤".into(), true)
    } else {
        ("도는 중".into(), false)
    }
}

impl Journal {
    /// 다음 실행 번호. 기록을 지워도 번호는 되풀이하지 않는다.
    pub fn next_number(&self, workflow: &str) -> Result<u32> {
        Ok(self.db.query_row(
            "INSERT INTO flow_numbers (workflow, last) VALUES (?1, 1)
             ON CONFLICT (workflow) DO UPDATE SET last = last + 1
             RETURNING last",
            [workflow],
            |r| r.get(0),
        )?)
    }

    /// 지금 모습을 남긴다. `ended`는 합치거나 버려서 작업이 없어진 때다.
    pub fn save_flow(&self, run: &Run, by_hand: bool, ended: Option<i64>) -> Result<()> {
        let Some(origin) = &run.origin else {
            return Ok(());
        };
        let (state, attention) = outcome(run);
        self.db.execute(
            "INSERT INTO flow_runs
                 (id, workflow, number, version, trigger, by_hand, at, ended, state, attention, run)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (id) DO UPDATE SET
                 ended = excluded.ended,
                 state = excluded.state,
                 attention = excluded.attention,
                 run = excluded.run",
            params![
                run.id,
                origin.workflow,
                origin.number,
                origin.version,
                origin.trigger,
                by_hand,
                origin.at,
                ended,
                state,
                attention,
                serde_json::to_string(run)?
            ],
        )?;
        self.db.execute(
            "DELETE FROM flow_runs WHERE ended IS NOT NULL AND at < ?1",
            [jiff::Timestamp::now().as_second() - FLOW_DAYS * DAY],
        )?;
        Ok(())
    }

    /// 새것부터
    pub fn flow_entries(&self, workflow: &str, limit: usize) -> Result<Vec<Entry>> {
        let mut query = self.db.prepare(
            "SELECT id, number, version, trigger, at, ended, state, attention FROM flow_runs
             WHERE workflow = ?1 ORDER BY number DESC LIMIT ?2",
        )?;
        let rows = query.query_map(params![workflow, limit as i64], |r| {
            Ok(Entry {
                id: r.get(0)?,
                number: r.get(1)?,
                version: r.get(2)?,
                trigger: r.get(3)?,
                at: r.get(4)?,
                ended: r.get(5)?,
                state: r.get(6)?,
                attention: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn flow_run(&self, id: &str) -> Result<Option<Run>> {
        let query = "SELECT run FROM flow_runs WHERE id = ?1";
        let text = self.db.query_row(query, [id], |r| r.get::<_, String>(0));
        Ok(match text.optional()? {
            Some(text) => Some(serde_json::from_str(&text)?),
            None => None,
        })
    }

    pub fn forget_flow_run(&self, id: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM flow_runs WHERE id = ?1", [id])?;
        Ok(())
    }

    /// 워크플로우를 지우면 기록과 발동 상태도 지운다.
    pub fn forget_flow(&self, workflow: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM flow_runs WHERE workflow = ?1", [workflow])?;
        self.db
            .execute("DELETE FROM flow_numbers WHERE workflow = ?1", [workflow])?;
        // ID에는 `:`가 없으므로 다른 워크플로우의 것은 걸리지 않는다.
        self.db.execute(
            "DELETE FROM flow_marks WHERE key LIKE '%:' || ?1 || ':%'",
            [workflow],
        )?;
        Ok(())
    }

    /// 사람이 직접 시작하지 않은 실행이 하루 동안 몇 번 있었는지
    pub fn fired_today(&self, workflow: &str, now: i64) -> Result<u32> {
        Ok(self.db.query_row(
            "SELECT count(*) FROM flow_runs WHERE workflow = ?1 AND by_hand = 0 AND at > ?2",
            params![workflow, now - DAY],
            |r| r.get(0),
        )?)
    }

    pub fn mark(&self, key: &str) -> Result<Option<i64>> {
        let query = "SELECT at FROM flow_marks WHERE key = ?1";
        Ok(self.db.query_row(query, [key], |r| r.get(0)).optional()?)
    }

    pub fn set_mark(&self, key: &str, at: i64) -> Result<()> {
        self.db.execute(
            "INSERT INTO flow_marks (key, at) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET at = excluded.at",
            params![key, at],
        )?;
        // 받은 요청의 번호는 다시 보내올 만한 동안만 기억한다.
        self.db.execute(
            "DELETE FROM flow_marks WHERE at < ?1 AND key NOT LIKE 'cron:%' AND key NOT LIKE 'issue:%'",
            [at - 7 * DAY],
        )?;
        Ok(())
    }

    /// 맡았던 이슈 가운데 지금 목록에 없는 것을 잊는다. 라벨을 떼었다 다시 붙이면 또 맡는다.
    pub fn forget_issues(&self, workflow: &str, open: &[u64]) -> Result<()> {
        let front = format!("issue:{workflow}:");
        let mut all = self
            .db
            .prepare("SELECT key FROM flow_marks WHERE key LIKE 'issue:%'")?;
        let keys = all.query_map([], |r| r.get::<_, String>(0))?;
        let keys: Vec<String> = keys.collect::<std::result::Result<_, _>>()?;
        for key in keys {
            let number = key.strip_prefix(&front).and_then(|n| n.parse().ok());
            if number.is_some_and(|n: u64| !open.contains(&n)) {
                self.db
                    .execute("DELETE FROM flow_marks WHERE key = ?1", [&key])?;
            }
        }
        Ok(())
    }

    /// 앱이 꺼져도 받은 요청을 잃지 않게 적어 둔다.
    pub fn push_fire(&self, fire: &Fire) -> Result<i64> {
        self.db.execute(
            "INSERT INTO flow_queue (fire) VALUES (?1)",
            [serde_json::to_string(fire)?],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn drop_fire(&self, id: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM flow_queue WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn fires(&self) -> Result<Vec<(i64, Fire)>> {
        let mut query = self
            .db
            .prepare("SELECT id, fire FROM flow_queue ORDER BY id")?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        let mut fires = Vec::new();
        for row in rows {
            let (id, text) = row?;
            if let Ok(fire) = serde_json::from_str(&text) {
                fires.push((id, fire));
            }
        }
        Ok(fires)
    }
}
