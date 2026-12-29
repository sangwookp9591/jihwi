use std::{
    ffi::OsStr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use jihwi_core::shell::complete;

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("jihwi-shell-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn install(&self, folder: &str, names: &[&str]) -> PathBuf {
        let folder = self.0.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        for name in names {
            std::fs::write(folder.join(name), "").unwrap();
        }
        folder
    }

    /// 불릴 때마다 흔적을 남기는 가짜 셸
    fn shell(&self, script: &str) -> PathBuf {
        let path = self.0.join("shell");
        let called = self.0.join("called").display().to_string();
        std::fs::write(&path, format!("#!/bin/sh\ntouch '{called}'\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn called(&self) -> bool {
        self.0.join("called").exists()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn at(folders: &[PathBuf], folder: &Path) -> usize {
    folders.iter().position(|f| f == folder).unwrap()
}

#[test]
fn a_terminal_path_is_left_alone() {
    let home = Home::new("whole");
    let bin = home.install("bin", &["claude", "codex", "agy"]);
    let shell = home.shell("");
    assert_eq!(complete(bin.as_os_str(), &home.0, shell.as_os_str()), None);
    assert!(!home.called());
}

#[test]
fn common_folders_are_tried_before_the_slow_shell() {
    let home = Home::new("common");
    let local = home.install(".local/bin", &["claude", "codex", "agy"]);
    let shell = home.shell("");
    let folders = complete(OsStr::new("/usr/bin:/bin"), &home.0, shell.as_os_str()).unwrap();
    assert_eq!(folders[..2], [PathBuf::from("/usr/bin"), "/bin".into()]);
    at(&folders, &local);
    assert!(!home.called());
}

#[test]
fn the_shell_is_asked_for_folders_nobody_can_guess() {
    let home = Home::new("odd");
    let odd = home.install("node/v1/bin", &["claude", "codex", "agy"]);
    // 설정이 다른 글을 찍고, 띄운 데몬이 출력을 쥐고 있어도 읽는다.
    let shell = home.shell(&format!(
        "echo 환영합니다\nsleep 30 &\nPATH='{}':/usr/bin:/bin\neval \"$2\"",
        odd.display()
    ));
    let started = Instant::now();
    let folders = complete(OsStr::new("/usr/bin"), &home.0, shell.as_os_str()).unwrap();
    assert!(at(&folders, &odd) < at(&folders, Path::new("/usr/local/bin")));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_broken_shell_does_not_stop_the_app() {
    let home = Home::new("broken");
    let folders = complete(OsStr::new("/usr/bin"), &home.0, OsStr::new("/없는/셸")).unwrap();
    at(&folders, &home.0.join(".local/bin"));
    let shell = home.shell("exit 1");
    assert!(complete(OsStr::new("/usr/bin"), &home.0, shell.as_os_str()).is_some());
}
