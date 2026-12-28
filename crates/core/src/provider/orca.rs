//! 선택적인 관측 출처. Orca를 거친 메시지와 작업자를 읽는다.

use std::{process::Command, thread};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::{command::run, join, text};
use crate::model::{Batch, Certainty, Fact, LinkKind};

const MAX_PAGES: usize = 20;

pub(crate) fn scan() -> Vec<Batch> {
    thread::scope(|s| {
        [
            (
                "orca-runs",
                s.spawn(|| {
                    orca(
                        &["orchestration", "run-list", "--limit", "100", "--full"],
                        runs,
                    )
                }),
            ),
            ("orca-workers", s.spawn(live_workers)),
            (
                "orca-messages",
                s.spawn(|| {
                    orca(
                        &["orchestration", "inbox", "--limit", "500", "--full"],
                        messages,
                    )
                }),
            ),
            (
                "orca-terminals",
                s.spawn(|| orca(&["terminal", "list"], terminals)),
            ),
        ]
        .map(|(name, handle)| Batch {
            source: name.into(),
            facts: join(handle),
        })
        .into()
    })
}

fn orca(args: &[&str], parse: fn(&Value) -> Vec<Fact>) -> Result<Vec<Fact>> {
    let mut facts = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut command = Command::new("orca");
        command.args(args).arg("--json");
        if let Some(cursor) = &cursor {
            command.args(["--cursor", cursor]);
        }
        let value: Value =
            serde_json::from_str(&run(&mut command)?).context("orca 출력 해석 실패")?;
        if value["ok"] != Value::Bool(true) {
            bail!("orca {} 실패: {}", args.join(" "), value["error"]);
        }
        let result = &value["result"];
        facts.extend(parse(result));
        cursor = text(result, "nextCursor").or_else(|| text(&result["page"], "nextCursor"));
        if cursor.is_none() {
            return Ok(facts);
        }
    }
    bail!("orca {} 결과가 {MAX_PAGES}쪽을 넘음", args.join(" "))
}

/// 해제된 작업자는 수천 건까지 쌓이고 살아 있는 세션과 이어지지 않으므로 읽지 않는다.
fn live_workers() -> Result<Vec<Fact>> {
    const STATES: [&str; 5] = [
        "active",
        "reclaimable",
        "retained",
        "release_pending",
        "release_unknown",
    ];
    thread::scope(|s| {
        let handles = STATES.map(|state| {
            s.spawn(move || {
                orca(
                    &[
                        "orchestration",
                        "worker-list",
                        "--terminal-state",
                        state,
                        "--limit",
                        "100",
                        "--full",
                    ],
                    workers,
                )
            })
        });
        let mut facts = Vec::new();
        for handle in handles {
            facts.extend(join(handle)?);
        }
        Ok(facts)
    })
}

fn rows<'a>(result: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    result[name].as_array().into_iter().flatten()
}

pub fn runs(result: &Value) -> Vec<Fact> {
    let mut facts = Vec::new();
    for row in rows(result, "runs") {
        let Some(id) = text(row, "id") else { continue };
        let address = format!("run:{id}");
        facts.push(Fact::Node {
            address: address.clone(),
            agent: "orca-run".into(),
            label: text(row, "objective").unwrap_or_else(|| id.clone()),
            state: "run".into(),
            cwd: None,
            pid: None,
            model: None,
        });
        if let Some(handle) = text(row, "coordinator_handle") {
            facts.push(link(
                format!("coordinator/{id}"),
                handle,
                address,
                LinkKind::Coordinates,
                Certainty::Confirmed,
                "run-list",
                None,
            ));
        }
    }
    facts
}

pub fn workers(result: &Value) -> Vec<Fact> {
    let mut facts = Vec::new();
    for row in rows(result, "workers") {
        let (Some(dispatch), Some(run)) = (text(row, "dispatchId"), text(row, "runId")) else {
            continue;
        };
        let address = format!("dispatch:{dispatch}");
        if let Some(handle) = text(row, "agentTerminalHandle") {
            facts.push(Fact::Alias {
                address: address.clone(),
                target: handle,
            });
        }
        facts.push(link(
            format!("worker/{dispatch}"),
            format!("run:{run}"),
            address,
            LinkKind::Spawned,
            Certainty::Confirmed,
            "worker-list",
            None,
        ));
    }
    facts
}

pub fn messages(result: &Value) -> Vec<Fact> {
    let mut facts = Vec::new();
    for row in rows(result, "messages") {
        let (Some(id), Some(from), Some(to)) = (
            text(row, "id"),
            text(row, "from_handle"),
            text(row, "to_handle"),
        ) else {
            continue;
        };
        let kind = text(row, "type").unwrap_or_else(|| "message".into());
        // Run에 일을 넘긴 세션이 그 Run의 조정자라는 기록은 없으므로 추정으로 둔다.
        if kind == "handoff"
            && to.starts_with("dispatch:")
            && let Some(run) = text(row, "run_id")
        {
            facts.push(link(
                format!("handoff/{from}/{run}"),
                from.clone(),
                format!("run:{run}"),
                LinkKind::Coordinates,
                Certainty::Inferred,
                "handoff 발신자",
                None,
            ));
        }
        let pending = kind == "question" && row["question_status"] == "pending";
        facts.push(link(
            format!("message/{id}"),
            from,
            to,
            if pending {
                LinkKind::Asks
            } else {
                LinkKind::Messaged
            },
            Certainty::Confirmed,
            &format!("inbox/{kind}"),
            text(row, "created_at"),
        ));
    }
    facts
}

pub fn terminals(result: &Value) -> Vec<Fact> {
    rows(result, "terminals")
        // 연결이 끊긴 터미널은 탭만 남은 것이므로 살아 있는 노드가 아니다.
        .filter(|row| row["connected"] == Value::Bool(true))
        .filter_map(|row| {
            Some(Fact::Node {
                address: text(row, "handle")?,
                agent: text(row, "agentIdentity").unwrap_or_else(|| "terminal".into()),
                label: text(row, "title").unwrap_or_default(),
                state: "connected".into(),
                cwd: text(row, "worktreePath"),
                pid: None,
                model: None,
            })
        })
        .collect()
}

fn link(
    id: String,
    from: String,
    to: String,
    kind: LinkKind,
    certainty: Certainty,
    evidence: &str,
    at: Option<String>,
) -> Fact {
    Fact::Link {
        id,
        from,
        to,
        kind,
        certainty,
        evidence: evidence.to_owned(),
        at,
    }
}
