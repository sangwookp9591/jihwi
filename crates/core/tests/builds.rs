//! 빌드 결과를 찾고 지우는 일

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};

use jihwi_core::builds::{self, Build};

struct Room(PathBuf);

impl Room {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap();
        let root = root.join(format!("jihwi-builds-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Self(root)
    }

    /// Cargo가 만든 것과 같은 꼴의 프로젝트
    fn project(&self, name: &str) -> PathBuf {
        let project = self.0.join("work").join(name);
        let debug = project.join("target/debug");
        fs::create_dir_all(&debug).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        fs::write(project.join("target/.rustc_info.json"), "{}").unwrap();
        fs::write(debug.join(".cargo-lock"), "").unwrap();
        fs::write(debug.join("app"), vec![1; 64 * 1024]).unwrap();
        project
    }

    fn find(&self) -> Vec<Build> {
        builds::find(&[self.0.join("work")])
    }

    fn trash(&self) -> PathBuf {
        self.0.join("trash")
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn names(found: &[Build]) -> Vec<String> {
    let name = |b: &Build| {
        b.project
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    let mut names: Vec<_> = found.iter().map(name).collect();
    names.sort();
    names
}

/// 이 폴더에서 만든 것처럼 켜 둘 프로그램. macOS는 `/bin/sleep`을 베껴 켜면 바로 죽이므로 이 테스트
/// 프로그램을 베낀다.
fn copy_program(project: &Path) -> PathBuf {
    let program = project.join("target/debug/nap");
    fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    program
}

/// 프로그램이 켜진 동안 `act`를 하고, 그때까지 살아 있었는지 확인한다.
fn while_running<T>(program: &Path, project: &Path, act: impl FnOnce() -> T) -> T {
    let mut nap = Command::new(program);
    nap.args(["--exact", "nap_for_a_while", "--ignored"]);
    let mut nap = nap.current_dir(project).spawn().unwrap();
    let done = act();
    let ended = nap.try_wait().unwrap();
    nap.kill().unwrap();
    nap.wait().unwrap();
    assert_eq!(ended, None, "켜 둔 프로그램이 먼저 끝남");
    done
}

#[test]
#[ignore = "다른 테스트가 켜 두는 프로그램"]
fn nap_for_a_while() {
    std::thread::sleep(std::time::Duration::from_secs(60));
}

fn git(folder: &Path, args: &[&str]) {
    let mut git = Command::new("git");
    let done = git.arg("-C").arg(folder).args(args).output().unwrap();
    assert!(done.status.success());
}

#[test]
fn only_folders_cargo_made_are_found() {
    let room = Room::new("find");
    let plain = room.project("plain");
    // 안에 따로 둔 빌드 폴더는 바깥 것에 함께 센다.
    fs::create_dir_all(plain.join("target/side")).unwrap();
    fs::write(plain.join("target/side/.rustc_info.json"), "{}").unwrap();
    // 이름만 같은 폴더
    let other = room.0.join("work/other");
    fs::create_dir_all(other.join("target")).unwrap();
    fs::write(other.join("Cargo.toml"), "").unwrap();
    // git에 올린 것
    let kept = room.project("kept");
    git(&kept, &["init", "-q"]);
    git(&kept, &["add", "-f", "target/debug/app"]);
    // 링크로 이어진 곳
    std::os::unix::fs::symlink(&plain, room.0.join("work/linked")).unwrap();

    let found = room.find();
    assert_eq!(names(&found), ["plain"]);
    assert!(found[0].bytes >= 64 * 1024, "{}", found[0].bytes);
    assert!(found[0].used_at > 0 && !found[0].building);
}

#[test]
fn a_hard_linked_file_is_counted_once() {
    let room = Room::new("link");
    let project = room.project("a");
    let before = room.find()[0].bytes;
    let app = project.join("target/debug/app");
    fs::hard_link(&app, project.join("target/debug/app-2")).unwrap();
    assert_eq!(room.find()[0].bytes, before);
}

#[test]
fn an_unused_build_is_cleared_and_nothing_else() {
    let room = Room::new("clear");
    let project = room.project("a");
    let found = room.find();
    let freed = builds::clear(&found[0], &room.trash()).unwrap();
    assert_eq!(freed, found[0].bytes);
    assert!(!project.join("target").exists());
    assert!(project.join("Cargo.toml").exists());
    assert_eq!(fs::read_dir(room.trash()).unwrap().count(), 0);
    assert!(builds::clear(&found[0], &room.trash()).is_err());
}

#[test]
fn a_build_in_use_is_left() {
    let room = Room::new("busy");
    let project = room.project("a");
    let found = room.find().remove(0);
    let clear = || {
        builds::clear(&found, &room.trash())
            .unwrap_err()
            .to_string()
    };

    let lock = File::open(project.join("target/debug/.cargo-lock")).unwrap();
    lock.lock().unwrap();
    assert!(room.find()[0].building);
    assert!(clear().contains("빌드하는 중"));
    lock.unlock().unwrap();

    let program = copy_program(&project);
    assert!(clear().contains("다시 빌드함"));
    let found = room.find().remove(0);
    let refused = while_running(&program, &project, || builds::clear(&found, &room.trash()));
    assert!(refused.unwrap_err().to_string().contains("돌고 있음"));
    assert!(project.join("target/debug/app").exists());
    builds::clear(&found, &room.trash()).unwrap();
}

#[test]
fn a_program_started_by_a_relative_path_is_noticed() {
    let room = Room::new("relative");
    let project = room.project("a");
    copy_program(&project);
    let found = room.find().remove(0);
    let program = Path::new("./target/debug/nap");
    let refused = while_running(program, &project, || builds::clear(&found, &room.trash()));
    assert!(refused.unwrap_err().to_string().contains("돌고 있음"));
    assert!(project.join("target/debug/app").exists());
}

#[test]
fn leftovers_in_the_trash_are_finished() {
    let room = Room::new("trash");
    for name in ["build-1-2", "mine"] {
        fs::create_dir_all(room.trash().join(name)).unwrap();
    }
    builds::empty(&room.trash());
    assert!(!room.trash().join("build-1-2").exists());
    assert!(room.trash().join("mine").exists());
}

#[test]
fn places_to_look_start_from_known_folders() {
    let home = Path::new("/Users/me");
    let known = |paths: &[&str]| {
        let paths: Vec<_> = paths.iter().map(PathBuf::from).collect();
        builds::roots(&paths, home)
    };
    assert_eq!(
        known(&[
            "/Users/me/work/a/crates/x",
            "/Users/me/work",
            "/Users/me/orca/b"
        ]),
        [home.join("orca"), home.join("work")]
    );
    // 홈 전체와 개인 폴더를 통째로 훑지 않는다.
    assert!(known(&["/Users/me", "/", "/Users/me/Documents"]).is_empty());
    assert_eq!(
        known(&["/Users/me/Documents/a", "/Users/me/.jihwi/worktrees"]),
        [home.join(".jihwi/worktrees"), home.join("Documents/a")]
    );
    assert!(builds::disk(Path::new("/")).is_some_and(|(free, all)| free <= all && all > 0));
}
