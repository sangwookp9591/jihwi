//! 설치된 공식 앱의 아이콘을 읽는다. 상표라서 저장소에는 넣지 않는다.

use std::{collections::HashMap, path::PathBuf, process::Command};

const APPS: [(&str, &[&str]); 3] = [
    ("claude", &["Claude"]),
    // Codex 앱은 ChatGPT 앱에 들어 있다.
    ("codex", &["Codex", "ChatGPT"]),
    ("agy", &["Antigravity"]),
];

/// 앱이 없으면 그 서비스는 빠지고, 화면에는 첫 글자가 대신 나온다.
pub fn load() -> HashMap<&'static str, PathBuf> {
    let Some(home) = std::env::home_dir() else {
        return HashMap::new();
    };
    let cache = home.join("Library/Caches/jihwi/icons");
    if std::fs::create_dir_all(&cache).is_err() {
        return HashMap::new();
    }
    let roots = [PathBuf::from("/Applications"), home.join("Applications")];
    APPS.into_iter()
        .filter_map(|(service, names)| {
            let icon = names.iter().find_map(|name| {
                roots.iter().find_map(|root| {
                    let app = root.join(format!("{name}.app/Contents"));
                    let file = Command::new("/usr/bin/defaults")
                        .arg("read")
                        .arg(app.join("Info"))
                        .arg("CFBundleIconFile")
                        .output()
                        .ok()?;
                    let file = String::from_utf8(file.stdout).ok()?;
                    let icon = app.join("Resources").join(file.trim());
                    let icon = if icon.extension().is_some() {
                        icon
                    } else {
                        icon.with_extension("icns")
                    };
                    icon.is_file().then_some(icon)
                })
            })?;
            let png = cache.join(format!("{service}.png"));
            Command::new("/usr/bin/sips")
                .args(["-s", "format", "png", "-Z", "64"])
                .arg(icon)
                .arg("--out")
                .arg(&png)
                .output()
                .ok()
                .filter(|o| o.status.success())?;
            Some((service, png))
        })
        .collect()
}
