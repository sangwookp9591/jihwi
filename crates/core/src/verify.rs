//! 사람이 정한 명령을 직접 실행해 작업이 끝났는지 확인한다. 모델의 말은 보지 않는다.

use std::{
    io::Read,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use crate::provider::process::INTERNAL;

const LIMIT: Duration = Duration::from_secs(15 * 60);
const KEEP: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub code: Option<i32>,
    /// 출력의 끝부분
    pub output: String,
}

impl Outcome {
    pub fn passed(&self) -> bool {
        self.code == Some(0)
    }
}

pub fn run(command: &str, cwd: &Path, stop: &AtomicBool) -> Result<Outcome> {
    // 사람이 터미널에 치던 명령을 그대로 쓰도록 로그인 셸의 PATH로 실행한다.
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let mut child = Command::new(shell)
        .args(["-lc", &format!("exec 2>&1\n{command}")])
        .current_dir(cwd)
        .env(INTERNAL, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("확인 명령을 실행할 수 없음")?;
    let mut stdout = child.stdout.take().context("출력을 읽을 수 없음")?;
    let reader = thread::spawn(move || {
        let mut kept: Vec<u8> = Vec::new();
        let mut buffer = [0; 8192];
        while let Ok(n @ 1..) = stdout.read(&mut buffer) {
            kept.extend_from_slice(&buffer[..n]);
            let extra = kept.len().saturating_sub(KEEP * 4);
            kept.drain(..extra);
        }
        String::from_utf8_lossy(&kept).into_owned()
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if stop.load(Ordering::Acquire) || started.elapsed() > LIMIT {
            break None;
        }
        thread::sleep(Duration::from_millis(50));
    };
    // 명령이 뒤에 남긴 프로세스까지 끝내야 출력이 닫힌다.
    Command::new("/bin/kill")
        .args(["-TERM", "--", &format!("-{}", child.id())])
        .stderr(Stdio::null())
        .status()
        .ok();
    let Some(status) = status else {
        child.wait()?;
        if stop.load(Ordering::Acquire) {
            bail!("확인을 멈춤");
        }
        bail!("15분 안에 끝나지 않음");
    };
    let output = reader.join().unwrap_or_default();
    let skip = output.chars().count().saturating_sub(KEEP);
    Ok(Outcome {
        code: status.code(),
        output: output.chars().skip(skip).collect::<String>().trim().into(),
    })
}

/// 폴더에 있는 파일로 짐작한 테스트 명령. 사람이 보고 고친 뒤에만 실행한다.
pub fn suggest(cwd: &Path) -> Option<String> {
    let has = |name: &str| cwd.join(name).is_file();
    if has("Cargo.toml") {
        return Some("cargo test".into());
    }
    if has("go.mod") {
        return Some("go test ./...".into());
    }
    if has("package.json") {
        let package = std::fs::read_to_string(cwd.join("package.json")).ok()?;
        let package: serde_json::Value = serde_json::from_str(&package).ok()?;
        package["scripts"]["test"].as_str()?;
        let runner = [
            ("pnpm-lock.yaml", "pnpm test"),
            ("yarn.lock", "yarn test"),
            ("bun.lock", "bun run test"),
        ];
        let found = runner.iter().find(|(lock, _)| has(lock));
        return Some(found.map_or("npm test", |(_, command)| command).into());
    }
    has("pyproject.toml").then(|| "python3 -m pytest".into())
}
