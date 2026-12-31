use std::{collections::HashMap, ffi::OsStr, path::Path, process::Command, time::Duration};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

use super::{
    command::json_lines,
    process::{Proc, Procs, open_files, pids},
};
use crate::{
    budget::{Budget, Window},
    model::{Certainty, Fact, LinkKind},
};

pub(crate) fn sessions(home: &Path, procs: &Procs) -> Result<Vec<Fact>> {
    let open: HashMap<String, u32> = open_files(&pids(procs, "codex"))?
        .into_iter()
        .filter(|(_, path)| path.contains("/rollout-") && path.ends_with(".jsonl"))
        .map(|(pid, path)| (path, pid))
        .collect();
    if !home.is_dir() {
        return Ok(Vec::new());
    }
    let db = Connection::open_with_flags(
        home.join("state_5.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .context("Codex 상태 DB를 열 수 없음")?;
    db.busy_timeout(Duration::from_secs(2))?;

    let mut facts = Vec::new();
    let mut query =
        db.prepare("SELECT id, cwd, COALESCE(name, agent_nickname, title), model FROM threads WHERE rollout_path = ?1")?;
    for (path, pid) in &open {
        let row = query.query_row([path], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        });
        let (id, cwd, label, model) = match row {
            Ok(row) => row,
            // 다른 CODEX_HOME의 세션이면 DB에 없다. 파일 이름에서 ID만 얻는다.
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                let stem = Path::new(path)
                    .file_stem()
                    .and_then(OsStr::to_str)
                    .unwrap_or(path);
                let id = stem
                    .get(stem.len().saturating_sub(36)..)
                    .unwrap_or(stem)
                    .to_owned();
                (id.clone(), String::new(), id, None)
            }
            Err(e) => return Err(e.into()),
        };
        facts.push(Fact::Node {
            address: format!("codex:{id}"),
            agent: "codex".into(),
            label,
            state: "open".into(),
            cwd: Some(cwd).filter(|c| !c.is_empty()),
            // 서버를 끝내면 그 앱의 다른 세션까지 끊기므로 이 세션의 프로세스로 보지 않는다.
            pid: Some(*pid).filter(|pid| !procs.get(pid).is_some_and(Proc::shared_server)),
            model,
        });
    }
    let mut edges =
        db.prepare("SELECT parent_thread_id, child_thread_id FROM thread_spawn_edges")?;
    for row in edges.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (parent, child) = row?;
        facts.push(Fact::Link {
            id: format!("codex/{child}"),
            from: format!("codex:{parent}"),
            to: format!("codex:{child}"),
            kind: LinkKind::Spawned,
            certainty: Certainty::Confirmed,
            evidence: "thread_spawn_edges".into(),
            at: None,
        });
    }
    Ok(facts)
}

pub(crate) fn budgets() -> Result<Vec<Budget>> {
    let requests = [
        json!({"id": 1, "method": "initialize",
               "params": {"clientInfo": {"name": "jihwi", "version": env!("CARGO_PKG_VERSION")}}}),
        json!({"method": "initialized"}),
        json!({"id": 2, "method": "account/rateLimits/read", "params": {}}),
    ];
    let result = json_lines(
        crate::session::own_plan(&mut Command::new("codex")).arg("app-server"),
        &requests,
        2,
    )?;
    Ok(vec![parse_budget(&result)])
}

pub fn parse_budget(result: &Value) -> Budget {
    let limits = &result["rateLimits"];
    let windows = ["primary", "secondary"]
        .iter()
        .filter_map(|name| {
            let window = &limits[name];
            Some(Window {
                used_percent: window["usedPercent"].as_f64()?,
                minutes: window["windowDurationMins"].as_i64()?,
                resets_at: window["resetsAt"].as_i64(),
            })
        })
        .collect();
    Budget {
        provider: "codex".into(),
        group: "OpenAI".into(),
        windows,
        reached: !limits["rateLimitReachedType"].is_null() || limits["spendControlReached"] == true,
    }
}
