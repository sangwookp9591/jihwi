use std::{collections::HashMap, path::Path};

use anyhow::Result;
use rusqlite::{Connection, params};

use crate::model::{Batch, Fact};

/// 추가만 하는 이벤트 로그. payload가 NULL이면 더 이상 관측되지 않는다는 뜻이다.
pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS events (
                 seq INTEGER PRIMARY KEY,
                 at_ms INTEGER NOT NULL,
                 source TEXT NOT NULL,
                 key TEXT NOT NULL,
                 payload TEXT
             );
             CREATE INDEX IF NOT EXISTS events_key ON events(source, key, seq);",
        )?;
        Ok(Self { db })
    }

    /// 바뀐 사실만 기록하고, 추가한 이벤트 수를 돌려준다.
    pub fn record(&mut self, batch: &Batch, at_ms: i64) -> Result<usize> {
        let Ok(facts) = &batch.facts else {
            return Ok(0);
        };
        let mut previous = self.latest(&batch.source)?;
        let tx = self.db.transaction()?;
        let mut added = 0;
        {
            let mut insert = tx.prepare(
                "INSERT INTO events (at_ms, source, key, payload) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut seen = std::collections::HashSet::new();
            for fact in facts {
                let key = fact.key();
                if !seen.insert(key.clone()) {
                    continue;
                }
                let payload = serde_json::to_string(fact)?;
                if previous.remove(&key).flatten().as_ref() != Some(&payload) {
                    insert.execute(params![at_ms, batch.source, key, payload])?;
                    added += 1;
                }
            }
            // 메시지와 별칭은 조회 한도 밖으로 밀려나도 일어난 사실이므로 노드만 종료 처리한다.
            for (key, payload) in previous {
                if key.starts_with("node/") && payload.is_some() {
                    insert.execute(params![at_ms, batch.source, key, None::<String>])?;
                    added += 1;
                }
            }
        }
        tx.commit()?;
        Ok(added)
    }

    fn latest(&self, source: &str) -> Result<HashMap<String, Option<String>>> {
        let mut query = self.db.prepare(
            "SELECT key, payload FROM events WHERE seq IN
             (SELECT MAX(seq) FROM events WHERE source = ?1 GROUP BY key)",
        )?;
        let rows = query.query_map([source], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn current(&self) -> Result<Vec<Fact>> {
        let mut query = self.db.prepare(
            "SELECT payload FROM events WHERE seq IN
             (SELECT MAX(seq) FROM events GROUP BY source, key)
             AND payload IS NOT NULL ORDER BY seq",
        )?;
        let rows = query.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|p| Ok(serde_json::from_str(&p?)?)).collect()
    }
}
