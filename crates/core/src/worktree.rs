//! 단계마다 git worktree를 따로 만들어 서로의 파일을 덮어쓰지 않게 한다.
//!
//! 사용자의 폴더는 사람이 합치기를 승인할 때까지 바뀌지 않는다. 브랜치를 만들지 않고
//! 커밋만 남기므로 사용자의 브랜치 목록도 그대로다.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{SystemTime, UNIX_EPOCH},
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

fn is_ignored(repo_top: &Path, name: &str, is_dir: bool) -> bool {
    let query = if is_dir {
        format!("{name}/")
    } else {
        name.to_owned()
    };
    git(repo_top, &["check-ignore", "-q", "--", &query]).is_ok_and(|o| o.status.success())
}

fn should_link_env_entry(name: &str, is_dir: bool) -> bool {
    if is_dir {
        matches!(name, "node_modules" | ".venv" | "venv")
    } else {
        (name == ".env" || name.starts_with(".env."))
            && !matches!(name, ".env.example" | ".env.sample" | ".env.template")
    }
}

/// `.gitignore`에 든 환경 파일·의존성 폴더를 worktree에 심볼릭 링크로 잇는다.
/// 추적되는 파일이나 이미 있는 항목은 건드리지 않는다.
#[cfg(unix)]
pub fn link_env(source: &Path, worktree: &Path) {
    let Ok(entries) = std::fs::read_dir(source) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let is_dir = file_type.is_dir();
        if !should_link_env_entry(name_str, is_dir) {
            continue;
        }
        if !is_ignored(source, name_str, is_dir) {
            continue;
        }
        let dst = worktree.join(&name);
        if dst.exists() || dst.symlink_metadata().is_ok() {
            continue;
        }
        let _ = std::os::unix::fs::symlink(entry.path(), dst);
    }
}

#[cfg(not(unix))]
pub fn link_env(_source: &Path, _worktree: &Path) {}

/// worktree에 걸어 둔 무시 대상 심볼릭 링크를 찾는다.
/// `node_modules/`처럼 끝 슬래시가 붙은 `.gitignore` 규칙은 심볼릭 링크에 안 걸리므로
/// 커밋하기 전에 스테이지에서 빼야 한다.
fn linked_env_names(repo_top: &Path, worktree: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(worktree) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.file_type().ok()?;
            if !meta.is_symlink() {
                return None;
            }
            let name = entry.file_name().into_string().ok()?;
            let is_dir = entry.path().is_dir();
            if should_link_env_entry(&name, is_dir) && is_ignored(repo_top, &name, is_dir) {
                Some(name)
            } else {
                None
            }
        })
        .collect()
}

/// git 저장소의 로컬·원격 브랜치 항목
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub remote: bool,
    pub current: bool,
}

/// 저장소의 로컬 및 원격 브랜치 목록을 반환한다. git 저장소가 아니면 빈 목록.
pub fn list_branches(cwd: &Path) -> Vec<Branch> {
    if ask(cwd, &["rev-parse", "--show-toplevel"]).is_err() {
        return Vec::new();
    }
    let Ok(output) = git(
        cwd,
        &[
            "for-each-ref",
            "--format=%(HEAD)%09%(refname:short)%09%(refname)%09%(symref)",
            "refs/heads",
            "refs/remotes",
        ],
    ) else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut branches: Vec<Branch> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let head = parts.next()?;
            let name = parts.next()?;
            let full_ref = parts.next()?;
            let symref = parts.next().unwrap_or("");
            if !symref.is_empty() || name.is_empty() {
                return None;
            }
            Some(Branch {
                name: name.to_owned(),
                remote: full_ref.starts_with("refs/remotes/"),
                current: head == "*",
            })
        })
        .collect();
    branches.sort_by(|a, b| {
        b.current
            .cmp(&a.current)
            .then(a.remote.cmp(&b.remote))
            .then(a.name.cmp(&b.name))
    });
    branches
}

/// 원격 저장소의 최신 브랜치 정보를 가져온다.
pub fn fetch(cwd: &Path) -> Result<()> {
    ask(cwd, &["fetch", "--all", "--prune"])?;
    Ok(())
}

/// 원격에 있는 최신 커밋의 이름. 그대로 써야 하면 까닭도 돌려준다.
pub fn latest(cwd: &Path, base_ref: &str) -> (String, Option<String>) {
    let stay = |why: String| (base_ref.to_owned(), Some(why));
    if let Err(e) = fetch(cwd) {
        return stay(format!("원격을 읽지 못해 {base_ref}에서 시작함: {e:#}"));
    }
    // `HEAD`도 지금 브랜치의 원격을 찾는다. 원격 브랜치는 가져오기만 하면 최신이다.
    let query = match base_ref {
        "HEAD" => "@{upstream}".to_owned(),
        name => format!("{name}@{{upstream}}"),
    };
    let Ok(remote) = ask(cwd, &["rev-parse", "--abbrev-ref", &query]) else {
        return (base_ref.to_owned(), None);
    };
    match git(cwd, &["merge-base", "--is-ancestor", base_ref, &remote]) {
        Ok(output) if output.status.success() => (remote, None),
        _ => stay(format!("{remote}에 없는 커밋이 있어 {base_ref}에서 시작함")),
    }
}

/// `base` 뒤의 커밋, 커밋하지 않은 변경, 새 파일을 모두 담은 변경. 사용자의 인덱스는 건드리지 않는다.
/// 시작한 커밋 뒤로 저장소에 생긴 일. 앱이 git에 직접 묻는다.
pub fn since(cwd: &Path, base: &str) -> Result<String> {
    let new = ask(cwd, &["rev-list", &format!("{base}..HEAD")])?;
    let count = new.lines().count();
    let mut text = format!("일을 시작한 뒤 생긴 커밋: {count}개");
    if let Some(first) = new.lines().next() {
        let held = ask(cwd, &["branch", "--remotes", "--contains", first])?;
        text += match held.is_empty() {
            true => ". 원격 추적 브랜치에는 없음",
            false => ". 원격 추적 브랜치에 있음",
        };
    }
    if ask(cwd, &["remote"])?.is_empty() {
        text += ". 연결된 원격 저장소 없음";
    }
    Ok(text)
}

pub fn changes(cwd: &Path, base: Option<&str>) -> Result<String> {
    let repo = Repo::find(cwd).context("git 저장소가 아니라 변경을 읽지 못함")?;
    // 그사이 다른 브랜치로 옮겼으면 갈라진 곳부터 본다.
    let start = base.and_then(|b| ask(&repo.top, &["merge-base", b, "HEAD"]).ok());
    let start = start.unwrap_or_else(|| repo.base.clone());
    let index = PathBuf::from(ask(&repo.top, &["rev-parse", "--git-path", "index"])?);
    let mine = std::env::temp_dir().join(format!(
        "jihwi-index-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    let index = repo.top.join(index);
    if index.exists() {
        std::fs::copy(&index, &mine).context("git 인덱스를 읽지 못함")?;
    }
    let run = |args: &[&str]| -> Result<String> {
        let output = Command::new("git")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env("GIT_INDEX_FILE", &mine)
            .arg("-C")
            .arg(&repo.top)
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        ensure!(
            output.status.success(),
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let diff = run(&["add", "-A"]).and_then(|_| {
        run(&[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--find-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &start,
        ])
    });
    std::fs::remove_file(&mine).ok();
    diff
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Swept {
    pub removed: usize,
    /// 변경이나 합치지 않은 커밋이 있거나 쓰는 중이라 남긴 수
    pub kept: usize,
}

/// 새 작업용 worktree 가운데 다 합쳐졌고 쓰지 않는 것만 지운다.
pub fn sweep(grounds: &Path, busy: &[PathBuf]) -> Swept {
    let busy: Vec<PathBuf> = busy.iter().filter_map(|p| p.canonicalize().ok()).collect();
    let mut swept = Swept::default();
    let entries = std::fs::read_dir(grounds.join("sessions"));
    for entry in entries.into_iter().flatten().flatten() {
        let Ok(folder) = entry.path().canonicalize() else {
            continue;
        };
        if !folder.is_dir() {
            continue;
        }
        let used = busy.iter().any(|b| b.starts_with(&folder));
        if !used && remove_merged(&folder).is_ok() {
            swept.removed += 1;
        } else {
            swept.kept += 1;
        }
    }
    swept
}

fn remove_merged(folder: &Path) -> Result<()> {
    let repo = Repo::find(folder).context("git 저장소가 아님")?;
    ensure!(
        repo.top.canonicalize()? == folder && !repo.dirty,
        "변경이 남아 있음"
    );
    // 목록의 맨 앞은 언제나 원래 폴더다.
    let list = ask(folder, &["worktree", "list", "--porcelain"])?;
    let main = list
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("worktree "));
    let main = Path::new(main.context("원래 폴더를 알 수 없음")?);
    ensure!(main.canonicalize()? != folder, "원래 폴더는 지우지 않음");
    let here = git(main, &["merge-base", "--is-ancestor", &repo.base, "HEAD"])?;
    let pushed = || ask(main, &["branch", "-r", "--contains", &repo.base]);
    ensure!(
        here.status.success() || !pushed()?.is_empty(),
        "합치지 않은 커밋이 있음"
    );
    // `--force`가 없어 그사이 생긴 변경이 있으면 git이 거절한다.
    ask(main, &["worktree", "remove", &folder.to_string_lossy()])?;
    if let Some(branch) = repo.branch.filter(|b| b.starts_with("jihwi/")) {
        git(main, &["branch", "-d", &branch])?;
    }
    Ok(())
}

fn slugify(hint: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in hint.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 24 {
            break;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        "work".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// 지정한 브랜치/커밋(`base_ref`)을 기준으로 단일 세션용 git worktree를 만든다.
pub fn create_session_worktree(
    cwd: &Path,
    base_ref: &str,
    grounds: &Path,
    hint: &str,
) -> Result<PathBuf> {
    let repo = Repo::find(cwd).context("git 저장소가 아님")?;
    let commit = ask(
        &repo.top,
        &["rev-parse", "--verify", &format!("{base_ref}^{{commit}}")],
    )?;
    let slug = slugify(hint);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let repo_name = repo
        .top
        .file_name()
        .and_then(|n| n.to_str())
        .map(slugify)
        .unwrap_or_else(|| "repo".to_owned());
    let branch_name = format!("jihwi/{slug}-{stamp}");
    let dir_name = format!("{repo_name}-{slug}-{stamp}");
    let wt_dir = grounds.join("sessions").join(dir_name);
    if let Some(parent) = wt_dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    quietly(
        &repo.top,
        &[
            "worktree",
            "add",
            "-b",
            &branch_name,
            &wt_dir.to_string_lossy(),
            &commit,
        ],
    )?;
    link_env(&repo.top, &wt_dir);
    let session_cwd = wt_dir.join(&repo.prefix);
    if session_cwd.is_dir() {
        Ok(session_cwd)
    } else {
        Ok(wt_dir)
    }
}

/// 같은 저장소인지(워크트리 포함). 둘 다 git이 아니면 한쪽이 다른 쪽 안에 있는지
pub fn same_project(a: &Path, b: &Path) -> bool {
    let common = |dir: &Path| {
        let dir = ask(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .ok()?;
        PathBuf::from(dir).canonicalize().ok()
    };
    match (common(a), common(b)) {
        (None, None) => a.starts_with(b) || b.starts_with(a),
        (one, other) => one == other,
    }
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
        link_env(&self.top, folder);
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
        for name in linked_env_names(&self.top, folder) {
            let _ = git(
                folder,
                &["rm", "--cached", "-q", "--ignore-unmatch", "--", &name],
            );
        }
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

    /// 합치면 바뀌는 파일 목록과 증감 요약. 최대 40줄만 남긴다.
    pub fn diff_stat(&self, commits: &[String]) -> Result<Option<String>> {
        const MAX_LINES: usize = 40;
        let mut parts = Vec::new();
        for commit in commits {
            let range = format!("HEAD...{commit}");
            let stat = ask(
                &self.top,
                &[
                    "-c",
                    "core.quotePath=false",
                    "diff",
                    "--stat=72",
                    "--no-color",
                    &range,
                ],
            )?;
            if !stat.is_empty() {
                parts.push(stat);
            }
        }
        if parts.is_empty() {
            return Ok(None);
        }
        let joined = parts.join("\n---\n");
        let lines: Vec<&str> = joined.lines().collect();
        if lines.len() > MAX_LINES {
            let mut clipped = lines[..MAX_LINES].join("\n");
            clipped.push_str("\n... (이하 생략)");
            Ok(Some(clipped))
        } else {
            Ok(Some(joined))
        }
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
