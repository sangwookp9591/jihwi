//! 로컬 기록을 읽기만 하는 수집기. 대화와 메시지 본문은 가져오지 않는다.

pub mod agy;
pub mod claude;
pub mod codex;
pub(crate) mod command;
pub mod orca;
pub mod process;

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    thread,
};

use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::{
    budget::Budget,
    model::{Batch, Fact},
    session::Provider,
};

/// `with_orca`가 false면 느린 Orca 기록을 건너뛴다. 이미 저장한 관계는 그대로 남는다.
/// `skip`에 든 프로바이더는 부르지 않는다.
pub fn scan(home: &Path, with_orca: bool, skip: &[Provider]) -> Result<Vec<Batch>> {
    let procs = process::processes()?;
    Ok(scan_with_procs(home, with_orca, skip, &procs))
}

/// 이미 읽어 둔 프로세스 목록을 재사용해 세션을 수집한다.
pub fn scan_with_procs(
    home: &Path,
    with_orca: bool,
    skip: &[Provider],
    procs: &process::Procs,
) -> Vec<Batch> {
    let mut profiles: BTreeSet<PathBuf> = procs
        .values()
        .filter_map(|p| p.env.get("CLAUDE_CONFIG_DIR"))
        .map(PathBuf::from)
        .collect();
    profiles.insert(home.join(".claude"));

    let mut batches = thread::scope(|s| {
        let mut handles: Vec<_> = profiles
            .iter()
            .filter(|p| p.is_dir() && !skip.contains(&Provider::Claude))
            .map(|p| {
                (
                    format!("claude:{}", p.display()),
                    s.spawn(|| claude::sessions(p)),
                )
            })
            .collect();
        if !skip.contains(&Provider::Codex) {
            handles.push((
                "codex".into(),
                s.spawn(|| codex::sessions(&home.join(".codex"), procs)),
            ));
        }
        if !skip.contains(&Provider::Agy) {
            handles.push(("agy".into(), s.spawn(|| agy::sessions(home, procs))));
        }
        let orca = s.spawn(move || if with_orca { orca::scan() } else { Vec::new() });
        let mut batches: Vec<_> = handles
            .into_iter()
            .map(|(source, h)| Batch {
                source,
                facts: join(h),
            })
            .collect();
        batches.extend(orca.join().unwrap_or_default());
        batches
    });
    for facts in batches.iter_mut().filter_map(|b| b.facts.as_mut().ok()) {
        process::drop_internal(procs, facts);
    }
    let sessions = sessions_by_pid(&batches);
    batches.push(Batch {
        source: "processes".into(),
        facts: Ok(process::process_links(procs, &sessions)),
    });
    batches
}

/// 구독별 남은 한도. 세션보다 느리고 드물게 바뀌므로 따로 읽는다.
pub fn budgets(skip: &[Provider]) -> Vec<(Provider, Result<Vec<Budget>>)> {
    let all = [
        (Provider::Claude, claude::budgets as fn() -> _),
        (Provider::Codex, codex::budgets),
        (Provider::Agy, agy::budgets),
    ];
    thread::scope(|s| {
        let running: Vec<_> = all
            .into_iter()
            .filter(|(provider, _)| !skip.contains(provider))
            .map(|(provider, read)| (provider, s.spawn(read)))
            .collect();
        running
            .into_iter()
            .map(|(provider, handle)| (provider, join(handle)))
            .collect()
    })
}

pub(crate) fn join<T>(handle: thread::ScopedJoinHandle<'_, Result<T>>) -> Result<T> {
    handle
        .join()
        .unwrap_or_else(|_| Err(anyhow!("수집기가 비정상 종료됨")))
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

pub(crate) fn text(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}
