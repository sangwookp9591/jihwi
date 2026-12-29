//! 밖에서 시작한 세션까지 끝내고, 이어받을 수 있는지 보고, 대화 기록을 지운다.
//!
//! 되돌리기 어려운 일이므로 화면에서 대상을 보여주고 확인받은 뒤에만 부른다.

use std::{
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};

use crate::{
    model::Fact,
    provider::{self, command::run},
    session::Provider,
};

const END_LIMIT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// 이어받을 대화 기록이 있는지 본다. 끝낸 뒤에 못 찾으면 늦으므로 먼저 부른다.
    CheckResume {
        address: String,
    },
    End {
        address: String,
        pid: Option<u32>,
    },
    Delete {
        address: String,
    },
}

/// `claude:<id>`처럼 세 CLI의 세션을 가리키는 주소를 나눈다.
pub fn session_id(address: &str) -> Option<(Provider, &str)> {
    let (name, id) = address.split_once(':')?;
    let provider = [Provider::Claude, Provider::Codex, Provider::Agy]
        .into_iter()
        .find(|p| p.name() == name)?;
    // 명령 옵션이나 경로로 읽힐 수 있는 값은 받지 않는다.
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let safe = !id.is_empty() && !id.starts_with('-') && id.chars().all(plain);
    safe.then_some((provider, id))
}

pub fn can_end(address: &str, pid: Option<u32>) -> bool {
    (session_id(address).is_some() && pid.is_some()) || is_terminal(address)
}

/// 데스크톱 앱이나 IDE 안에서 도는 세션. 프로세스를 함께 써서 하나만 끝낼 수 없다.
pub fn in_app(address: &str, pid: Option<u32>) -> bool {
    pid.is_none()
        && matches!(
            session_id(address),
            Some((Provider::Codex | Provider::Agy, _))
        )
}

fn is_terminal(address: &str) -> bool {
    address.starts_with("term_")
}

pub fn perform(job: &Job) -> Result<()> {
    let home = std::env::home_dir().context("홈 폴더를 찾을 수 없음")?;
    match job {
        Job::CheckResume { address } => match session_id(address) {
            Some((Provider::Claude, id)) => {
                claude_records(&home, id)?;
                Ok(())
            }
            Some(_) => Ok(()),
            None => bail!("이어받을 수 없는 세션"),
        },
        Job::End { address, pid } => end(&home, address, *pid),
        Job::Delete { address } => delete(&home, address),
    }
}

fn end(home: &Path, address: &str, pid: Option<u32>) -> Result<()> {
    if is_terminal(address) {
        run(Command::new("orca").args(["terminal", "close", "--terminal", address]))?;
        return Ok(());
    }
    let pid = pid.context("프로세스를 알 수 없음")?;
    // 화면을 본 뒤에 세션이 끝나고 PID가 다른 프로그램에 넘어갔을 수 있다.
    match current_pid(home, address)? {
        None => return Ok(()),
        Some(now) => ensure!(now == pid, "세션의 프로세스가 바뀌어 끝내지 않음"),
    }
    run(Command::new("/bin/kill").args(["-TERM", &pid.to_string()]))?;
    let started = Instant::now();
    while alive(pid) {
        ensure!(
            started.elapsed() < END_LIMIT,
            "종료를 요청했지만 아직 끝나지 않음 (PID {pid})"
        );
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn current_pid(home: &Path, address: &str) -> Result<Option<u32>> {
    let name = address.split(':').next().unwrap_or_default();
    for batch in provider::scan(home, false, &[])? {
        let facts = match batch.facts {
            Ok(facts) => facts,
            // 읽지 못한 것을 끝난 것으로 보면 안 된다.
            Err(e) if batch.source.starts_with(name) => return Err(e),
            Err(_) => continue,
        };
        for fact in facts {
            if let Fact::Node {
                address: a, pid, ..
            } = fact
                && a == address
            {
                return Ok(pid);
            }
        }
    }
    Ok(None)
}

fn delete(home: &Path, address: &str) -> Result<()> {
    match session_id(address).context("기록을 지울 수 없는 세션")? {
        (Provider::Claude, id) => {
            // 개별 삭제 명령이 없어 문서에 나온 기록 파일을 휴지통으로 옮긴다.
            let records = claude_records(home, id)?;
            run(Command::new("/usr/bin/trash").args(records))?;
        }
        (Provider::Codex, id) => {
            run(Command::new("codex").args(["delete", "--force", id]))?;
        }
        (Provider::Agy, id) => {
            run(Command::new("agy").args(["conversations", "clean", "--yes", id]))?;
        }
    }
    Ok(())
}

/// `projects/<프로젝트>/<세션>.jsonl`과 같은 이름의 폴더
pub fn claude_records(home: &Path, id: &str) -> Result<Vec<PathBuf>> {
    let root = std::env::var_os("CLAUDE_CONFIG_DIR").map_or(home.join(".claude"), PathBuf::from);
    let mut found = Vec::new();
    for project in std::fs::read_dir(root.join("projects"))?.flatten() {
        let transcript = project.path().join(format!("{id}.jsonl"));
        if transcript.is_file() {
            found.push(transcript);
            found.extend(Some(project.path().join(id)).filter(|p| p.is_dir()));
        }
    }
    ensure!(!found.is_empty(), "이 세션의 대화 기록을 찾을 수 없음");
    Ok(found)
}
