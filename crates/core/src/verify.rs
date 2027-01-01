//! 사람이 정한 명령을 직접 실행해 작업이 끝났는지 확인한다. 모델의 말은 보지 않는다.

use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use crate::{living, provider::process::INTERNAL, session::signal};

const LIMIT: Duration = Duration::from_secs(15 * 60);
const KEEP: usize = 4000;
const GRACE: Duration = Duration::from_secs(1);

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

    /// 사람과 다음 시도가 볼 수 있게 적은 결과
    pub fn evidence(&self, command: &str) -> String {
        let code = self.code.map_or("없음".into(), |c| c.to_string());
        format!("$ {command}\n종료 코드 {code}\n{}", self.output)
    }
}

/// 걸린 시간과 시각을 빼면 같은 결과인지. 실패한 테스트의 수가 달라졌으면 나아진 것이다.
pub fn same_result(a: &str, b: &str) -> bool {
    timeless(a) == timeless(b)
}

fn timeless(text: &str) -> String {
    const UNITS: [&str; 9] = ["ms", "µs", "us", "ns", "s", "sec", "secs", "seconds", "초"];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        out += &rest[..at];
        rest = &rest[at..];
        // 줄 끝의 마침표는 수에 넣지 않는다.
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ':'));
        let number = rest[..end.unwrap_or(rest.len())].trim_end_matches(['.', ':']);
        let after = &rest[number.len()..];
        let unit = after.strip_prefix(' ').unwrap_or(after);
        let end = unit.find(|c: char| !c.is_alphabetic());
        let clock = number.matches(':').count() == 2;
        out += match clock || UNITS.contains(&&unit[..end.unwrap_or(unit.len())]) {
            true => "#",
            false => number,
        };
        rest = after;
    }
    out + rest
}

pub fn run(command: &str, cwd: &Path, stop: &AtomicBool) -> Result<Outcome> {
    // 사람이 터미널에 치던 명령을 그대로 쓰도록 로그인 셸의 PATH로 실행한다.
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let mut shell = Command::new(shell);
    shell
        .args(["-lc", &format!("exec 2>&1\n{command}")])
        .current_dir(cwd)
        .env(INTERNAL, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // 명령 안에서 CLI를 부를 수 있다.
    crate::session::own_plan(&mut shell);
    let (mut child, _living) = living::spawn(&mut shell).context("확인 명령을 실행할 수 없음")?;
    let mut stdout = child.stdout.take().context("출력을 읽을 수 없음")?;
    let kept: Arc<Mutex<Vec<u8>>> = Arc::default();
    let (closed, output_closed) = mpsc::channel();
    let keep = kept.clone();
    thread::spawn(move || {
        let mut buffer = [0; 8192];
        while let Ok(n @ 1..) = stdout.read(&mut buffer) {
            let mut kept = keep.lock().unwrap_or_else(PoisonError::into_inner);
            kept.extend_from_slice(&buffer[..n]);
            let extra = kept.len().saturating_sub(KEEP * 4);
            kept.drain(..extra);
        }
        closed.send(()).ok();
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
    // 명령이 뒤에 남긴 프로세스까지 끝낸다. 신호를 무시하면 강제로 끝낸다.
    let group = child.id();
    signal(group, "-TERM");
    if output_closed.recv_timeout(GRACE).is_err() {
        signal(group, "-KILL");
        // 묶음을 벗어난 프로세스가 출력을 쥐고 있어도 끝없이 기다리지 않는다.
        output_closed.recv_timeout(GRACE).ok();
    }
    let Some(status) = status else {
        // 출력을 먼저 닫고 신호를 무시하는 명령도 있다.
        signal(group, "-KILL");
        child.wait()?;
        if stop.load(Ordering::Acquire) {
            bail!("확인을 멈춤");
        }
        bail!("15분 안에 끝나지 않음");
    };
    let kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
    let output = String::from_utf8_lossy(&kept);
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

#[cfg(test)]
mod tests {
    use super::same_result;

    #[test]
    fn only_the_time_may_differ() {
        assert!(same_result(
            "12:03:55 1 failed in 0.52s",
            "12:04:10 1 failed in 1.3s"
        ));
        assert!(same_result("끝남. 3 ms", "끝남. 12 ms"));
        assert!(!same_result("3 failed in 1s", "1 failed in 1s"));
        assert!(!same_result("a.rs:3:10 틀림", "a.rs:9:10 틀림"));
        assert!(!same_result("3 suites", "4 suites"));
    }
}
