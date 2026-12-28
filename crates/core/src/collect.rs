//! 로컬 기록을 읽기만 하는 수집기. 대화와 메시지 본문은 가져오지 않는다.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsStr,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::model::{Batch, Certainty, Fact, LinkKind};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_PAGES: usize = 20;
const SUBAGENT_ACTIVE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub parent: Option<u32>,
    pub is_codex: bool,
    pub env: HashMap<String, String>,
}

pub type Procs = HashMap<u32, Proc>;

pub fn scan(home: &Path) -> Result<Vec<Batch>> {
    let procs = processes()?;
    let mut profiles: BTreeSet<PathBuf> = procs
        .values()
        .filter_map(|p| p.env.get("CLAUDE_CONFIG_DIR"))
        .map(PathBuf::from)
        .collect();
    profiles.insert(home.join(".claude"));

    let (claude, codex, orca) = thread::scope(|s| {
        let claude: Vec<_> = profiles
            .iter()
            .filter(|p| p.is_dir())
            .map(|p| (p, s.spawn(|| claude(p))))
            .collect();
        let codex = s.spawn(|| codex(&home.join(".codex"), &procs));
        let orca = [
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
        ];
        (
            claude
                .into_iter()
                .map(|(p, h)| Batch {
                    source: format!("claude:{}", p.display()),
                    facts: join(h),
                })
                .collect::<Vec<_>>(),
            Batch {
                source: "codex".into(),
                facts: join(codex),
            },
            orca.map(|(name, h)| Batch {
                source: name.into(),
                facts: join(h),
            }),
        )
    });

    let mut batches = claude;
    batches.push(codex);
    batches.extend(orca);
    let sessions = sessions_by_pid(&batches);
    batches.push(Batch {
        source: "processes".into(),
        facts: Ok(process_links(&procs, &sessions)),
    });
    Ok(batches)
}

fn join(handle: thread::ScopedJoinHandle<'_, Result<Vec<Fact>>>) -> Result<Vec<Fact>> {
    handle
        .join()
        .unwrap_or_else(|_| Err(anyhow!("수집기가 비정상 종료됨")))
}

fn processes() -> Result<Procs> {
    let mut system = System::new().context("프로세스 목록을 읽을 수 없음")?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_environ(UpdateKind::Always)
            .with_exe(UpdateKind::Always),
    );
    const KEEP: [&str; 3] = [
        "CLAUDE_CONFIG_DIR",
        "ORCA_TERMINAL_HANDLE",
        "ORCA_AGENT_SESSION_ID",
    ];
    Ok(system
        .processes()
        .iter()
        .map(|(pid, p)| {
            // 환경 변수에는 비밀 값이 있을 수 있으므로 필요한 이름만 남긴다.
            let env = p
                .environ()
                .iter()
                .filter_map(|e| e.to_str()?.split_once('='))
                .filter(|(k, v)| KEEP.contains(k) && !v.is_empty())
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
            let is_codex = p.exe().and_then(Path::file_name) == Some(OsStr::new("codex"));
            (
                pid.as_u32(),
                Proc {
                    parent: p.parent().map(Pid::as_u32),
                    is_codex,
                    env,
                },
            )
        })
        .collect())
}

fn sessions_by_pid(batches: &[Batch]) -> HashMap<u32, String> {
    batches
        .iter()
        .filter_map(|b| b.facts.as_ref().ok())
        .flatten()
        .filter_map(|f| match f {
            Fact::Node {
                address,
                pid: Some(pid),
                ..
            } => Some((*pid, address.clone())),
            _ => None,
        })
        .collect()
}

/// 프로세스 계보로 부모 세션을 찾고, Orca 주소를 세션에 연결한다.
pub fn process_links(procs: &Procs, sessions: &HashMap<u32, String>) -> Vec<Fact> {
    let mut facts = Vec::new();
    for (&pid, address) in sessions {
        let Some(proc) = procs.get(&pid) else {
            continue;
        };
        let ancestor = agent_ancestor(procs, sessions, pid);
        if let Some(parent) = ancestor {
            facts.push(Fact::Link {
                id: format!("process/{}/{address}", sessions[&parent]),
                from: sessions[&parent].clone(),
                to: address.clone(),
                kind: LinkKind::Spawned,
                certainty: Certainty::Confirmed,
                evidence: "프로세스 계보".into(),
                at: None,
            });
        }
        for (name, prefix) in [
            ("ORCA_TERMINAL_HANDLE", ""),
            ("ORCA_AGENT_SESSION_ID", "orca_session_id:"),
        ] {
            let Some(value) = proc.env.get(name) else {
                continue;
            };
            // 자식 에이전트는 부모의 환경 변수를 물려받으므로, 그 값의 주인은 부모다.
            if ancestor.and_then(|a| procs.get(&a)?.env.get(name)) == Some(value) {
                continue;
            }
            facts.push(Fact::Alias {
                address: format!("{prefix}{value}"),
                target: address.clone(),
            });
        }
    }
    facts
}

fn agent_ancestor(procs: &Procs, sessions: &HashMap<u32, String>, pid: u32) -> Option<u32> {
    let mut seen = HashSet::from([pid]);
    let mut current = procs.get(&pid)?.parent?;
    while seen.insert(current) {
        if sessions.contains_key(&current) && sessions[&current] != sessions[&pid] {
            return Some(current);
        }
        current = procs.get(&current)?.parent?;
    }
    None
}

fn claude(profile: &Path) -> Result<Vec<Fact>> {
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

fn codex(home: &Path, procs: &Procs) -> Result<Vec<Fact>> {
    let pids: Vec<String> = procs
        .iter()
        .filter(|(_, p)| p.is_codex)
        .map(|(pid, _)| pid.to_string())
        .collect();
    let open = if pids.is_empty() {
        HashMap::new()
    } else {
        open_rollouts(&pids)?
    };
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
            pid: Some(*pid),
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

fn open_rollouts(pids: &[String]) -> Result<HashMap<String, u32>> {
    // lsof는 일부 PID가 사라지면 정상 결과를 내고도 실패 코드를 돌려준다.
    let output = run_lenient(Command::new("lsof").args(["-Fn", "-p", &pids.join(",")]))?;
    Ok(parse_rollouts(&output))
}

pub fn parse_rollouts(output: &str) -> HashMap<String, u32> {
    let mut pid = 0;
    let mut open = HashMap::new();
    for line in output.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().unwrap_or(0);
        } else if let Some(name) = line.strip_prefix('n')
            && name.contains("/rollout-")
            && name.ends_with(".jsonl")
        {
            open.insert(name.to_owned(), pid);
        }
    }
    open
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
        facts.push(link(
            format!("message/{id}"),
            from,
            to,
            LinkKind::Messaged,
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

fn text(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn run(command: &mut Command) -> Result<String> {
    let (ok, output) = execute(command)?;
    if !ok {
        bail!("{} 실행 실패", command.get_program().to_string_lossy());
    }
    Ok(output)
}

fn run_lenient(command: &mut Command) -> Result<String> {
    Ok(execute(command)?.1)
}

fn execute(command: &mut Command) -> Result<(bool, String)> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("{program} 실행 불가"))?;
    let mut stdout = child.stdout.take().context("stdout 없음")?;
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        stdout.read_to_end(&mut out).map(|_| out)
    });
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            child.kill()?;
            child.wait()?;
            bail!("{program} 응답 시간 초과");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let output = reader
        .join()
        .map_err(|_| anyhow!("{program} 출력 읽기 실패"))??;
    Ok((
        status.success(),
        String::from_utf8_lossy(&output).into_owned(),
    ))
}
