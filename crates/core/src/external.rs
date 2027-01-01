//! 세션 폴더와 워크트리를 외부 에디터, 터미널, Finder에서 바로 연다.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExternalApp {
    Cursor,
    VsCode,
    Zed,
    Ghostty,
    ITerm,
    Terminal,
    Finder,
}

impl ExternalApp {
    pub const ALL: [Self; 7] = [
        Self::Cursor,
        Self::VsCode,
        Self::Zed,
        Self::Ghostty,
        Self::ITerm,
        Self::Terminal,
        Self::Finder,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Cursor => "cursor",
            Self::VsCode => "vscode",
            Self::Zed => "zed",
            Self::Ghostty => "ghostty",
            Self::ITerm => "iterm",
            Self::Terminal => "terminal",
            Self::Finder => "finder",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cursor => "Cursor",
            Self::VsCode => "VS Code",
            Self::Zed => "Zed",
            Self::Ghostty => "Ghostty",
            Self::ITerm => "iTerm",
            Self::Terminal => "터미널",
            Self::Finder => "Finder",
        }
    }

    /// macOS `open -a <이름>`에 넘길 앱 번들 이름
    pub fn bundle_name(self) -> &'static str {
        match self {
            Self::Cursor => "Cursor",
            Self::VsCode => "Visual Studio Code",
            Self::Zed => "Zed",
            Self::Ghostty => "Ghostty",
            Self::ITerm => "iTerm",
            Self::Terminal => "Terminal",
            Self::Finder => "Finder",
        }
    }

    /// macOS에 기본으로 들어 있는 앱인지
    fn builtin(self) -> bool {
        matches!(self, Self::Terminal | Self::Finder)
    }
}

/// 이 Mac에 설치된 외부 도구 목록을 찾는다.
pub fn detect_installed() -> Vec<ExternalApp> {
    let mut dirs = vec![PathBuf::from("/Applications")];
    if let Some(home) = std::env::home_dir() {
        dirs.push(home.join("Applications"));
    }
    let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
    detect_in(&refs)
}

/// 지정한 응용 프로그램 폴더들에서 설치된 도구를 찾는다.
pub fn detect_in(app_dirs: &[&Path]) -> Vec<ExternalApp> {
    ExternalApp::ALL
        .into_iter()
        .filter(|app| {
            app.builtin()
                || app_dirs
                    .iter()
                    .any(|dir| dir.join(format!("{}.app", app.bundle_name())).exists())
        })
        .collect()
}

/// `open` 명령에 넘길 인자 배열. 셸 문자열을 쓰지 않는다.
pub fn open_args(app: ExternalApp, path: &Path) -> Vec<String> {
    let target = path.to_string_lossy().into_owned();
    match app {
        ExternalApp::Finder => vec![target],
        _ => vec!["-a".into(), app.bundle_name().into(), target],
    }
}

/// 경로를 지정한 외부 앱으로 연다.
pub fn open_in(app: ExternalApp, path: &Path) -> Result<()> {
    ensure!(path.exists(), "폴더를 찾을 수 없음: {}", path.display());
    let args = open_args(app, path);
    let status = Command::new("open")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .with_context(|| format!("{}을(를) 열지 못함", app.label()))?;
    ensure!(status.success(), "{}을(를) 열지 못함", app.label());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_only_installed_third_party_apps_plus_builtins() {
        let dir = std::env::temp_dir().join(format!("jihwi-ext-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Cursor.app")).unwrap();
        std::fs::create_dir_all(dir.join("Zed.app")).unwrap();

        let found = detect_in(&[dir.as_path()]);
        assert_eq!(
            found,
            vec![
                ExternalApp::Cursor,
                ExternalApp::Zed,
                ExternalApp::Terminal,
                ExternalApp::Finder,
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_safe_open_args_for_each_app() {
        let path = Path::new("/tmp/my repo/src");
        assert_eq!(
            open_args(ExternalApp::VsCode, path),
            vec!["-a", "Visual Studio Code", "/tmp/my repo/src"]
        );
        assert_eq!(
            open_args(ExternalApp::Finder, path),
            vec!["/tmp/my repo/src"]
        );
    }

    #[test]
    fn refuses_missing_path() {
        let err = open_in(ExternalApp::Finder, Path::new("/nonexistent/jihwi/path")).unwrap_err();
        assert!(err.to_string().contains("찾을 수 없음"));
    }
}
