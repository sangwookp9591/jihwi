use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use jihwi_core::worktree::{Repo, create_session_worktree, fetch, list_branches};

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
