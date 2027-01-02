//! 다시 만들 수 있는 빌드 결과를 찾아 크기를 재고, 쓰지 않는 것만 지운다.
//!
//! 지금은 Cargo의 빌드 폴더만 안다. 표식이 분명하고, 빌드하는 중인지 잠금 파일로 알 수 있다.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    ffi::OsString,
    fs::{self, File, TryLockError},
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use sysinfo::{Disks, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// 프로젝트를 찾아 내려가는 깊이
const DEEP: usize = 8;
/// 이 안에는 사람의 프로젝트가 없다.
const SKIP: [&str; 5] = [".git", "node_modules", ".venv", ".Trash", "Library"];
/// 여기를 통째로 훑으면 macOS가 폴더 접근을 묻는다.
const PRIVATE: [&str; 8] = [
    "Library",
    "Desktop",
    "Documents",
    "Downloads",
    "Movies",
    "Music",
    "Pictures",
    "Public",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    pub folder: PathBuf,
    /// 이 빌드 결과를 만든 프로젝트
    pub project: PathBuf,
    pub bytes: u64,
    /// 안의 파일이 마지막으로 바뀐 때(초)
    pub used_at: i64,
    /// 지금 빌드하는 중인지
    pub building: bool,
}

/// 아는 폴더에서 시작해 훑을 곳. `~/Projects/a`를 알면 `~/Projects`를 본다.
pub fn roots(known: &[PathBuf], home: &Path) -> Vec<PathBuf> {
    let temp = std::env::temp_dir();
    let mut found = BTreeSet::new();
    for folder in known {
        let Ok(inner) = folder.strip_prefix(home) else {
            if folder.parent().is_some() && !folder.starts_with(&temp) {
                found.insert(folder.clone());
            }
            continue;
        };
        let Some(first) = inner.components().next() else {
            continue;
        };
        let name = first.as_os_str().to_string_lossy();
        if name.starts_with('.') || PRIVATE.contains(&&*name) {
            // `~/Library` 자체처럼 개인 폴더의 맨 위는 보지 않는다.
            if inner.components().count() > 1 {
                found.insert(folder.clone());
            }
        } else {
            found.insert(home.join(first));
        }
    }
    let inside = |path: &PathBuf| path.ancestors().skip(1).any(|up| found.contains(up));
    found.iter().filter(|p| !inside(p)).cloned().collect()
}

/// 빌드 결과를 모두 찾는다. 큰 것이 앞이다.
pub fn find(roots: &[PathBuf]) -> Vec<Build> {
    let mut folders = BTreeSet::new();
    for root in roots {
        walk(root, DEEP, &mut folders);
    }
    let mut found: Vec<Build> = folders.iter().filter_map(|f| look(f).ok()).collect();
    found.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.folder.cmp(&b.folder)));
    found
}

fn walk(folder: &Path, deep: usize, found: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        // 링크는 따라가지 않는다. `file_type`은 링크 자체를 본다.
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = entry.path();
        if SKIP.contains(&&*entry.file_name().to_string_lossy()) {
            continue;
        }
        if made_by_cargo(&path) {
            found.insert(path);
        } else if deep > 0 {
            walk(&path, deep - 1, found);
        }
    }
}

/// 이름이 아니라 Cargo가 남기는 파일로 알아본다.
fn made_by_cargo(folder: &Path) -> bool {
    let info = folder.join(".rustc_info.json").is_file();
    info && folder
        .parent()
        .is_some_and(|p| p.join("Cargo.toml").is_file())
}

fn look(folder: &Path) -> Result<Build> {
    ensure!(
        fs::symlink_metadata(folder)?.is_dir() && made_by_cargo(folder),
        "빌드 결과가 아님"
    );
    let project = folder.parent().context("프로젝트를 알 수 없음")?;
    ensure!(!tracked(project, folder), "git이 관리하는 파일이 있음");
    let (bytes, used_at) = measure(folder);
    Ok(Build {
        folder: folder.to_owned(),
        project: project.to_owned(),
        bytes,
        used_at,
        building: hold(folder).is_err(),
    })
}

/// git에 올린 파일이 들어 있으면 다시 만들 수 있는 것이 아니다.
fn tracked(project: &Path, folder: &Path) -> bool {
    let mut git = Command::new("git");
    git.arg("-C").arg(project).args(["ls-files", "--"]);
    git.arg(folder)
        .output()
        .is_ok_and(|out| out.status.success() && !out.stdout.is_empty())
}

/// 차지하는 크기와 마지막으로 바뀐 때
fn measure(folder: &Path) -> (u64, i64) {
    let (mut bytes, mut used_at) = (0, 0);
    // Cargo는 같은 파일을 하드 링크로 두 곳에 둔다.
    let mut linked = HashSet::new();
    let mut left = vec![folder.to_owned()];
    while let Some(folder) = left.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                left.push(entry.path());
            } else if meta.nlink() == 1 || linked.insert((meta.dev(), meta.ino())) {
                bytes += meta.blocks() * 512;
            }
            used_at = used_at.max(meta.mtime());
        }
    }
    (bytes, used_at)
}

/// Cargo의 잠금을 모두 잡는다. 하나라도 못 잡으면 누가 빌드하는 중이다.
fn hold(folder: &Path) -> Result<Vec<File>> {
    let mut held = Vec::new();
    // `target/debug`나 `target/<대상>/debug`에 있다.
    let mut left = vec![(folder.to_owned(), 2)];
    while let Some((folder, deep)) = left.pop() {
        for entry in fs::read_dir(folder)?.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if kind.is_dir() && deep > 0 {
                left.push((entry.path(), deep - 1));
            } else if kind.is_file() && name.starts_with(".cargo-") && name.ends_with("lock") {
                let file = File::open(entry.path())?;
                match file.try_lock() {
                    Ok(()) => held.push(file),
                    Err(TryLockError::WouldBlock) => bail!("빌드하는 중"),
                    Err(TryLockError::Error(e)) => return Err(e.into()),
                }
            }
        }
    }
    Ok(held)
}

/// 이 안의 프로그램이 돌고 있으면 그 이름. 목록을 읽지 못하면 없다고 보지 않고 실패로 알린다.
///
/// `sysinfo`는 켤 때 적은 경로를 그대로 주어 `./target/debug/app`을 알아볼 수 없다. 운영체제가 아는
/// 실제 경로를 본다. 그 경로는 폴더를 옮기면 따라 바뀐다.
fn running(folder: &Path) -> Result<Option<String>> {
    let folder = folder.canonicalize()?;
    let mut system = System::new().ok().context("프로세스 목록을 읽지 못함")?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    ensure!(!system.processes().is_empty(), "프로세스 목록을 읽지 못함");
    let paths = system.processes().keys().filter_map(|pid| program(*pid));
    let found = paths.into_iter().find(|path| path.starts_with(&folder));
    Ok(found.map(|path| {
        let name = path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }))
}

/// 돌고 있는 프로그램의 실제 경로. 그사이 끝났으면 없다.
fn program(pid: Pid) -> Option<PathBuf> {
    let mut path = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // 안전: 버퍼의 크기를 그대로 넘기고, 적은 길이만큼만 읽는다.
    let wrote = unsafe {
        libc::proc_pidpath(
            pid.as_u32() as i32,
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    path.truncate(usize::try_from(wrote).ok().filter(|n| *n > 0)?);
    Some(PathBuf::from(OsString::from_vec(path)))
}

/// 지우기 직전에 다시 살펴보고 지운다. 비운 크기를 돌려준다.
///
/// 먼저 `trash`로 옮겨서, 지우는 사이 시작한 빌드가 반쯤 지워진 폴더를 쓰지 않게 한다.
pub fn clear(build: &Build, trash: &Path) -> Result<u64> {
    let now = look(&build.folder)?;
    ensure!(!now.building, "빌드하는 중");
    // 시각은 1초 단위라 크기도 함께 본다.
    ensure!(
        now.used_at <= build.used_at && now.bytes == build.bytes,
        "살펴본 뒤에 다시 빌드함"
    );
    if let Some(name) = running(&build.folder)? {
        bail!("여기서 만든 {name}이(가) 돌고 있음");
    }
    fs::create_dir_all(trash)?;
    let mark = jiff::Timestamp::now().as_nanosecond();
    let moved = trash.join(format!("build-{}-{mark}", std::process::id()));
    let held = hold(&build.folder)?;
    let gone = match fs::rename(&build.folder, &moved) {
        Ok(()) => moved,
        // 다른 디스크로는 옮길 수 없다.
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => build.folder.clone(),
        Err(e) => return Err(e).context("옮길 수 없음"),
    };
    drop(held);
    // 살펴본 뒤 옮기기 전에 켠 것이 있으면 제자리에 돌려놓는다.
    if gone != build.folder
        && let Some(name) = running(&gone).unwrap_or_else(|e| Some(format!("{e:#}")))
    {
        fs::rename(&gone, &build.folder)
            .with_context(|| format!("{}에 옮겨 둠", gone.display()))?;
        bail!("여기서 만든 프로그램을 방금 켬: {name}");
    }
    fs::remove_dir_all(&gone).context("다 지우지 못함")?;
    Ok(now.bytes)
}

/// 지우는 도중에 앱이 꺼져 남은 것을 마저 지운다.
pub fn empty(trash: &Path) {
    for entry in fs::read_dir(trash).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with("build-") {
            fs::remove_dir_all(entry.path()).ok();
        }
    }
}

/// 이 폴더가 있는 디스크의 남은 크기와 전체 크기
pub fn disk(folder: &Path) -> Option<(u64, u64)> {
    let disks = Disks::new_with_refreshed_list().ok()?;
    let sizes: BTreeMap<usize, (u64, u64)> = disks
        .iter()
        .filter(|d| folder.starts_with(d.mount_point()))
        .map(|d| {
            let deep = d.mount_point().components().count();
            (deep, (d.available_space(), d.total_space()))
        })
        .collect();
    sizes.into_values().next_back()
}
