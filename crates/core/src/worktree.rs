//! 단계마다 git worktree를 따로 만들어 서로의 파일을 덮어쓰지 않게 한다.
//!
//! 사용자의 폴더는 사람이 합치기를 승인할 때까지 바뀌지 않는다. 브랜치를 만들지 않고
//! 커밋만 남기므로 사용자의 브랜치 목록도 그대로다.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    audit,
    diff::{self, DiffBundle},
    leak,
};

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
    /// 비밀값처럼 보이는 것이 든 파일. `commit`이 비어 있으면 커밋하지 않고 멈춘 것이다.
    pub leaks: Vec<String>,
    pub commit: String,
    pub diff: String,
    /// 완료 명령이 부를 수 있는 `package.json`
    pub packages: Vec<audit::Package>,
}

/// 사용자의 폴더에 합치지 못한 까닭
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clash {
    /// 충돌했을 때 사용자의 커밋
    pub head: String,
    pub files: Vec<String>,
    /// 충돌은 없지만 합친 상태에서 완료 명령이 실패했으면 그 결과
    #[serde(default)]
    pub why: String,
}

impl Clash {
    /// 한 줄로 적은 까닭
    pub fn reason(&self) -> String {
        match self.why.is_empty() {
            true => format!("충돌한 파일: {}", few(&self.files)),
            false => "합친 상태에서 완료 명령이 실패함".into(),
        }
    }
}

/// 이름이 많으면 앞의 몇 개만 적는다.
fn few(names: &[String]) -> String {
    const SHOWN: usize = 3;
    let shown = names[..names.len().min(SHOWN)].join(", ");
    match names.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} 외 {more}개"),
    }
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
        if name_str == "node_modules" && clone_folder(&entry.path(), &dst) {
            continue;
        }
        let _ = std::os::unix::fs::symlink(entry.path(), dst);
    }
}

/// 디스크를 더 쓰지 않는 복제본(APFS)을 만든다. 링크로 두면 한 세션의 설치가 다른 세션의 것을 바꾼다.
///
/// `.venv`는 안의 스크립트에 원래 경로가 적혀 있어 복제해도 나뉘지 않으므로 링크로 둔다.
#[cfg(target_os = "macos")]
fn clone_folder(from: &Path, to: &Path) -> bool {
    let copied = Command::new("/bin/cp")
        .args(["-c", "-R"])
        .args([from, to])
        .stdin(Stdio::null())
        .output();
    let ok = copied.is_ok_and(|o| o.status.success());
    if !ok {
        std::fs::remove_dir_all(to).ok();
    }
    ok
}

#[cfg(all(unix, not(target_os = "macos")))]
fn clone_folder(_from: &Path, _to: &Path) -> bool {
    false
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

/// PR을 올리는 원격
const ORIGIN: &str = "origin";

pub fn origin_url(folder: &Path) -> Result<String> {
    ask(folder, &["config", "--get", "remote.origin.url"])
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

/// 사용자의 git 설정이 출력 형식을 바꾸지 못하게 한다.
const DIFF: [&str; 9] = [
    "-c",
    "core.quotePath=false",
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--find-renames",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];
const LOG: [&str; 9] = [
    "-c",
    "core.quotePath=false",
    "log",
    "-p",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// 커밋하기 전에 비밀값을 어떻게 볼지
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hush {
    /// 사람이 이미 받아들인 것
    pub allowed: Vec<String>,
    /// 더 돌려보내지 않는다. 사람이 받아들일 수 있게 커밋하고 알린다.
    pub last: bool,
}

/// `git push`로 올라갈 커밋에서 비밀값처럼 보이는 것을 찾는다. 같은 명령에서 커밋도 하면 지금 변경도 본다.
pub fn leaks_to_push(cwd: &Path, command: &str) -> Result<Vec<String>> {
    // 처음 올리는 저장소의 긴 기록을 모두 읽느라 멈추지 않게 한다.
    const MOST: &str = "-n200";
    let range = [MOST, "--format=", "HEAD", "--not", "--remotes"];
    let mut text = ask(cwd, &[&LOG[..], &range].concat())?;
    if command.contains("commit") {
        text = format!("{text}\n{}", changes(cwd, None)?);
    }
    Ok(leak::leaks(&text))
}

/// `base` 뒤의 커밋, 커밋하지 않은 변경, 새 파일을 모두 담은 변경. 사용자의 인덱스는 건드리지 않는다.
pub fn changes(cwd: &Path, base: Option<&str>) -> Result<String> {
    let repo = Repo::find(cwd).context("git 저장소가 아니라 변경을 읽지 못함")?;
    // 그사이 다른 브랜치로 옮겼으면 갈라진 곳부터 본다.
    let start = base.and_then(|b| ask(&repo.top, &["merge-base", b, "HEAD"]).ok());
    let start = start.unwrap_or_else(|| repo.base.clone());
    with_all_staged(&repo.top, |run| {
        run(&[&DIFF[..], &["--cached", &start]].concat())
    })
}

/// 폴더의 현재 변경을 파일·줄 단위 diff로 읽는다.
pub fn cwd_diff(cwd: &Path, base: Option<&str>) -> Result<DiffBundle> {
    let raw = changes(cwd, base)?;
    Ok(diff::parse_unified_diff(&raw))
}

/// 지금 폴더의 파일을 모두 담은 임시 인덱스로 git을 부른다. 진짜 인덱스와 파일은 그대로다.
fn with_all_staged<T>(
    top: &Path,
    work: impl FnOnce(&dyn Fn(&[&str]) -> Result<String>) -> Result<T>,
) -> Result<T> {
    let index = top.join(ask(top, &["rev-parse", "--git-path", "index"])?);
    // 시각은 마이크로초까지만 달라지는 기기가 있어 동시에 부르면 이름이 겹친다.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mine = std::env::temp_dir().join(format!(
        "jihwi-index-{}-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if index.exists() {
        std::fs::copy(&index, &mine).context("git 인덱스를 읽지 못함")?;
    }
    let run = |args: &[&str]| -> Result<String> {
        let output = Command::new("git")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env("GIT_INDEX_FILE", &mine)
            .arg("-C")
            .arg(top)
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
    let done = run(&["add", "-A"]).and_then(|_| {
        for name in linked_env_names(top, top) {
            run(&["rm", "--cached", "-q", "--ignore-unmatch", "--", &name])?;
        }
        work(&run)
    });
    std::fs::remove_file(&mine).ok();
    done
}

/// 이 폴더가 든 작업 폴더의 맨 위. git을 부르지 않으므로 화면에서 불러도 된다.
pub fn root_of(folder: &Path) -> Option<PathBuf> {
    let folder = folder.canonicalize().ok()?;
    let root = folder.ancestors().find(|p| p.join(".git").exists());
    root.map(Path::to_owned)
}

/// 두 폴더에서 고치면 서로의 파일을 덮어쓸 수 있는지. 같은 저장소라도 worktree가 다르면 아니다.
pub fn same_ground(a: &Path, b: &Path) -> bool {
    match (root_of(a), root_of(b)) {
        (None, None) => {
            let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
            real(a) == real(b)
        }
        (one, other) => one == other,
    }
}

/// worktree들이 함께 쓰는 저장소
pub fn project_of(root: &Path) -> Option<PathBuf> {
    let git = root.join(".git");
    if git.is_dir() {
        return git.canonicalize().ok();
    }
    let text = std::fs::read_to_string(&git).ok()?;
    let own = root.join(text.trim().strip_prefix("gitdir:")?.trim());
    let common = std::fs::read_to_string(own.join("commondir")).ok()?;
    own.join(common.trim()).canonicalize().ok()
}

/// 갈라진 뒤 두 worktree가 모두 고친 파일
pub fn overlap(a: &Path, b: &Path) -> Result<Vec<String>> {
    let head = ask(b, &["rev-parse", "HEAD"])?;
    let split = ask(a, &["merge-base", "HEAD", &head])?;
    let touched = |root: &Path| -> Result<BTreeSet<String>> {
        let plain = ["-c", "core.quotePath=false"];
        let changed = ask(
            root,
            &[&plain[..], &["diff", "--name-only", &split]].concat(),
        )?;
        let new = ["ls-files", "--others", "--exclude-standard"];
        let new = ask(root, &[&plain[..], &new[..]].concat())?;
        let names = changed.lines().chain(new.lines());
        let linked = |n: &&str| !should_link_env_entry(n, true);
        Ok(names.filter(linked).map(str::to_owned).collect())
    };
    let (a, b) = (touched(a)?, touched(b)?);
    Ok(a.intersection(&b).cloned().collect())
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
    std::fs::remove_file(note_of(folder)).ok();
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

/// 커밋하지 않은 변경이 `from`에서 `to`로 가며 바뀌는 파일과 겹치면 그 이름을 알린다.
fn clear_of(top: &Path, from: &str, to: &str) -> Result<()> {
    let names = |args: &[&str]| -> Result<BTreeSet<String>> {
        let quiet = ["-c", "core.quotePath=false"];
        let names = ask(top, &[&quiet[..], args].concat())?;
        Ok(names.lines().map(str::to_owned).collect())
    };
    let mut mine = names(&["diff", "--name-only", "HEAD"])?;
    mine.extend(names(&["ls-files", "--others", "--exclude-standard"])?);
    let coming = names(&["diff", "--name-only", "--no-renames", from, to])?;
    let both: Vec<String> = mine.intersection(&coming).cloned().collect();
    ensure!(
        both.is_empty(),
        "원래 폴더에 커밋하지 않은 변경이 있는 파일과 겹칩니다: {}. 그 변경을 커밋하거나 치운 뒤 다시 하세요",
        few(&both)
    );
    Ok(())
}

/// 사용자의 폴더에 만든 합치기 커밋
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joined {
    pub top: PathBuf,
    pub prefix: PathBuf,
    pub branch: Option<String>,
    pub commit: String,
}

impl Joined {
    /// 완료 명령을 돌릴 폴더
    pub fn folder(&self) -> PathBuf {
        self.top.join(&self.prefix)
    }

    /// 완료 명령이 실패했을 때 다른 탓일 수 있는 것
    pub fn doubts(&self) -> Vec<String> {
        let mut doubts = Vec::new();
        let status = ask(&self.top, &["status", "--porcelain"]).unwrap_or_default();
        if !status.is_empty() {
            let count = status.lines().count();
            doubts.push(format!("커밋하지 않은 변경이 {count}개 있음"));
        }
        if ask(&self.top, &["rev-parse", "HEAD"]).is_ok_and(|head| head != self.commit) {
            doubts.push("합친 뒤에 다른 커밋이 더 들어옴".to_owned());
        }
        doubts
    }

    /// 합친 것을 되돌리는 커밋을 만든다. 기록은 지우지 않는다.
    ///
    /// `place`에서 먼저 되돌려 보므로, 안 되면 사용자의 폴더는 그대로다.
    pub fn undo(&self, place: &Path) -> Result<String> {
        let now = ask(&self.top, &["symbolic-ref", "--short", "-q", "HEAD"]).ok();
        ensure!(
            now == self.branch,
            "합친 브랜치({})가 아님",
            self.branch.as_deref().unwrap_or("없음")
        );
        ensure!(
            contains(&self.top, &self.commit)?,
            "합친 커밋이 이 브랜치에 없음"
        );
        let head = ask(&self.top, &["rev-parse", "HEAD"])?;
        let path = place.to_string_lossy();
        let clear = || {
            git(&self.top, &["worktree", "remove", "--force", &path]).ok();
        };
        clear();
        if let Some(parent) = place.parent() {
            std::fs::create_dir_all(parent)?;
        }
        quietly(&self.top, &["worktree", "add", "--detach", &path, &head])?;
        let undone = (|| {
            if let Err(error) = quietly(place, &["revert", "--no-edit", "-m", "1", &self.commit]) {
                let quiet = ["-c", "core.quotePath=false"];
                let open = ["diff", "--name-only", "--diff-filter=U"];
                let files = ask(place, &[&quiet[..], &open].concat())?;
                let files: Vec<String> = files.lines().map(str::to_owned).collect();
                ensure!(
                    files.is_empty(),
                    "그 뒤에 같은 곳을 고친 변경이 있어 되돌리지 못함: {}",
                    few(&files)
                );
                return Err(error);
            }
            let undo = ask(place, &["rev-parse", "HEAD"])?;
            clear_of(&self.top, &head, &undo)?;
            ask(&self.top, &["merge", "--ff-only", &undo])?;
            Ok(undo)
        })();
        clear();
        undone
    }

    /// 되돌린 작업을 그 worktree에 다시 살린다. 그래야 고친 뒤 합쳤을 때 모두 들어간다.
    ///
    /// git은 한 번 합친 커밋을 다시 합치지 않는다. 살리지 못하면 worktree는 그대로다.
    pub fn revive(&self, folder: &Path, undo: &str) -> Result<()> {
        ensure!(
            ask(folder, &["status", "--porcelain"])?.is_empty(),
            "커밋하지 않은 변경이 있음"
        );
        let start = ask(folder, &["rev-parse", "HEAD"])?;
        let revived = quietly(folder, &["merge", "--no-edit", undo])
            .and_then(|_| quietly(folder, &["revert", "--no-edit", undo]));
        if let Err(error) = revived {
            git(folder, &["reset", "-q", "--hard", &start])?;
            return Err(error);
        }
        Ok(())
    }
}

/// 세션용 worktree를 만든 곳. 결과를 여기로 합친다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Home {
    pub top: PathBuf,
    /// 세션이 일하는 폴더가 저장소의 어디인지
    pub prefix: PathBuf,
    /// 갈라져 나온 브랜치. 원격 브랜치나 커밋에서 시작했으면 없고, 앱이 합치지 않는다.
    pub branch: Option<String>,
    pub base: String,
    /// 시킨 일. 세션을 끝낸 뒤에도 무슨 작업인지 알 수 있게 한다.
    #[serde(default)]
    pub task: String,
}

/// worktree 옆에 두는 쪽지. 안에 두면 세션의 변경으로 보인다.
fn note_of(folder: &Path) -> PathBuf {
    folder.with_extension("json")
}

/// 앱이 세션용으로 만든 worktree이면 그 맨 위와 만든 곳
pub fn home_of(cwd: &Path, grounds: &Path) -> Option<(PathBuf, Home)> {
    let sessions = grounds.join("sessions");
    let name = cwd.strip_prefix(&sessions).ok()?.components().next()?;
    let folder = sessions.join(name);
    let note = std::fs::read(note_of(&folder)).ok()?;
    Some((folder, serde_json::from_slice(&note).ok()?))
}

/// worktree의 지금 내용을 담은 커밋. 세션의 브랜치와 파일은 바꾸지 않는다.
fn snapshot(folder: &Path, title: &str) -> Result<String> {
    let open = ask(folder, &["diff", "--name-only", "--diff-filter=U"])?;
    ensure!(open.is_empty(), "충돌을 해결하지 않은 파일이 있음: {open}");
    let head = ask(folder, &["rev-parse", "HEAD"])?;
    let merging = ask(folder, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).ok();
    let tree = with_all_staged(folder, |run| Ok(run(&["write-tree"])?.trim().to_owned()))?;
    let same = ask(folder, &["rev-parse", "HEAD^{tree}"])? == tree;
    if same && merging.is_none() {
        return Ok(head);
    }
    let mut args = vec!["commit-tree", &tree, "-p", &head];
    if let Some(other) = &merging {
        args.extend(["-p", other]);
    }
    args.extend(["-m", title]);
    ask(folder, &args)
}

impl Home {
    pub fn repo(&self) -> Repo {
        Repo {
            top: self.top.clone(),
            prefix: self.prefix.clone(),
            base: self.base.clone(),
            branch: self.branch.clone(),
            dirty: false,
        }
    }

    /// 합칠 것이 있으면 바뀌는 양
    pub fn pending(&self, folder: &Path, title: &str) -> Result<Option<String>> {
        let commit = snapshot(folder, title)?;
        self.repo().summary("HEAD", &[commit])
    }

    /// 합칠 코드의 파일·줄 단위 diff
    pub fn diff_bundle(&self, folder: &Path, title: &str) -> Result<DiffBundle> {
        let commit = snapshot(folder, title)?;
        self.repo().diff_bundle("HEAD", &[commit])
    }

    /// 세션을 끝낸 worktree에 합치지도 올리지도 않은 작업이 있으면 바뀌는 양
    pub fn left(&self, folder: &Path, title: &str) -> Result<Option<String>> {
        let commit = snapshot(folder, title)?;
        let pushed = ask(&self.top, &["branch", "-r", "--contains", &commit])?;
        if !pushed.is_empty() {
            return Ok(None);
        }
        self.repo().summary("HEAD", &[commit])
    }

    /// 합치지 않은 작업까지 worktree와 그 브랜치를 지운다. 되돌릴 수 없다.
    pub fn discard(&self, folder: &Path) -> Result<()> {
        let branch = ask(folder, &["symbolic-ref", "--short", "-q", "HEAD"]).ok();
        let path = folder.to_string_lossy();
        ask(&self.top, &["worktree", "remove", "--force", &path])?;
        if let Some(branch) = branch.filter(|b| b.starts_with("jihwi/")) {
            ask(&self.top, &["branch", "-D", &branch])?;
        }
        std::fs::remove_file(note_of(folder)).ok();
        Ok(())
    }

    /// `place`에서 먼저 합쳐 보고 `check`를 통과해야 원래 폴더에 합친다.
    ///
    /// 통과하지 못했으면 원래 폴더도 세션의 브랜치도 그대로다.
    pub fn land(
        &self,
        folder: &Path,
        title: &str,
        place: &Path,
        check: impl FnOnce(&Path) -> Result<Option<String>>,
    ) -> Result<Option<Clash>> {
        let repo = self.repo();
        let start = ask(folder, &["rev-parse", "HEAD"])?;
        let commit = snapshot(folder, title)?;
        // 그사이 세션이 커밋했으면 그 커밋을 지우지 않는다.
        let keep = || match ask(folder, &["rev-parse", "HEAD"])? == start {
            true => ask(folder, &["reset", "-q", &commit]).map(drop),
            false => Ok(()),
        };
        let clear = || {
            let path = place.to_string_lossy();
            git(&self.top, &["worktree", "remove", "--force", &path]).ok();
        };
        clear();
        if let Some(parent) = place.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let landed = (|| {
            let (head, ready) = match repo.rehearse(std::slice::from_ref(&commit), place)? {
                Ok(tried) => tried,
                Err(clash) => {
                    // 세션이 이어서 합칠 수 있게 하던 것을 그 브랜치에 남긴다.
                    keep()?;
                    return Ok(Some(clash));
                }
            };
            link_env(&self.top, place);
            if let Some(why) = check(&place.join(&self.prefix))? {
                keep()?;
                return Ok(Some(Clash {
                    head,
                    files: Vec::new(),
                    why,
                }));
            }
            repo.settle(&head, &ready, title)?;
            keep()?;
            Ok(None)
        })();
        clear();
        landed
    }
}

/// 지정한 브랜치/커밋(`base_ref`)을 기준으로 단일 세션용 git worktree를 만든다.
///
/// `onto`는 사람이 고른 브랜치다. 원격의 최신 커밋에서 시작해도 결과는 이 브랜치에 합친다.
pub fn create_session_worktree(
    cwd: &Path,
    base_ref: &str,
    onto: &str,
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
    let local = format!("refs/heads/{onto}");
    let branch = match onto {
        "HEAD" => repo.branch.clone(),
        name if ask(&repo.top, &["rev-parse", "-q", "--verify", &local]).is_ok() => {
            Some(name.to_owned())
        }
        _ => None,
    };
    let home = Home {
        top: repo.top.clone(),
        prefix: repo.prefix.clone(),
        branch,
        base: commit,
        task: hint.to_owned(),
    };
    std::fs::write(note_of(&wt_dir), serde_json::to_vec(&home)?)?;
    // 빈 경로를 붙이면 끝에 `/`가 남아 폴더 이름을 읽지 못한다.
    let session_cwd: PathBuf = wt_dir.join(&repo.prefix).components().collect();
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
        hush: &Hush,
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
        let start = start.unwrap_or(&self.base);
        // 커밋한 뒤에 지우면 기록에 남는다. 세션이 스스로 한 커밋도 본다.
        let staged = ask(folder, &[&DIFF[..], &["--cached"]].concat())?;
        let own = format!("{start}..HEAD");
        let past = ["--first-parent", "--no-merges", "--format=", &own];
        let past = ask(folder, &[&LOG[..], &past].concat())?;
        let mut leaks = leak::leaks(&format!("{staged}\n{past}"));
        leaks.retain(|l| !hush.allowed.contains(l));
        if !leaks.is_empty() && !hush.last {
            return Ok(Sealed {
                leaks,
                commit: String::new(),
                diff: String::new(),
                packages: Vec::new(),
            });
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
        let diff = ask(folder, &[&DIFF[..], &[start, &commit]].concat())?;
        let packages = self.packages(folder, start, &commit, &diff);
        Ok(Sealed {
            leaks,
            commit,
            diff,
            packages,
        })
    }

    /// 완료 명령을 실행하는 폴더의 `package.json`과 그사이 바뀐 것
    fn packages(&self, folder: &Path, start: &str, end: &str, diff: &str) -> Vec<audit::Package> {
        let own = self.prefix.join("package.json").display().to_string();
        let mut paths = BTreeSet::from([own]);
        let changed = audit::files(diff).into_iter().map(|f| f.path);
        let changed = changed.filter(|p| p.rsplit('/').next() == Some("package.json"));
        paths.extend(changed.map(str::to_owned));
        let read = |commit: &str, path: &str| {
            ask(folder, &["show", &format!("{commit}:{path}")]).unwrap_or_default()
        };
        paths
            .into_iter()
            .map(|path| audit::Package {
                before: read(start, &path),
                after: read(end, &path),
                path,
            })
            .filter(|p| !p.before.is_empty() || !p.after.is_empty())
            .collect()
    }

    /// 사용자의 폴더가 지금 가리키는 커밋
    pub fn head(&self) -> Result<String> {
        ask(&self.top, &["rev-parse", "HEAD"])
    }

    /// `before`에 있던 폴더에 방금 만든 합치기 커밋. 합친 것이 없으면 None
    pub fn joined(&self, before: &str) -> Option<Joined> {
        let parents = ask(&self.top, &["rev-list", "--parents", "-1", "HEAD"]).ok()?;
        let ids: Vec<&str> = parents.split(' ').collect();
        let [commit, first, _] = ids[..] else {
            return None;
        };
        (first == before).then(|| Joined {
            top: self.top.clone(),
            prefix: self.prefix.clone(),
            branch: self.branch.clone(),
            commit: commit.to_owned(),
        })
    }

    /// 합치면 바뀌는 양. 바뀐 것이 없으면 None
    pub fn summary(&self, from: &str, commits: &[String]) -> Result<Option<String>> {
        let mut lines = Vec::new();
        for commit in commits {
            // 충돌을 푼 커밋에는 사용자의 변경도 들어 있어 갈라진 곳부터 잰다.
            let range = format!("{from}...{commit}");
            let stat = ask(&self.top, &["diff", "--shortstat", &range])?;
            lines.extend(Some(stat).filter(|s| !s.is_empty()));
        }
        Ok((!lines.is_empty()).then(|| lines.join(", ")))
    }

    /// 합치면 바뀌는 파일 목록과 증감 요약. 최대 40줄만 남긴다.
    pub fn diff_stat(&self, from: &str, commits: &[String]) -> Result<Option<String>> {
        const MAX_LINES: usize = 40;
        let mut parts = Vec::new();
        for commit in commits {
            let range = format!("{from}...{commit}");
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

    /// 합치면 바뀌는 코드의 파일·줄 단위 diff
    pub fn diff_bundle(&self, from: &str, commits: &[String]) -> Result<DiffBundle> {
        let mut raw = String::new();
        for commit in commits {
            let range = format!("{from}...{commit}");
            let part = ask(&self.top, &[&DIFF[..], &[&range]].concat())?;
            if !part.is_empty() {
                if !raw.is_empty() {
                    raw.push('\n');
                }
                raw.push_str(&part);
            }
        }
        Ok(diff::parse_unified_diff(&raw))
    }

    /// 사용자의 폴더에 합친다. `folder`에서 먼저 합쳐 보고, 충돌하면 사용자의 폴더는 건드리지 않는다.
    ///
    /// 커밋하지 않은 변경이 있는 폴더에서 충돌이 나면 git이 그 변경을 되살리지 못할 수 있다.
    /// 충돌했으면 그 내용을 돌려주고, 합쳤으면 None이다.
    /// 그사이 사용자의 폴더에 다른 커밋이 들어왔으면 합친 상태에서 `check`도 통과해야 한다.
    pub fn merge(
        &self,
        commits: &[String],
        message: &str,
        folder: &Path,
        check: impl FnOnce(&Path) -> Result<Option<String>>,
    ) -> Result<Option<Clash>> {
        let (head, ready) = match self.rehearse(commits, folder)? {
            Ok(tried) => tried,
            Err(clash) => return Ok(Some(clash)),
        };
        // 시작한 곳 그대로면 단계마다 확인한 결과와 같다.
        if head != self.base && ready != head {
            link_env(&self.top, folder);
            if let Some(why) = check(&folder.join(&self.prefix))? {
                return Ok(Some(Clash {
                    head,
                    files: Vec::new(),
                    why,
                }));
            }
        }
        self.settle(&head, &ready, message)?;
        Ok(None)
    }

    /// 원격의 같은 브랜치 위에 결과를 커밋 하나로 얹어 새 브랜치 `name`으로 올린다.
    ///
    /// 사용자의 폴더와 브랜치는 건드리지 않는다. 겹치거나 `check`가 실패하면 올리지 않고 그 까닭을 돌려준다.
    pub fn offer(
        &self,
        commits: &[String],
        message: &str,
        folder: &Path,
        name: &str,
        check: impl FnOnce(&Path) -> Result<Option<String>>,
    ) -> Result<Result<String, Clash>> {
        let base = self.branch.as_deref();
        let base = base.context("브랜치에서 시작하지 않아 어디로 PR을 낼지 알 수 없음")?;
        let onto = format!("refs/remotes/{ORIGIN}/{base}");
        let refs = format!("+refs/heads/{base}:{onto}");
        ask(&self.top, &["fetch", "-q", ORIGIN, &refs])
            .with_context(|| format!("원격에서 {base} 브랜치를 읽지 못함"))?;
        // 이 작업이 시작한 곳까지의 커밋이 원격에 없으면 그것까지 함께 나간다.
        let own = ask(
            &self.top,
            &["rev-list", "--count", &format!("{onto}..{}", self.base)],
        )?;
        ensure!(
            own == "0",
            "원격의 {base}에 없는 커밋 {own}개 위에서 한 작업이라 그 커밋까지 올라감. {base}를 먼저 올리고 다시 하세요"
        );
        let head = ask(&self.top, &["rev-parse", &onto])?;
        let ready = match self.stack(&head, commits, folder)? {
            Ok(ready) => ready,
            Err(clash) => return Ok(Err(clash)),
        };
        let tree = format!("{ready}^{{tree}}");
        let same = ask(&self.top, &["diff", "--quiet", &head, &ready]).is_ok();
        ensure!(!same, "원격의 {base}와 다른 것이 없음");
        if head != self.base {
            link_env(&self.top, folder);
            if let Some(why) = check(&folder.join(&self.prefix))? {
                return Ok(Err(Clash {
                    head,
                    files: Vec::new(),
                    why,
                }));
            }
        }
        let range = [&DIFF[..], &[&head, &ready]].concat();
        let leaks = leak::leaks(&format!("{}\n{message}", ask(&self.top, &range)?));
        ensure!(
            leaks.is_empty(),
            "비밀값처럼 보이는 줄이 있어 올리지 않음: {}",
            leaks.join(", ")
        );
        let to = format!("refs/heads/{name}");
        // 올린 뒤 PR을 만들지 못해 다시 할 때는 같은 것을 또 올리지 않는다.
        let there = ask(&self.top, &["ls-remote", ORIGIN, &to])?;
        if let Some(there) = there.split_whitespace().next() {
            ask(&self.top, &["fetch", "-q", ORIGIN, &to])?;
            let is = |what: String| ask(&self.top, &["rev-parse", &what]);
            ensure!(
                is(format!("{there}^{{tree}}"))? == is(tree)?,
                "원격에 내용이 다른 {name} 브랜치가 이미 있음"
            );
            return Ok(Ok(there.to_owned()));
        }
        // 단계마다의 커밋에는 나중에 지운 것도 남아 있어 마지막 모습만 올린다.
        let commit = ask(
            &self.top,
            &["commit-tree", &tree, "-p", &head, "-m", message],
        )?;
        ask(
            &self.top,
            &["push", "-q", ORIGIN, &format!("{commit}:{to}")],
        )?;
        Ok(Ok(commit))
    }

    /// 올린 브랜치 `name`과 그것이 향하는 브랜치의 지금 커밋을 원격에서 읽는다.
    pub fn fetch_offered(&self, name: &str) -> Result<(String, String)> {
        let base = self
            .branch
            .as_deref()
            .context("PR이 향하는 브랜치를 알 수 없음")?;
        let read = |branch: &str| {
            ask(
                &self.top,
                &["fetch", "-q", ORIGIN, &format!("refs/heads/{branch}")],
            )
            .with_context(|| format!("원격에서 {branch} 브랜치를 읽지 못함"))?;
            ask(&self.top, &["rev-parse", "FETCH_HEAD"])
        };
        Ok((read(name)?, read(base)?))
    }

    /// 이미 올린 브랜치 `name`의 `head` 위에 고친 결과를 커밋 하나로 더 올린다.
    ///
    /// `onto`는 고칠 때 함께 합친 원격 커밋이다. 그사이 다른 커밋이 올라왔으면 덮어쓰지 않고 실패한다.
    pub fn offer_more(
        &self,
        commit: &str,
        head: &str,
        onto: &str,
        message: &str,
        name: &str,
    ) -> Result<String> {
        let range = [&DIFF[..], &[head, commit]].concat();
        let diff = ask(&self.top, &range)?;
        ensure!(!diff.is_empty(), "올린 것과 다른 것이 없음");
        // 원격에 이미 있는 줄까지 새로 적은 비밀값으로 보지 않는다.
        let known = leak::leaks(&ask(&self.top, &[&DIFF[..], &[head, onto]].concat())?);
        let mut leaks = leak::leaks(&format!("{diff}\n{message}"));
        leaks.retain(|l| !known.contains(l));
        ensure!(
            leaks.is_empty(),
            "비밀값처럼 보이는 줄이 있어 올리지 않음: {}",
            leaks.join(", ")
        );
        let tree = format!("{commit}^{{tree}}");
        let to = format!("refs/heads/{name}");
        let there = ask(&self.top, &["ls-remote", ORIGIN, &to])?;
        let there = there.split_whitespace().next().unwrap_or_default();
        if there != head {
            ensure!(!there.is_empty(), "원격에서 {name} 브랜치가 지워짐");
            ask(&self.top, &["fetch", "-q", ORIGIN, &to])?;
            let is = |what: &str| ask(&self.top, &["rev-parse", what]);
            // 올린 뒤 답을 받지 못했다가 다시 눌렀으면 이미 올라가 있다.
            ensure!(
                is(&format!("{there}^{{tree}}"))? == is(&tree)?,
                "그사이 PR에 다른 커밋이 올라와 덮어쓰지 않음"
            );
            return Ok(there.to_owned());
        }
        let mut args = vec!["commit-tree", &tree, "-p", head];
        if ask(&self.top, &["merge-base", "--is-ancestor", onto, head]).is_err() {
            args.extend(["-p", onto]);
        }
        args.extend(["-m", message]);
        let new = ask(&self.top, &args)?;
        ask(&self.top, &["push", "-q", ORIGIN, &format!("{new}:{to}")])?;
        Ok(new)
    }

    /// 원격에 올라간 같은 브랜치의 마지막 커밋에서 시작하게 한다. 읽지 못하면 지금 커밋 그대로다.
    pub fn from_origin(mut self) -> Self {
        let Some(branch) = self.branch.clone() else {
            return self;
        };
        let from = format!("refs/heads/{branch}");
        if ask(&self.top, &["fetch", "-q", ORIGIN, &from]).is_ok()
            && let Ok(head) = ask(&self.top, &["rev-parse", "FETCH_HEAD"])
        {
            self.base = head;
        }
        self
    }

    /// `folder`에서 합쳐 본다. 합쳐지면 사용자의 지금 커밋과 합친 커밋을 돌려준다.
    fn rehearse(
        &self,
        commits: &[String],
        folder: &Path,
    ) -> Result<Result<(String, String), Clash>> {
        let now = ask(&self.top, &["symbolic-ref", "--short", "-q", "HEAD"]).ok();
        ensure!(
            now == self.branch,
            "작업을 시작한 브랜치({})가 아님",
            self.branch.as_deref().unwrap_or("없음")
        );
        let head = self.head()?;
        let stacked = self.stack(&head, commits, folder)?;
        Ok(stacked.map(|ready| (head, ready)))
    }

    /// `folder`를 `head`에 두고 그 위에 합친다.
    fn stack(
        &self,
        head: &str,
        commits: &[String],
        folder: &Path,
    ) -> Result<Result<String, Clash>> {
        if folder.exists() {
            quietly(folder, &["checkout", "-q", "--detach", head])?;
        } else {
            let path = folder.to_string_lossy();
            quietly(&self.top, &["worktree", "add", "--detach", &path, head])?;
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
                return Ok(Err(Clash {
                    head: head.to_owned(),
                    files: files.lines().map(str::to_owned).collect(),
                    why: String::new(),
                }));
            }
        }
        Ok(Ok(ask(folder, &["rev-parse", "HEAD"])?))
    }

    /// 합쳐 본 커밋을 사용자의 폴더로 가져온다.
    fn settle(&self, head: &str, ready: &str, message: &str) -> Result<()> {
        ensure!(
            self.head()? == head,
            "합쳐 보는 사이 원래 폴더에 새 커밋이 생김. 다시 합치세요"
        );
        if ready != head {
            clear_of(&self.top, head, ready)?;
            ask(&self.top, &["merge", "--no-ff", "-m", message, ready])?;
        }
        Ok(())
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
