//! 단계마다 git worktree를 따로 만들어 서로의 파일을 덮어쓰지 않게 한다.
//!
//! 사용자의 폴더는 사람이 합치기를 승인할 때까지 바뀌지 않는다. 브랜치를 만들지 않고
//! 커밋만 남기므로 사용자의 브랜치 목록도 그대로다.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repo {
    pub top: PathBuf,
    /// 고른 폴더가 저장소의 어디인지. 맨 위면 비어 있다.
    pub prefix: PathBuf,
    /// 시작할 때의 커밋
    pub base: String,
    pub branch: Option<String>,
    /// 커밋하지 않은 변경이 있었는지. 이 변경은 worktree에 들어가지 않는다.
    pub dirty: bool,
}

/// 단계가 일할 자리
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ground {
    pub cwd: PathBuf,
    /// 합치다 충돌해서 세션이 직접 합쳐야 하는 커밋
    pub conflicts: Vec<String>,
    /// 단계가 일을 시작할 때의 커밋. 저장소가 아니면 없다.
    pub start: Option<String>,
}

/// 단계가 남긴 커밋과 그 내용
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub commit: String,
    pub diff: String,
}

/// 사용자의 폴더에 합치다 만난 충돌
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clash {
    /// 충돌했을 때 사용자의 커밋
    pub head: String,
    pub files: Vec<String>,
}

fn git(dir: &Path, args: &[&str]) -> Result<Output> {
    let mut command = Command::new("git");
    // 다른 저장소를 가리키는 값을 물려받지 않는다.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        command.env_remove(name);
    }
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .stdin(Stdio::null())
        .output()
        .context("git 실행 불가")
}

fn ask(dir: &Path, args: &[&str]) -> Result<String> {
    let output = git(dir, args)?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        let error = error.trim();
        let said = String::from_utf8_lossy(&output.stdout);
        bail!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            if error.is_empty() { said.trim() } else { error }
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// 앱이 worktree 안에만 남기는 커밋. 사용자의 훅과 서명은 마지막에 합칠 때 적용된다.
const QUIET: [&str; 4] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "commit.gpgsign=false",
];

fn quietly(dir: &Path, args: &[&str]) -> Result<String> {
    ask(dir, &[&QUIET[..], args].concat())
}

fn contains(dir: &Path, commit: &str) -> Result<bool> {
    let output = git(dir, &["merge-base", "--is-ancestor", commit, "HEAD"])?;
    Ok(output.status.success())
}

impl Repo {
    /// git 저장소가 아니거나 커밋이 없으면 None
    pub fn find(cwd: &Path) -> Option<Self> {
        let top = PathBuf::from(ask(cwd, &["rev-parse", "--show-toplevel"]).ok()?);
        let base = ask(cwd, &["rev-parse", "--verify", "HEAD^{commit}"]).ok()?;
        Some(Self {
            prefix: ask(cwd, &["rev-parse", "--show-prefix"]).ok()?.into(),
            branch: ask(cwd, &["symbolic-ref", "--short", "-q", "HEAD"]).ok(),
            dirty: !ask(cwd, &["status", "--porcelain"]).ok()?.is_empty(),
            top,
            base,
        })
    }

    /// `folder`에 worktree가 없으면 만들고, 앞 단계의 커밋을 합친다.
    pub fn prepare(&self, folder: &Path, commits: &[String]) -> Result<Ground> {
        let path = folder.to_string_lossy();
        if !folder.exists() {
            if let Some(parent) = folder.parent() {
                std::fs::create_dir_all(parent)?;
            }
            quietly(
                &self.top,
                &["worktree", "add", "--detach", &path, &self.base],
            )?;
        }
        let mut conflicts = Vec::new();
        for commit in commits {
            if contains(folder, commit)? {
                continue;
            }
            if let Err(error) = quietly(folder, &["merge", "--no-edit", commit]) {
                // 충돌이 아닌 실패까지 세션에 떠넘기지 않는다.
                if git(folder, &["merge", "--abort"])?.status.success() {
                    conflicts.push(commit.clone());
                } else {
                    return Err(error);
                }
            }
        }
        let cwd = folder.join(&self.prefix);
        ensure!(
            cwd.is_dir(),
            "커밋된 폴더가 아님: {}",
            self.prefix.display()
        );
        let start = Some(ask(folder, &["rev-parse", "HEAD"])?);
        Ok(Ground {
            cwd,
            conflicts,
            start,
        })
    }

    /// 단계가 바꾼 것을 커밋으로 남긴다. `wanted`가 모두 합쳐져 있어야 한다.
    ///
    /// `start` 뒤의 변경을 함께 돌려준다. 세션이 직접 커밋한 변경도 빠지지 않는다.
    pub fn seal(
        &self,
        folder: &Path,
        title: &str,
        wanted: &[String],
        start: Option<&str>,
    ) -> Result<Sealed> {
        let open = ask(folder, &["diff", "--name-only", "--diff-filter=U"])?;
        ensure!(open.is_empty(), "충돌을 해결하지 않은 파일이 있음: {open}");
        ask(folder, &["add", "-A"])?;
        let merging = ask(folder, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok();
        let changed = !git(folder, &["diff", "--cached", "--quiet"])?
            .status
            .success();
        if changed || merging {
            quietly(folder, &["commit", "-q", "--allow-empty", "-m", title])?;
        }
        for commit in wanted {
            ensure!(
                contains(folder, commit)?,
                "앞 단계의 커밋 {commit}이 합쳐지지 않음"
            );
        }
        let commit = ask(folder, &["rev-parse", "HEAD"])?;
        let start = start.unwrap_or(&self.base);
        // 사용자의 git 설정이 출력 형식을 바꾸지 못하게 한다.
        let diff = ask(
            folder,
            &[
                "-c",
                "core.quotePath=false",
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--find-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                start,
                &commit,
            ],
        )?;
        Ok(Sealed { commit, diff })
    }

    /// 사용자의 폴더가 지금 가리키는 커밋
    pub fn head(&self) -> Result<String> {
        ask(&self.top, &["rev-parse", "HEAD"])
    }

    /// 합치면 바뀌는 양. 바뀐 것이 없으면 None
    pub fn summary(&self, commits: &[String]) -> Result<Option<String>> {
        let mut lines = Vec::new();
        for commit in commits {
            // 충돌을 푼 커밋에는 사용자의 변경도 들어 있어 갈라진 곳부터 잰다.
            let range = format!("HEAD...{commit}");
            let stat = ask(&self.top, &["diff", "--shortstat", &range])?;
            lines.extend(Some(stat).filter(|s| !s.is_empty()));
        }
        Ok((!lines.is_empty()).then(|| lines.join(", ")))
    }

    /// 사용자의 폴더에 합친다. `folder`에서 먼저 합쳐 보고, 충돌하면 사용자의 폴더는 건드리지 않는다.
    ///
    /// 커밋하지 않은 변경이 있는 폴더에서 충돌이 나면 git이 그 변경을 되살리지 못할 수 있다.
    /// 충돌했으면 그 내용을 돌려주고, 합쳤으면 None이다.
    pub fn merge(&self, commits: &[String], message: &str, folder: &Path) -> Result<Option<Clash>> {
        let now = ask(&self.top, &["symbolic-ref", "--short", "-q", "HEAD"]).ok();
        ensure!(
            now == self.branch,
            "작업을 시작한 브랜치({})가 아님",
            self.branch.as_deref().unwrap_or("없음")
        );
        let head = self.head()?;
        if folder.exists() {
            quietly(folder, &["checkout", "-q", "--detach", &head])?;
        } else {
            let path = folder.to_string_lossy();
            quietly(&self.top, &["worktree", "add", "--detach", &path, &head])?;
        }
        for commit in commits {
            if contains(folder, commit)? {
                continue;
            }
            if let Err(error) = quietly(folder, &["merge", "--no-edit", commit]) {
                let args = ["-c", "core.quotePath=false", "diff"];
                let open = [&args[..], &["--name-only", "--diff-filter=U"]].concat();
                let files = ask(folder, &open)?;
                git(folder, &["merge", "--abort"])?;
                // 충돌이 아닌 실패까지 세션에 맡기지 않는다.
                if files.is_empty() {
                    return Err(error);
                }
                return Ok(Some(Clash {
                    head,
                    files: files.lines().map(str::to_owned).collect(),
                }));
            }
        }
        let ready = ask(folder, &["rev-parse", "HEAD"])?;
        if ready != head {
            ask(&self.top, &["merge", "--no-ff", "-m", message, &ready])?;
        }
        Ok(None)
    }

    /// 작업에 쓴 worktree를 모두 지운다. 합치지 않은 변경은 사라진다.
    pub fn remove(&self, root: &Path) -> Result<()> {
        let Ok(entries) = std::fs::read_dir(root) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            let path = entry.path();
            ask(
                &self.top,
                &["worktree", "remove", "--force", &path.to_string_lossy()],
            )?;
        }
        std::fs::remove_dir(root).context("작업 폴더를 지울 수 없음")
    }
}
