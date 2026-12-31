use std::{
    collections::HashMap,
    ffi::OsStr,
    path::Path,
    process::Command,
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, ensure};
use jiff::{SignedDuration, Timestamp, civil::DateTime, tz::TimeZone};
use serde_json::Value;

use super::{
    command::{run, run_budget},
    text,
};
use crate::{
    budget::{Budget, Window},
    model::{Certainty, Fact, LinkKind},
    provider::process::INTERNAL,
};

const SUBAGENT_ACTIVE: Duration = Duration::from_secs(60);

pub(crate) fn sessions(profile: &Path) -> Result<Vec<Fact>> {
    let output = run(Command::new("claude")
        .args(["agents", "--json"])
        .env("CLAUDE_CONFIG_DIR", profile))?;
    let rows: Vec<Value> =
        serde_json::from_str(&output).context("claude agents --json 해석 실패")?;
    let mut facts = Vec::new();
    let mut live = HashMap::new();
    for row in &rows {
        let Some(id) = text(row, "sessionId").or_else(|| text(row, "id")) else {
            continue;
        };
        let address = format!("claude:{id}");
        live.insert(id.clone(), address.clone());
        facts.push(Fact::Node {
            label: text(row, "name").unwrap_or_else(|| id.clone()),
            state: text(row, "status")
                .or_else(|| text(row, "state"))
                .unwrap_or_else(|| "unknown".into()),
            cwd: text(row, "cwd"),
            pid: row["pid"].as_u64().map(|p| p as u32),
            agent: "claude".into(),
            model: None,
            address,
        });
    }
    let Ok(projects) = std::fs::read_dir(profile.join("projects")) else {
        return Ok(facts);
    };
    for project in projects.flatten() {
        for (id, parent) in &live {
            subagents(
                &project.path().join(id).join("subagents"),
                parent,
                &mut facts,
            );
        }
    }
    Ok(facts)
}

fn subagents(dir: &Path, parent: &str, facts: &mut Vec<Fact>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(id) = path
            .file_name()
            .and_then(OsStr::to_str)
            .and_then(|n| n.strip_suffix(".meta.json"))
        else {
            continue;
        };
        let meta: Value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // 하위 에이전트의 종료는 파일에 남지 않아 마지막 기록 시각으로 추정한다.
        let active = std::fs::metadata(dir.join(format!("{id}.jsonl")))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < SUBAGENT_ACTIVE);
        let address = format!("claude-sub:{id}");
        if active {
            facts.push(Fact::Node {
                address: address.clone(),
                agent: "claude-sub".into(),
                label: text(&meta, "agentType").unwrap_or_else(|| id.to_owned()),
                state: "active?".into(),
                cwd: None,
                pid: None,
                model: text(&meta, "model"),
            });
        }
        facts.push(Fact::Link {
            id: format!("subagent/{id}"),
            from: parent.to_owned(),
            to: address,
            kind: LinkKind::Spawned,
            certainty: Certainty::Confirmed,
            evidence: "subagents 폴더".into(),
            at: None,
        });
    }
}

/// `/usage`는 모델을 호출하지 않으므로 사용량이 들지 않는다.
pub(crate) fn budgets() -> Result<Vec<Budget>> {
    let output = run_budget(
        crate::session::own_plan(&mut Command::new("claude"))
            .args([
                "-p",
                "/usage",
                "--output-format",
                "json",
                "--no-session-persistence",
            ])
            // 지금 폴더의 프로젝트 설정을 읽지 않게 한다.
            .current_dir(std::env::temp_dir())
            .env(INTERNAL, "1"),
    )?;
    let value: Value = serde_json::from_str(&output).context("claude /usage 해석 실패")?;
    parse_budgets(
        value["result"].as_str().unwrap_or_default(),
        Timestamp::now(),
    )
}

/// 사람이 읽는 문장을 해석한다. 형식이 바뀌면 값을 짐작하지 않고 오류를 낸다.
pub fn parse_budgets(report: &str, now: Timestamp) -> Result<Vec<Budget>> {
    let mut budgets: Vec<Budget> = Vec::new();
    for line in report.lines() {
        let Some((name, rest)) = line.split_once(": ") else {
            continue;
        };
        let (group, minutes) = match name {
            "Current session" => ("Claude", 5 * 60),
            "Current week (all models)" => ("Claude", 7 * 24 * 60),
            _ => match name
                .strip_prefix("Current week (")
                .and_then(|n| n.strip_suffix(')'))
            {
                Some(model) => (model, 7 * 24 * 60),
                None => continue,
            },
        };
        let used_percent = rest
            .split_once("% used")
            .and_then(|(n, _)| n.parse().ok())
            .with_context(|| format!("사용률을 읽을 수 없음: {line}"))?;
        let resets_at = match rest.split_once("resets ") {
            Some((_, text)) => Some(parse_reset(text, now)?),
            None => None,
        };
        let window = Window {
            used_percent,
            minutes,
            resets_at,
        };
        match budgets.iter_mut().find(|b| b.group == group) {
            Some(budget) => budget.windows.push(window),
            None => budgets.push(Budget {
                windows: vec![window],
                ..Budget::unknown("claude", group)
            }),
        }
    }
    ensure!(!budgets.is_empty(), "claude /usage에 한도 정보가 없음");
    Ok(budgets)
}

/// `Dec 28 at 4:30pm (Asia/Seoul)`을 읽는다. 해를 넘기면 `Jan 6, 2027 at 4pm`처럼 연도가 붙기도 한다.
fn parse_reset(text: &str, now: Timestamp) -> Result<i64> {
    let unreadable = || format!("리셋 시각을 읽을 수 없음: {text}");
    let (time, zone) = text
        .trim()
        .strip_suffix(')')
        .and_then(|t| t.split_once(" ("))
        .with_context(unreadable)?;
    let zone = TimeZone::get(zone)?;
    let (date, clock) = time.split_once(" at ").with_context(unreadable)?;
    let format = if clock.contains(':') {
        "%Y %b %d %I:%M%P"
    } else {
        "%Y %b %d %I%P"
    };
    let parse = |year: i16, day: &str| -> Result<Timestamp> {
        Ok(DateTime::strptime(format, format!("{year} {day} {clock}"))
            .with_context(unreadable)?
            .to_zoned(zone.clone())?
            .timestamp())
    };
    if let Some((day, year)) = date.split_once(", ") {
        let year = year.parse().with_context(unreadable)?;
        return Ok(parse(year, day)?.as_second());
    }
    let year = now.to_zoned(zone.clone()).year();
    let reset = parse(year, date)?;
    // 연말에 표시되는 1월 날짜는 다음 해다. 방금 지난 시각은 올해로 둔다.
    let reset = if reset < now - SignedDuration::from_hours(24) {
        parse(year + 1, date)?
    } else {
        reset
    };
    Ok(reset.as_second())
}
