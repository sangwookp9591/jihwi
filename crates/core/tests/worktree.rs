use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use jihwi_core::worktree::{
    Repo, Swept, changes, create_session_worktree, fetch, latest, list_branches, same_project,
    sweep,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("jihwi-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn init_repo(dir: &Path) -> Repo {
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
    fs::write(dir.join("app.txt"), "hello\n").unwrap();
    fs::write(dir.join(".env.public"), "PUBLIC=1\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "init"]);

    fs::write(dir.join(".env"), "SECRET=1\n").unwrap();
    fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
    fs::write(
        dir.join("node_modules/pkg/index.js"),
        "module.exports = 1;\n",
    )
    .unwrap();
    Repo::find(dir).unwrap()
}

#[test]
fn links_only_ignored_env_and_deps_and_keeps_originals_on_remove() {
    let root = TempDir::new("wt-env");
    let repo_dir = root.0.join("repo");
    let work_root = root.0.join("worktrees");
    let wt_dir = work_root.join("step-1");
    fs::create_dir_all(&repo_dir).unwrap();

    let repo = init_repo(&repo_dir);
    let ground = repo.prepare(&wt_dir, &[]).unwrap();

    #[cfg(unix)]
    {
        assert!(
            fs::symlink_metadata(wt_dir.join(".env"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            fs::symlink_metadata(wt_dir.join("node_modules"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        // .env.public은 gitignore 대상이 아니며 이미 추적된 파일이다.
        assert!(
            !fs::symlink_metadata(wt_dir.join(".env.public"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    fs::write(ground.cwd.join("app.txt"), "hello\nworld\n").unwrap();
    let sealed = repo
        .seal(&wt_dir, "step 1", &[], ground.start.as_deref())
        .unwrap();
    assert!(sealed.diff.contains("app.txt"));
    assert!(!sealed.diff.contains("SECRET=1"));
    assert!(!sealed.diff.contains("node_modules"));

    let stat = repo
        .diff_stat(std::slice::from_ref(&sealed.commit))
        .unwrap()
        .expect("diff_stat should exist");
    assert!(stat.contains("app.txt"), "{stat}");
    assert!(stat.contains("1 file changed"), "{stat}");

    repo.remove(&work_root).unwrap();
    assert_eq!(
        fs::read_to_string(repo_dir.join(".env")).unwrap(),
        "SECRET=1\n"
    );
    assert!(repo_dir.join("node_modules/pkg/index.js").exists());
}

#[test]
fn lists_local_and_remote_branches_and_creates_session_worktree() {
    let root = TempDir::new("wt-branch");
    let bare_dir = root.0.join("origin.git");
    let repo_dir = root.0.join("repo");
    let other_dir = root.0.join("other");
    let grounds = root.0.join("grounds");
    fs::create_dir_all(&bare_dir).unwrap();
    fs::create_dir_all(&repo_dir).unwrap();

    git(&bare_dir, &["init", "--bare", "-b", "main"]);
    let _repo = init_repo(&repo_dir);
    git(
        &repo_dir,
        &["remote", "add", "origin", bare_dir.to_str().unwrap()],
    );
    git(&repo_dir, &["push", "-u", "origin", "main"]);

    // 다른 클론에서 새 원격 브랜치를 올린다.
    git(
        &root.0,
        &[
            "clone",
            bare_dir.to_str().unwrap(),
            other_dir.to_str().unwrap(),
        ],
    );
    git(&other_dir, &["checkout", "-b", "feature/remote-one"]);
    fs::write(other_dir.join("remote.txt"), "from origin\n").unwrap();
    git(&other_dir, &["add", "remote.txt"]);
    git(&other_dir, &["commit", "-m", "remote change"]);
    git(&other_dir, &["push", "-u", "origin", "feature/remote-one"]);

    // fetch 전에는 원격 브랜치가 안 보이고, fetch 후에는 보여야 한다.
    assert!(
        !list_branches(&repo_dir)
            .iter()
            .any(|b| b.name == "origin/feature/remote-one")
    );
    fetch(&repo_dir).unwrap();

    let branches = list_branches(&repo_dir);
    assert_eq!(branches[0].name, "main");
    assert!(branches[0].current);
    assert!(!branches[0].remote);
    let remote = branches
        .iter()
        .find(|b| b.name == "origin/feature/remote-one")
        .expect("fetched remote branch should appear");
    assert!(remote.remote);
    assert!(!remote.current);
    assert!(!branches.iter().any(|b| b.name == "origin/HEAD"));

    // 원격 브랜치를 기준으로 세션 워크트리를 만든다.
    let wt_cwd = create_session_worktree(
        &repo_dir,
        "origin/feature/remote-one",
        &grounds,
        "Fix Remote Login!",
    )
    .unwrap();
    assert!(wt_cwd.is_dir());
    assert_eq!(
        fs::read_to_string(wt_cwd.join("remote.txt")).unwrap(),
        "from origin\n"
    );
    #[cfg(unix)]
    assert!(
        fs::symlink_metadata(wt_cwd.join(".env"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        list_branches(&repo_dir)
            .iter()
            .any(|b| b.name.starts_with("jihwi/fix-remote-login-"))
    );
    // 비-git 폴더에서는 빈 목록
    assert!(list_branches(&grounds).is_empty());
}

fn said(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output();
    String::from_utf8(output.unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned()
}

fn commit(dir: &Path, name: &str) {
    fs::write(dir.join(name), name).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", name]);
}

/// 원격과, 그것을 복제한 두 폴더. 둘 다 `main`을 따라간다.
fn cloned(temp: &TempDir) -> (PathBuf, PathBuf) {
    let (bare, a, b) = (temp.0.join("bare"), temp.0.join("a"), temp.0.join("b"));
    git(&temp.0, &["init", "-q", "--bare", "-b", "main", "bare"]);
    git(&temp.0, &["init", "-q", "-b", "main", "a"]);
    commit(&a, "one");
    git(&a, &["remote", "add", "origin", &bare.to_string_lossy()]);
    git(&a, &["push", "-q", "-u", "origin", "main"]);
    git(&temp.0, &["clone", "-q", "bare", "b"]);
    (a, b)
}

#[test]
fn latest_uses_the_remote_unless_work_would_be_lost() {
    let temp = TempDir::new("latest");
    let (a, b) = cloned(&temp);
    commit(&b, "two");
    git(&b, &["push", "-q"]);
    assert_eq!(latest(&a, "HEAD"), ("origin/main".into(), None));
    assert_eq!(said(&a, &["show", "origin/main:two"]), "two");
    assert_eq!(latest(&a, "origin/main").0, "origin/main");

    commit(&a, "mine");
    let (base, why) = latest(&a, "HEAD");
    assert_eq!(base, "HEAD", "올리지 않은 커밋을 빼놓지 않는다");
    assert!(why.unwrap().contains("없는 커밋"));

    git(&a, &["remote", "set-url", "origin", "/없는/곳"]);
    let (base, why) = latest(&a, "main");
    assert_eq!(base, "main");
    assert!(why.unwrap().contains("읽지 못해"));
}

#[test]
fn sweep_removes_only_merged_and_unused() {
    let temp = TempDir::new("sweep");
    let (a, _) = cloned(&temp);
    let grounds = temp.0.join("grounds");
    let make = |hint: &str| create_session_worktree(&a, "HEAD", &grounds, hint).unwrap();
    let (done, busy, dirty, ahead) = (make("done"), make("busy"), make("dirty"), make("ahead"));
    let merged = make("merged");
    fs::write(dirty.join("new"), "x").unwrap();
    commit(&ahead, "ahead");
    commit(&merged, "merged");
    let branch = said(&merged, &["branch", "--show-current"]);
    git(&a, &["merge", "-q", "--no-edit", &branch]);

    let swept = sweep(&grounds, std::slice::from_ref(&busy));
    assert_eq!(
        swept,
        Swept {
            removed: 2,
            kept: 3
        }
    );
    assert!(!done.exists() && !merged.exists());
    assert!(busy.exists() && dirty.join("new").exists() && ahead.join("ahead").exists());
    assert_eq!(said(&a, &["branch", "--list", &branch]), "");
    assert_eq!(
        said(&a, &["branch", "--list", "jihwi/*"]).lines().count(),
        3
    );
    assert_eq!(sweep(&temp.0.join("없음"), &[]), Swept::default());
}

#[test]
fn changes_cover_commits_edits_and_new_files_without_touching_the_index() {
    let temp = TempDir::new("changes");
    let (a, _) = cloned(&temp);
    let base = said(&a, &["rev-parse", "HEAD"]);
    assert_eq!(changes(&a, Some(&base)).unwrap(), "");
    commit(&a, "committed");
    fs::write(a.join("one"), "edited").unwrap();
    fs::write(a.join("fresh"), "new").unwrap();
    let before = said(&a, &["status", "--porcelain"]);
    let diff = changes(&a, Some(&base)).unwrap();
    for name in ["committed", "one", "fresh"] {
        assert!(diff.contains(&format!("b/{name}")), "{name}: {diff}");
    }
    assert!(!changes(&a, None).unwrap().contains("b/committed"));
    assert_eq!(said(&a, &["status", "--porcelain"]), before);
    assert!(changes(&temp.0, None).is_err());
}

#[test]
fn a_repository_inside_another_is_a_different_project() {
    let outer = TempDir::new("same-outer");
    init_repo(&outer.0);
    let (sub, inner) = (outer.0.join("src"), outer.0.join("vendor"));
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir_all(&inner).unwrap();
    init_repo(&inner);
    assert!(same_project(&outer.0, &sub));
    assert!(!same_project(&outer.0, &inner));
    let plain = TempDir::new("same-plain");
    assert!(!same_project(&outer.0, &plain.0));
}

#[test]
fn the_app_counts_commits_itself() {
    let folder = std::env::temp_dir().join(format!("jihwi-since-{}", std::process::id()));
    let (here, far) = (folder.join("here"), folder.join("far.git"));
    std::fs::create_dir_all(&here).unwrap();
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(&here)
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}");
        String::from_utf8(done.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "처음"]);
    let base = git(&["rev-parse", "HEAD"]);
    let since = || jihwi_core::worktree::since(&here, &base).unwrap();
    assert!(since().contains("커밋: 0개. 연결된 원격 저장소 없음"));
    git(&["init", "-q", "--bare", far.to_str().unwrap()]);
    git(&["remote", "add", "origin", far.to_str().unwrap()]);
    git(&["commit", "-q", "--allow-empty", "-m", "하나"]);
    assert!(since().ends_with("커밋: 1개. 원격 추적 브랜치에는 없음"));
    git(&["push", "-q", "origin", "HEAD:main"]);
    assert!(since().ends_with("커밋: 1개. 원격 추적 브랜치에 있음"));
    std::fs::remove_dir_all(&folder).unwrap();
}
