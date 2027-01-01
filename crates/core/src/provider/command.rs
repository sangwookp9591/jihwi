//! 외부 명령을 시간 제한을 두고 실행한다.

use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::living;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
/// 한도 조회는 CLI가 서버에 접속하느라 10초를 넘기기도 한다. 뒤에서 가끔 돌므로 넉넉히 기다린다.
const BUDGET_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) fn run(command: &mut Command) -> Result<String> {
    let (ok, output, _) = execute(command, COMMAND_TIMEOUT)?;
    if !ok {
        bail!("{} 실행 실패", command.get_program().to_string_lossy());
    }
    Ok(output)
}

pub(crate) fn run_budget(command: &mut Command) -> Result<String> {
    let (ok, output, _) = execute(command, BUDGET_TIMEOUT)?;
    if !ok {
        bail!("{} 실행 실패", command.get_program().to_string_lossy());
    }
    Ok(output)
}

pub(crate) fn run_lenient(command: &mut Command) -> Result<String> {
    Ok(execute(command, COMMAND_TIMEOUT)?.1)
}

/// 성공했는지, 출력, 오류 출력. 네트워크를 쓰는 명령이라 넉넉히 기다린다.
pub(crate) fn run_said(command: &mut Command) -> Result<(bool, String, String)> {
    execute(command, BUDGET_TIMEOUT)
}

fn execute(command: &mut Command, timeout: Duration) -> Result<(bool, String, String)> {
    let program = command.get_program().to_string_lossy().into_owned();
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, _living) =
        living::spawn(command).with_context(|| format!("{program} 실행 불가"))?;
    let mut stdout = child.stdout.take().context("stdout 없음")?;
    let mut stderr = child.stderr.take().context("stderr 없음")?;
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        stdout.read_to_end(&mut out).map(|_| out)
    });
    let errors = thread::spawn(move || {
        let mut out = Vec::new();
        stderr.read_to_end(&mut out).map(|_| out)
    });
    let deadline = Instant::now() + timeout;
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
    let text = |reader: thread::JoinHandle<std::io::Result<Vec<u8>>>| {
        let out = reader
            .join()
            .map_err(|_| anyhow!("{program} 출력 읽기 실패"))??;
        anyhow::Ok(String::from_utf8_lossy(&out).into_owned())
    };
    Ok((status.success(), text(reader)?, text(errors)?))
}

/// 줄 단위 JSON을 주고받는 서버에 요청을 보내고 `id`가 맞는 응답을 돌려준다.
pub(crate) fn json_lines(command: &mut Command, requests: &[Value], id: u64) -> Result<Value> {
    let program = command.get_program().to_string_lossy().into_owned();
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let (mut child, _living) =
        living::spawn(command).with_context(|| format!("{program} 실행 불가"))?;
    let result = (|| {
        let mut stdin = child.stdin.take().context("stdin 없음")?;
        for request in requests {
            writeln!(stdin, "{request}")?;
        }
        let stdout = child.stdout.take().context("stdout 없음")?;
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + BUDGET_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = lines
                .recv_timeout(left)
                .map_err(|_| anyhow!("{program} 응답 없음"))?;
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            // 서버가 보내는 요청에도 id가 있으므로 method가 없는 것만 응답이다.
            if message["id"] == id && message.get("method").is_none() {
                if let Some(error) = message.get("error") {
                    bail!("{program} 오류: {error}");
                }
                return Ok(message["result"].clone());
            }
        }
    })();
    child.kill().ok();
    child.wait()?;
    result
}
