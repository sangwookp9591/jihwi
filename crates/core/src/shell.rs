//! Dock에서 켠 앱은 터미널의 PATH를 물려받지 않아 CLI를 찾지 못한다. 빠진 폴더를 채운다.

use std::{
    ffi::OsStr,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use crate::{living, session::Provider, session::signal};

/// 공식 설치 방법이 쓰는 폴더. 여기 있으면 느린 셸을 부르지 않는다.
const COMMON: [&str; 3] = ["~/.local/bin", "/opt/homebrew/bin", "/usr/local/bin"];
/// 셸 설정에 따라 몇 초가 걸리기도 한다. 그동안 창이 뜨지 않으므로 오래 기다리지 않는다.
const LIMIT: Duration = Duration::from_secs(6);
const MARK: &str = "jihwi-path:";

fn finds_all(folders: &[PathBuf]) -> bool {
    let found = |p: Provider| folders.iter().any(|f| f.join(p.name()).is_file());
    Provider::ALL.into_iter().all(found)
}

fn add(folders: &mut Vec<PathBuf>, more: impl IntoIterator<Item = PathBuf>) {
    for folder in more {
        if folder.is_absolute() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
}

/// 세 CLI를 찾을 수 있게 채운 PATH. 이미 모두 찾으면 `None`이고 셸도 부르지 않는다.
/// 원래 있던 폴더의 순서는 바꾸지 않는다.
pub fn complete(path: &OsStr, home: &Path, shell: &OsStr) -> Option<Vec<PathBuf>> {
    let mut folders: Vec<PathBuf> = std::env::split_paths(path).collect();
    if finds_all(&folders) {
        return None;
    }
    let common = COMMON.map(|f| match f.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => f.into(),
    });
    let mut wide = folders.clone();
    add(&mut wide, common.clone());
    if !finds_all(&wide) {
        // 사용자가 정한 순서를 따르도록 셸의 답을 먼저 넣는다.
        add(&mut folders, ask(shell).unwrap_or_default());
    }
    add(&mut folders, common);
    Some(folders)
}

/// 터미널을 열었을 때의 PATH. `.zshrc`에만 적은 폴더도 있어 대화형 셸로 묻는다.
fn ask(shell: &OsStr) -> Option<Vec<PathBuf>> {
    let mut command = Command::new(shell);
    command
        .args(["-lic", &format!("printf '\\n{MARK}%s\\n' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let (mut child, _living) = living::spawn(&mut command).ok()?;
    let stdout = child.stdout.take()?;
    let (sender, lines) = mpsc::channel();
    // 설정이 띄운 데몬이 출력을 쥐고 있을 수 있어 끝이 아니라 표시한 줄을 기다린다.
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + LIMIT;
    let path = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match lines.recv_timeout(left) {
            Ok(line) => match line.strip_prefix(MARK) {
                Some(path) => break Some(std::env::split_paths(path).collect()),
                None => continue,
            },
            Err(_) => break None,
        }
    };
    signal(child.id(), "-KILL");
    child.wait().ok();
    path
}
