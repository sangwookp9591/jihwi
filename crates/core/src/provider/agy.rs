use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use super::{
    command::run_budget,
    process::{Proc, Procs, open_files, pids},
    text,
};
use crate::{
    budget::{Budget, Window},
    model::{Certainty, Fact, LinkKind},
};

struct Summary {
    id: String,
    title: String,
    status: String,
    waiting: bool,
    parent: String,
    spawner: String,
    folder: Option<String>,
}

pub(crate) fn sessions(home: &Path, procs: &Procs) -> Result<Vec<Fact>> {
    // 전용 `agy` CLI PID를 먼저 읽어 같은 대화가 열려 있으면 전용 PID를 우선한다.
    let cli_pids = pids(procs, "agy");
    let mut app_pids: Vec<u32> = procs
        .iter()
        .filter(|(_, p)| p.agy_app)
        .map(|(pid, _)| *pid)
        .collect();
    app_pids.sort_unstable();
    let mut all_files = open_files(&cli_pids)?;
    // Antigravity.app 공유 language_server는 닫힌 과거 대화 .db도 열어 두므로
    // 실제 활성 대화를 나타내는 presence/*.lock 파일만 취한다.
    all_files.extend(
        open_files(&app_pids)?
            .into_iter()
            .filter(|(_, path)| path.contains("/presence/") && path.ends_with(".lock")),
    );
    let open = open_conversations(&all_files);
    let mut folders: BTreeSet<PathBuf> = open.values().map(|(_, folder)| folder.clone()).collect();
    folders.insert(home.join(".gemini/antigravity-cli"));
    folders.insert(home.join(".gemini/antigravity"));

    let mut summaries = HashMap::new();
    for folder in &folders {
        let path = folder.join("conversation_summaries.db");
        if path.is_file() {
            for summary in read_summaries(&path)? {
                summaries.insert(summary.id.clone(), summary);
            }
        }
    }
    Ok(facts(&open, &summaries, procs))
}

/// 열린 대화 파일이나 잠금 파일로 살아 있는 대화와 기록 폴더를 찾는다.
pub fn open_conversations(files: &[(u32, String)]) -> BTreeMap<String, (u32, PathBuf)> {
    let mut open = BTreeMap::new();
    for (pid, path) in files {
        let path = Path::new(path);
        let (Some(stem), Some(extension), Some(parent)) = (
            path.file_stem().and_then(|s| s.to_str()),
            path.extension().and_then(|s| s.to_str()),
            path.parent(),
        ) else {
            continue;
        };
        let kind = parent.file_name().and_then(|s| s.to_str());
        if matches!(
            (kind, extension),
            (Some("conversations"), "db") | (Some("presence"), "lock")
        ) && let Some(folder) = parent.parent()
        {
            open.entry(stem.to_owned())
                .or_insert((*pid, folder.to_owned()));
        }
    }
    open
}

fn read_summaries(path: &Path) -> Result<Vec<Summary>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .context("agy 대화 목록을 열 수 없음")?;
    db.busy_timeout(Duration::from_secs(2))?;
    let mut cols = BTreeSet::new();
    let mut pragma = db.prepare("PRAGMA table_info(conversation_summaries)")?;
    for name in pragma.query_map([], |r| r.get::<_, String>(1))? {
        cols.insert(name?);
    }
    let waiting_col = if cols.contains("has_waiting_steps") {
        "has_waiting_steps"
    } else {
        "0"
    };
    let spawner_col = if cols.contains("spawner_conversation_id") {
        "spawner_conversation_id"
    } else {
        "''"
    };
    let sql = format!(
        "SELECT conversation_id, title, status, {waiting_col}, parent_conversation_id, {spawner_col},
                workspace_uris
         FROM conversation_summaries"
    );
    let mut query = db.prepare(&sql)?;
    let rows = query.query_map([], |r| {
        Ok(Summary {
            id: r.get(0)?,
            title: r.get(1)?,
            status: r.get(2)?,
            waiting: r.get(3)?,
            parent: r.get(4)?,
            spawner: r.get(5)?,
            folder: r
                .get::<_, Option<String>>(6)?
                .and_then(|uris| first_folder(&uris)),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `["file:///Users/me/%EC%95%B1"]`에서 첫 폴더
pub fn first_folder(uris: &str) -> Option<String> {
    let uris: Vec<String> = serde_json::from_str(uris).ok()?;
    let path = uris.first()?.strip_prefix("file://")?.as_bytes().to_vec();
    let mut bytes = Vec::with_capacity(path.len());
    let mut at = 0;
    while at < path.len() {
        let hex = path
            .get(at + 1..at + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) if path[at] == b'%' => {
                bytes.push(byte);
                at += 3;
            }
            _ => {
                bytes.push(path[at]);
                at += 1;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

fn facts(
    open: &BTreeMap<String, (u32, PathBuf)>,
    summaries: &HashMap<String, Summary>,
    procs: &Procs,
) -> Vec<Fact> {
    let mut facts = Vec::new();
    for (id, (pid, _)) in open {
        let summary = summaries.get(id);
        facts.push(Fact::Node {
            address: format!("agy:{id}"),
            agent: "agy".into(),
            label: summary
                .map(|s| s.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| id.clone()),
            state: summary.map_or("open", state).into(),
            cwd: summary.and_then(|s| s.folder.clone()),
            // Antigravity 앱 공유 서버는 끝내면 앱 전체가 종료되므로 세션 PID로 두지 않는다.
            pid: Some(*pid).filter(|pid| !procs.get(pid).is_some_and(Proc::shared_server)),
            model: None,
        });
    }
    for summary in summaries.values() {
        let (parent, evidence) = if summary.parent.is_empty() {
            (&summary.spawner, "spawner_conversation_id")
        } else {
            (&summary.parent, "parent_conversation_id")
        };
        if parent.is_empty() {
            continue;
        }
        facts.push(Fact::Link {
            id: format!("agy/{}", summary.id),
            from: format!("agy:{parent}"),
            to: format!("agy:{}", summary.id),
            kind: LinkKind::Spawned,
            certainty: Certainty::Confirmed,
            evidence: evidence.into(),
            at: None,
        });
    }
    facts
}

fn state(summary: &Summary) -> &'static str {
    if summary.waiting {
        return "waiting";
    }
    match summary.status.as_str() {
        "CASCADE_RUN_STATUS_IDLE" => "idle",
        "CASCADE_RUN_STATUS_RUNNING" | "CASCADE_RUN_STATUS_BUSY" => "busy",
        "CASCADE_RUN_STATUS_CANCELING" => "canceling",
        _ => "open",
    }
}

pub(crate) fn budgets() -> Result<Vec<Budget>> {
    let output = run_budget(Command::new("agy").args(["usage", "--json"]))?;
    parse_budgets(&serde_json::from_str(&output).context("agy usage 해석 실패")?)
}

pub fn parse_budgets(value: &Value) -> Result<Vec<Budget>> {
    let groups = value["command"]["data"]["groups"]
        .as_array()
        .context("agy usage에 한도 정보가 없음")?;
    let mut budgets: Vec<Budget> = groups
        .iter()
        .map(|group| {
            let mut windows = Vec::new();
            for bucket in group["buckets"].as_array().into_iter().flatten() {
                if bucket["disabled"].as_bool() == Some(true) {
                    continue;
                }
                let minutes = match bucket["window"].as_str() {
                    Some("weekly") => 7 * 24 * 60,
                    Some("5h") => 5 * 60,
                    _ => continue,
                };
                let Some(remaining) = bucket["remaining_fraction"].as_f64() else {
                    continue;
                };
                let resets_at = text(bucket, "reset_time")
                    .map(|t| t.parse::<jiff::Timestamp>())
                    .transpose()?
                    .map(|t| t.as_second())
                    .filter(|&s| s > 0);
                windows.push(Window {
                    used_percent: (1.0 - remaining).clamp(0.0, 1.0) * 100.0,
                    minutes,
                    resets_at,
                });
            }
            // 평소 소진 속도와 초기화 시각은 주간(7일) 창을 기준으로 보고,
            // 5시간 단기 창은 실제로 100% 막혔을 때만 소진 경고로 쓴다.
            if windows.iter().any(|w| w.minutes >= 7 * 24 * 60) {
                windows.retain(|w| w.minutes >= 7 * 24 * 60 || w.used_percent >= 100.0);
            }
            Ok(Budget {
                provider: "agy".into(),
                group: text(group, "name").unwrap_or_default(),
                windows,
                reached: false,
            })
        })
        .collect::<Result<_>>()?;
    // 대표 한도로 표시하는 첫 번째 묶음에 Gemini가 오게 둔다.
    budgets.sort_by_key(|b| !b.group.to_ascii_lowercase().contains("gemini"));
    Ok(budgets)
}
