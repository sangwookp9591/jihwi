//! 프로세스 목록과 계보.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use super::command::run_lenient;
use crate::model::{Certainty, Fact, LinkKind};

#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub parent: Option<u32>,
    /// 실행 파일 이름. `codex`, `agy`처럼 CLI를 구분할 때 쓴다.
    pub name: String,
    pub env: HashMap<String, String>,
    /// `codex app-server`나 Antigravity 앱 공유 `language_server`로 띄웠는지
    pub server: bool,
    /// `Antigravity.app`의 공유 `language_server` 프로세스인지
    pub agy_app: bool,
}

/// 한도 조회처럼 Jihwi가 잠깐 띄운 프로세스에 붙이는 환경 변수. 세션으로 세지 않는다.
pub(crate) const INTERNAL: &str = "JIHWI_INTERNAL";

impl Proc {
    /// 여러 세션이 함께 쓰는 서버인지. Orca는 세션마다 서버를 따로 띄우므로 뺀다.
    pub fn shared_server(&self) -> bool {
        let orca = ["ORCA_AGENT_SESSION_ID", "ORCA_TERMINAL_HANDLE"];
        self.server && !orca.iter().any(|name| self.env.contains_key(*name))
    }
}

pub type Procs = HashMap<u32, Proc>;

pub(crate) fn extract_procs(system: &System) -> Procs {
    const KEEP: [&str; 4] = [
        "CLAUDE_CONFIG_DIR",
        "ORCA_TERMINAL_HANDLE",
        "ORCA_AGENT_SESSION_ID",
        INTERNAL,
    ];
    system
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
            let name = p
                .exe()
                .and_then(Path::file_name)
                .unwrap_or(p.name())
                .to_string_lossy()
                .into_owned();
            let agy_app = name == "language_server"
                && (p
                    .exe()
                    .is_some_and(|e| e.to_string_lossy().to_lowercase().contains("antigravity"))
                    || p.cmd()
                        .iter()
                        .any(|arg| arg.to_string_lossy().to_lowercase().contains("antigravity")));
            (
                pid.as_u32(),
                Proc {
                    parent: p.parent().map(Pid::as_u32),
                    name,
                    env,
                    server: agy_app || p.cmd().iter().any(|arg| arg == "app-server"),
                    agy_app,
                },
            )
        })
        .collect()
}

pub(crate) fn processes() -> Result<Procs> {
    let mut system = System::new().context("프로세스 목록을 읽을 수 없음")?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_environ(UpdateKind::Always)
            .with_cmd(UpdateKind::Always)
            .with_exe(UpdateKind::Always),
    );
    Ok(extract_procs(&system))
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

pub(crate) fn pids(procs: &Procs, name: &str) -> Vec<u32> {
    let mut pids: Vec<u32> = procs
        .iter()
        .filter(|(_, p)| p.name == name)
        .map(|(pid, _)| *pid)
        .collect();
    pids.sort_unstable();
    pids
}

/// 프로세스들이 열어 둔 파일을 (PID, 경로)로 돌려준다.
pub(crate) fn open_files(pids: &[u32]) -> Result<Vec<(u32, String)>> {
    if pids.is_empty() {
        return Ok(Vec::new());
    }
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    // lsof는 일부 PID가 사라지면 정상 결과를 내고도 실패 코드를 돌려준다.
    let output = run_lenient(std::process::Command::new("lsof").args(["-Fn", "-p", &list]))?;
    Ok(parse_open_files(&output))
}

pub fn parse_open_files(output: &str) -> Vec<(u32, String)> {
    let mut pid = 0;
    let mut files = Vec::new();
    for line in output.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().unwrap_or(0);
        } else if let Some(name) = line.strip_prefix('n') {
            files.push((pid, name.to_owned()));
        }
    }
    files
}

pub fn drop_internal(procs: &Procs, facts: &mut Vec<Fact>) {
    facts.retain(|fact| match fact {
        Fact::Node { pid: Some(pid), .. } => {
            !procs.get(pid).is_some_and(|p| p.env.contains_key(INTERNAL))
        }
        _ => true,
    });
}
