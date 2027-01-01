use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use jihwi_core::worktree::{
    Hush, Repo, Swept, changes, create_session_worktree, fetch, home_of, latest, list_branches,
    overlap, project_of, same_ground, same_project, sweep,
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
        assert!(wt_dir.join("node_modules/pkg/index.js").exists());
        #[cfg(target_os = "macos")]
        {
            fs::write(wt_dir.join("node_modules/pkg/index.js"), "바꿈").unwrap();
            let first = fs::read_to_string(repo_dir.join("node_modules/pkg/index.js")).unwrap();
            assert_eq!(
                first, "module.exports = 1;\n",
                "원래 폴더의 의존성은 그대로다"
            );
        }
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
        .seal(
            &wt_dir,
            "step 1",
            &[],
            ground.start.as_deref(),
            &Hush::default(),
        )
        .unwrap();
    assert!(sealed.diff.contains("app.txt"));
    assert!(!sealed.diff.contains("SECRET=1"));
    assert!(!sealed.diff.contains("node_modules"));

    let stat = repo
        .diff_stat("HEAD", std::slice::from_ref(&sealed.commit))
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
    let make = |hint: &str| create_session_worktree(&a, "HEAD", "HEAD", &grounds, hint).unwrap();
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

/// 저장소와 그 저장소에서 갈라진 세션용 worktree
fn session(root: &TempDir) -> (PathBuf, PathBuf, PathBuf) {
    let (repo, grounds) = (root.0.join("repo"), root.0.join("grounds"));
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let mine = create_session_worktree(&repo, "HEAD", "HEAD", &grounds, "work").unwrap();
    (repo, grounds, mine)
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn a_session_lands_only_after_the_check_passes_on_the_merged_tree() {
    let root = TempDir::new("land");
    let (repo, grounds, mine) = session(&root);
    let (folder, home) = home_of(&mine, &grounds).unwrap();
    assert_eq!(home.branch.as_deref(), Some("main"));
    assert_eq!(home.pending(&folder, "일").unwrap(), None);
    // 커밋한 것과 커밋하지 않은 것이 함께 합쳐진다.
    fs::write(mine.join("one.txt"), "1\n").unwrap();
    git(&mine, &["add", "."]);
    git(&mine, &["commit", "-qm", "one"]);
    fs::write(mine.join("two.txt"), "2\n").unwrap();
    let pending = home.pending(&folder, "일").unwrap().unwrap();
    assert!(pending.contains("2 files"), "{pending}");
    assert!(
        changes(&mine, None).unwrap().contains("two.txt"),
        "세션의 변경은 그대로 있다"
    );
    // 그사이 원래 폴더에 다른 커밋이 들어왔다.
    fs::write(repo.join("other.txt"), "x\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "other"]);

    let place = grounds.join("landing");
    let failed = home.land(&folder, "일", &place, |at| {
        assert!(at.join("other.txt").exists() && at.join("two.txt").exists());
        assert!(at.join("node_modules/pkg").exists());
        Ok(Some("시험 실패".into()))
    });
    let failed = failed.unwrap().unwrap();
    assert_eq!((&failed.why[..], failed.files.len()), ("시험 실패", 0));
    assert!(!repo.join("one.txt").exists() && !place.exists());

    let done = home.land(&folder, "일", &place, |_| Ok(None)).unwrap();
    assert_eq!(done, None);
    assert_eq!(read(repo.join("two.txt")), "2\n");
    assert!(!Repo::find(&mine).unwrap().dirty);
    assert_eq!(home.pending(&folder, "일").unwrap(), None);
    assert_eq!(sweep(&grounds, &[]).removed, 1);
    assert_eq!(fs::read_dir(grounds.join("sessions")).unwrap().count(), 0);
}

#[test]
fn a_clash_leaves_the_folder_alone_and_the_session_can_merge() {
    let root = TempDir::new("land-clash");
    let (repo, grounds, mine) = session(&root);
    let (folder, home) = home_of(&mine, &grounds).unwrap();
    fs::write(mine.join("app.txt"), "세션\n").unwrap();
    fs::write(repo.join("app.txt"), "사람\n").unwrap();
    git(&repo, &["commit", "-qam", "mine"]);
    let place = grounds.join("landing");
    let landed = home.land(&folder, "일", &place, |_| {
        panic!("합치지 못하면 실행하지 않는다")
    });
    let clash = landed.unwrap().expect("충돌해야 한다");
    assert_eq!(clash.files, ["app.txt"]);
    assert_eq!(read(repo.join("app.txt")), "사람\n");
    assert_eq!(read(mine.join("app.txt")), "세션\n");
    assert!(
        !Repo::find(&mine).unwrap().dirty,
        "바로 git merge를 할 수 있다"
    );
    // 세션이 합치는 중이면 풀기 전에는 합치지 않는다.
    let mut merge = Command::new("git");
    merge
        .arg("-C")
        .arg(&mine)
        .args(["merge", "-q", &clash.head]);
    assert!(!merge.status().unwrap().success());
    assert!(home.pending(&folder, "일").is_err());
    fs::write(mine.join("app.txt"), "사람과 세션\n").unwrap();
    git(&mine, &["add", "."]);
    let done = home.land(&folder, "일", &place, |_| Ok(None)).unwrap();
    assert_eq!(done, None);
    assert_eq!(read(repo.join("app.txt")), "사람과 세션\n");
}

#[test]
fn another_branch_is_never_merged_into() {
    let root = TempDir::new("land-branch");
    let (repo, grounds, mine) = session(&root);
    let (folder, home) = home_of(&mine, &grounds).unwrap();
    fs::write(mine.join("one.txt"), "1\n").unwrap();
    git(&repo, &["checkout", "-qb", "next"]);
    let place = grounds.join("landing");
    let landed = home.land(&folder, "일", &place, |_| Ok(None));
    assert!(landed.unwrap_err().to_string().contains("main"));
    assert!(!repo.join("one.txt").exists());
}

#[test]
fn worktrees_are_apart_but_report_the_same_edited_files() {
    let root = TempDir::new("ground");
    let (repo, grounds, one) = session(&root);
    let two = create_session_worktree(&repo, "HEAD", "HEAD", &grounds, "two").unwrap();
    fs::create_dir_all(repo.join("sub")).unwrap();
    assert!(same_ground(&repo, &repo.join("sub")));
    assert!(!same_ground(&repo, &one) && !same_ground(&one, &two));
    assert!(!same_ground(&repo, &root.0) && same_ground(&root.0, &root.0));
    let project = project_of(&repo).unwrap();
    assert_eq!(project_of(&one).as_ref(), Some(&project));
    assert_eq!(project_of(&two).as_ref(), Some(&project));

    fs::write(one.join("app.txt"), "하나\n").unwrap();
    fs::write(one.join("only.txt"), "").unwrap();
    assert!(overlap(&one, &two).unwrap().is_empty());
    fs::write(two.join("app.txt"), "둘\n").unwrap();
    git(&two, &["commit", "-qam", "two"]);
    assert_eq!(overlap(&one, &two).unwrap(), ["app.txt"]);
}

#[test]
fn uncommitted_work_on_the_same_file_is_named_before_merging() {
    let root = TempDir::new("land-dirty");
    let (repo, grounds, mine) = session(&root);
    let (folder, home) = home_of(&mine, &grounds).unwrap();
    fs::write(mine.join("app.txt"), "세션\n").unwrap();
    fs::write(mine.join("새 파일.txt"), "세션\n").unwrap();
    fs::write(repo.join("app.txt"), "사람\n").unwrap();
    fs::write(repo.join("새 파일.txt"), "사람\n").unwrap();
    let place = grounds.join("landing");
    let why = home.land(&folder, "일", &place, |_| Ok(None)).unwrap_err();
    let why = why.to_string();
    assert!(
        why.contains("app.txt, 새 파일.txt") && why.contains("커밋하지 않은"),
        "{why}"
    );
    assert_eq!(read(repo.join("app.txt")), "사람\n");
    // 겹치지 않는 변경은 막지 않는다.
    fs::remove_file(repo.join("새 파일.txt")).unwrap();
    git(&repo, &["checkout", "-q", "app.txt"]);
    fs::write(repo.join("mine.txt"), "사람\n").unwrap();
    let done = home.land(&folder, "일", &place, |_| Ok(None)).unwrap();
    assert_eq!(done, None);
    assert_eq!(read(repo.join("app.txt")), "세션\n");
}

#[test]
fn a_merge_can_be_undone_and_the_work_merged_again() {
    let root = TempDir::new("undo");
    let (repo, grounds, mine) = session(&root);
    let (folder, home) = home_of(&mine, &grounds).unwrap();
    assert_eq!(home.task, "work");
    let place = grounds.join("landing");
    let land = || {
        let before = home.repo().head().unwrap();
        assert_eq!(
            home.land(&folder, "일", &place, |_| Ok(None)).unwrap(),
            None
        );
        home.repo().joined(&before)
    };
    fs::write(mine.join("one.txt"), "1\n").unwrap();
    let joined = land().expect("합친 커밋이 있다");
    assert_eq!(home.repo().joined(&joined.commit), None);

    // 관계없는 사람의 변경은 그대로 두고 되돌린다.
    fs::write(repo.join("mine.txt"), "사람\n").unwrap();
    assert_eq!(joined.doubts(), ["커밋하지 않은 변경이 1개 있음"]);
    let undo = joined.undo(&place).unwrap();
    assert!(!repo.join("one.txt").exists() && !place.exists());
    assert_eq!(read(repo.join("mine.txt")), "사람\n");

    // 살려 두지 않으면 앞에서 합친 파일은 다시 들어오지 않는다.
    joined.revive(&folder, &undo).unwrap();
    assert!(mine.join("one.txt").exists());
    assert!(home.pending(&folder, "일").unwrap().is_some());
    fs::write(mine.join("two.txt"), "2\n").unwrap();
    land().unwrap();
    assert!(repo.join("one.txt").exists() && repo.join("two.txt").exists());
}

#[test]
fn an_undo_that_cannot_be_done_changes_nothing() {
    let root = TempDir::new("undo-stuck");
    let (repo, grounds, mine) = session(&root);
    let (folder, home) = home_of(&mine, &grounds).unwrap();
    let place = grounds.join("landing");
    fs::write(mine.join("app.txt"), "세션\n").unwrap();
    let before = home.repo().head().unwrap();
    home.land(&folder, "일", &place, |_| Ok(None)).unwrap();
    let joined = home.repo().joined(&before).unwrap();

    fs::write(repo.join("app.txt"), "고치는 중\n").unwrap();
    let why = joined.undo(&place).unwrap_err().to_string();
    assert!(
        why.contains("커밋하지 않은") && why.contains("app.txt"),
        "{why}"
    );
    assert_eq!(read(repo.join("app.txt")), "고치는 중\n");

    git(&repo, &["commit", "-qam", "그 뒤"]);
    let head = home.repo().head().unwrap();
    let why = joined.undo(&place).unwrap_err().to_string();
    assert!(
        why.contains("그 뒤에 같은 곳을") && why.contains("app.txt"),
        "{why}"
    );
    assert_eq!(home.repo().head().unwrap(), head);
    assert!(Repo::find(&repo).is_some_and(|r| !r.dirty) && !place.exists());

    git(&repo, &["checkout", "-qb", "other"]);
    assert!(
        joined.undo(&place).is_err(),
        "다른 브랜치는 건드리지 않는다"
    );
}

#[test]
fn work_left_after_a_session_is_found_until_merged_pushed_or_discarded() {
    let root = TempDir::new("left");
    let (repo, grounds, mine) = session(&root);
    let (folder, home) = home_of(&mine, &grounds).unwrap();
    let left = || home.left(&folder, "일").unwrap().is_some();
    assert!(!left());
    fs::write(mine.join("one.txt"), "1\n").unwrap();
    assert!(left());

    let far = root.0.join("far.git");
    fs::create_dir_all(&far).unwrap();
    git(&far, &["init", "-q", "--bare"]);
    git(&repo, &["remote", "add", "origin", &far.to_string_lossy()]);
    git(&mine, &["add", "."]);
    git(&mine, &["commit", "-qm", "일"]);
    assert!(left());
    git(&mine, &["push", "-q", "origin", "HEAD"]);
    assert!(!left(), "올린 것은 잊은 것이 아니다");

    fs::write(mine.join("two.txt"), "2\n").unwrap();
    assert!(left());
    home.discard(&folder).unwrap();
    assert!(!folder.exists() && home_of(&mine, &grounds).is_none());
    assert_eq!(fs::read_dir(grounds.join("sessions")).unwrap().count(), 0);
}

/// 주소는 GitHub이고 실제로는 옆 폴더인 원격을 둔 저장소
fn with_remote(root: &Path) -> (PathBuf, PathBuf) {
    let (repo, far) = (root.join("repo"), root.join("far.git"));
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    git(root, &["init", "-q", "--bare", "-b", "main", "far.git"]);
    let to = format!("url.{}.insteadOf", far.display());
    let url = "https://github.com/acme/shop.git";
    git(&repo, &["config", &to, url]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["remote", "add", "origin", url]);
    git(&repo, &["push", "-q", "origin", "main"]);
    (repo, far)
}

fn step(repo: &Repo, folder: &Path, file: &str, text: &str) -> String {
    let ground = repo.prepare(folder, &[]).unwrap();
    fs::write(ground.cwd.join(file), text).unwrap();
    let hush = Hush {
        allowed: Vec::new(),
        last: true,
    };
    let sealed = repo.seal(folder, "단계", &[], None, &hush).unwrap();
    sealed.commit
}

#[test]
fn work_is_offered_as_one_commit_on_a_new_branch() {
    let root = TempDir::new("offer");
    let (dir, far) = with_remote(&root.0);
    assert_eq!(jihwi_core::github::repo_of(&dir).unwrap(), "acme/shop");
    let repo = Repo::find(&dir).unwrap();
    let commit = step(&repo, &root.0.join("w/a"), "a.txt", "a\n");
    let before = said(&dir, &["rev-parse", "HEAD"]);
    let offer = || {
        let place = root.0.join("w/offer");
        repo.offer(
            std::slice::from_ref(&commit),
            "제목 (#3)",
            &place,
            "jihwi/issue-3-1",
            |_| panic!("시작한 곳 그대로면 다시 확인하지 않는다"),
        )
    };
    let head = offer().unwrap().unwrap();
    assert_eq!(said(&far, &["rev-parse", "jihwi/issue-3-1"]), head);
    let log = ["log", "--format=%s", "main..jihwi/issue-3-1"];
    assert_eq!(said(&far, &log), "제목 (#3)");
    assert_eq!(said(&far, &["show", "jihwi/issue-3-1:a.txt"]), "a");
    // PR을 만들지 못해 다시 눌러도 같은 브랜치를 쓴다.
    assert_eq!(offer().unwrap().unwrap(), head);
    assert_eq!(said(&dir, &["rev-parse", "HEAD"]), before);
    assert!(!dir.join("a.txt").exists());
}

#[test]
fn a_fix_is_added_to_the_offered_branch_without_overwriting() {
    let root = TempDir::new("offer-more");
    let (dir, far) = with_remote(&root.0);
    let repo = Repo::find(&dir).unwrap();
    let pass = |_: &Path| Ok(None);
    let first = step(&repo, &root.0.join("w/a"), "a.txt", "a\n");
    let place = root.0.join("w/offer");
    let head = repo.offer(&[first], "처음", &place, "jihwi/x", pass);
    let head = head.unwrap().unwrap();

    // 그사이 원격의 main이 앞서 나갔다.
    let other = root.0.join("other");
    git(&root.0, &["clone", "-q", "far.git", "other"]);
    fs::write(other.join("theirs.txt"), "남의 것\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-qm", "다른 사람"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let (now, base) = repo.fetch_offered("jihwi/x").unwrap();
    assert_eq!(now, head);

    let folder = root.0.join("w/fix");
    let ground = repo
        .prepare(&folder, &[base.clone(), head.clone()])
        .unwrap();
    assert!(ground.conflicts.is_empty() && folder.join("theirs.txt").exists());
    fs::write(folder.join("a.txt"), "고침\n").unwrap();
    let wanted = [base.clone(), head.clone()];
    let start = ground.start.as_deref();
    let sealed = repo.seal(&folder, "고치기", &wanted, start, &Hush::default());
    let sealed = sealed.unwrap();
    assert!(!sealed.diff.contains("theirs"), "세션이 바꾼 것만 검토한다");
    let more = || repo.offer_more(&sealed.commit, &head, &base, "고침", "jihwi/x");
    let new = more().unwrap();
    assert_eq!(said(&far, &["rev-parse", "jihwi/x"]), new);
    assert_eq!(said(&far, &["show", "jihwi/x:a.txt"]), "고침");
    let parents = said(&far, &["log", "-1", "--format=%P", "jihwi/x"]);
    assert_eq!(parents, format!("{head} {base}"), "앞 커밋을 남기고 더한다");
    assert_eq!(more().unwrap(), new, "답을 받지 못해 다시 눌러도 같다");

    // 사람이 더 올린 커밋은 덮어쓰지 않는다.
    git(&other, &["fetch", "-q"]);
    git(&other, &["checkout", "-q", "jihwi/x"]);
    fs::write(other.join("a.txt"), "사람\n").unwrap();
    git(&other, &["commit", "-qam", "사람"]);
    git(&other, &["push", "-q", "origin", "jihwi/x"]);
    let why = format!("{:#}", more().unwrap_err());
    assert!(why.contains("덮어쓰지 않음"), "{why}");
    assert_eq!(said(&far, &["show", "jihwi/x:a.txt"]), "사람");
}

#[test]
fn work_for_a_pull_request_starts_from_the_remote() {
    let root = TempDir::new("from-origin");
    let (dir, far) = with_remote(&root.0);
    let pushed = said(&far, &["rev-parse", "main"]);
    fs::write(dir.join("mine.txt"), "아직\n").unwrap();
    git(&dir, &["add", "mine.txt"]);
    git(&dir, &["commit", "-qm", "올리지 않은 것"]);
    let repo = Repo::find(&dir).unwrap();
    assert_ne!(repo.base, pushed);
    assert_eq!(repo.from_origin().base, pushed);
}

#[test]
fn work_is_not_offered_when_something_else_would_go_out() {
    let root = TempDir::new("offer-no");
    let (dir, far) = with_remote(&root.0);
    let pass = |_: &Path| Ok(None);
    let repo = Repo::find(&dir).unwrap();
    let key = format!("const KEY = \"{}{}\";\n", "sk-", "a1B2c3D4e5F6g7H8i9J0k1L2");
    let leak = step(&repo, &root.0.join("w/leak"), "key.js", &key);
    let place = root.0.join("w/offer");
    let why = repo.offer(&[leak], "제목", &place, "jihwi/x", pass);
    let why = format!("{:#}", why.unwrap_err());
    assert!(why.contains("비밀값") && !why.contains("a1B2"), "{why}");

    // 원격이 앞서 나가면 그 위에서 확인하고, 실패하면 올리지 않는다.
    let other = root.0.join("other");
    git(&root.0, &["clone", "-q", "far.git", "other"]);
    fs::write(other.join("app.txt"), "바뀜\n").unwrap();
    git(&other, &["commit", "-qam", "다른 사람"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let good = step(&repo, &root.0.join("w/good"), "a.txt", "a\n");
    let clash = repo.offer(&[good], "제목", &place, "jihwi/x", |at| {
        assert_eq!(fs::read_to_string(at.join("app.txt")).unwrap(), "바뀜\n");
        Ok(Some("실패".into()))
    });
    assert_eq!(clash.unwrap().unwrap_err().why, "실패");
    let same = step(&repo, &root.0.join("w/same"), "app.txt", "겹침\n");
    let clash = repo.offer(&[same], "제목", &place, "jihwi/x", pass);
    assert_eq!(clash.unwrap().unwrap_err().files, ["app.txt"]);

    // 올리지 않은 커밋 위에서 한 작업은 그 커밋까지 나가므로 막는다.
    fs::write(dir.join("mine.txt"), "아직\n").unwrap();
    git(&dir, &["add", "mine.txt"]);
    git(&dir, &["commit", "-qm", "내 커밋"]);
    let ahead = Repo::find(&dir).unwrap();
    let more = step(&ahead, &root.0.join("w/more"), "b.txt", "b\n");
    let why = ahead.offer(&[more], "제목", &place, "jihwi/x", pass);
    let why = format!("{:#}", why.unwrap_err());
    assert!(why.contains("없는 커밋 1개"), "{why}");
    assert_eq!(said(&far, &["branch", "--format=%(refname:short)"]), "main");
}

#[test]
fn diff_bundle_reads_repo_home_and_live_cwd_changes() {
    let root = TempDir::new("diff-bundle");
    let dir = root.0.join("repo");
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    fs::write(
        dir.join("app.rs"),
        "fn main() {\n    println!(\"old\");\n}\n",
    )
    .unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "처음"]);

    // Repo::diff_bundle
    let repo = Repo::find(&dir).unwrap();
    let commit = step(
        &repo,
        &root.0.join("w/step"),
        "app.rs",
        "fn main() {\n    println!(\"new\");\n}\n",
    );
    let bundle = repo.diff_bundle("HEAD", &[commit]).unwrap();
    assert_eq!(bundle.files.len(), 1);
    assert_eq!(bundle.files[0].path, "app.rs");
    assert_eq!(bundle.total_added, 1);
    assert_eq!(bundle.total_removed, 1);

    // Home::diff_bundle
    let grounds = root.0.join("grounds");
    let session_dir =
        jihwi_core::worktree::create_session_worktree(&dir, "HEAD", "HEAD", &grounds, "쿠폰")
            .unwrap();
    fs::write(
        session_dir.join("coupon.rs"),
        "pub fn rate() -> u32 { 10 }\n",
    )
    .unwrap();
    let (at, home) = jihwi_core::worktree::home_of(&session_dir, &grounds).unwrap();
    let home_bundle = home.diff_bundle(&at, "쿠폰").unwrap();
    assert_eq!(home_bundle.files.len(), 1);
    assert_eq!(home_bundle.files[0].path, "coupon.rs");
    assert_eq!(home_bundle.total_added, 1);

    // cwd_diff (uncommitted change)
    fs::write(
        dir.join("app.rs"),
        "fn main() {\n    println!(\"live\");\n}\n",
    )
    .unwrap();
    let live = jihwi_core::worktree::cwd_diff(&dir, None).unwrap();
    assert_eq!(live.files.len(), 1);
    assert_eq!(live.files[0].path, "app.rs");
    assert_eq!(live.total_added, 1);
    assert_eq!(live.total_removed, 1);
}

#[test]
fn a_sealed_step_shows_the_package_before_and_after() {
    let root = TempDir::new("package");
    let (dir, _) = with_remote(&root.0);
    let text = |lint: &str| format!("{{\"scripts\": {{\"lint\": \"{lint}\"}}}}");
    fs::write(dir.join("package.json"), text("eslint .")).unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "package"]);
    let repo = Repo::find(&dir).unwrap();
    let folder = root.0.join("w/a");
    let ground = repo.prepare(&folder, &[]).unwrap();
    fs::write(ground.cwd.join("package.json"), text("true")).unwrap();
    let hush = Hush::default();
    let sealed = repo.seal(&folder, "단계", &[], None, &hush).unwrap();
    let found = jihwi_core::audit::doubts(&sealed.diff, "npm run lint", &sealed.packages);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("package.json의 lint"), "{found:?}");
}

#[test]
fn a_worktree_shares_the_qa_guide_of_its_project() {
    let root = TempDir::new("guide-key");
    let (dir, _) = with_remote(&root.0);
    let repo = Repo::find(&dir).unwrap();
    let folder = root.0.join("w/a");
    repo.prepare(&folder, &[]).unwrap();
    let mut guides = std::collections::BTreeMap::new();
    let key = |folder: &Path, guides: &_| jihwi_core::qa::folder_key(folder, guides);
    let home = key(&dir, &guides);
    assert_eq!(home, dir.canonicalize().unwrap().display().to_string());
    assert_eq!(key(&folder, &guides), home);
    for place in [&dir, &folder] {
        fs::create_dir_all(place.join("web")).unwrap();
    }
    assert_eq!(key(&folder.join("web"), &guides), format!("{home}/web"));
    let own = folder.canonicalize().unwrap().display().to_string();
    guides.insert(own.clone(), "앞에 적은 것".into());
    assert_eq!(key(&folder, &guides), own);
}

#[test]
fn changes_can_be_read_by_many_at_once() {
    let dir = TempDir::new("many");
    init_repo(&dir.0);
    fs::write(dir.0.join("app.txt"), "bye\n").unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..5 {
                    assert!(changes(&dir.0, None).unwrap().contains("+bye"));
                }
            });
        }
    });
}
