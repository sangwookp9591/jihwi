//! 사용자가 고른 설정. 사람이 읽을 수 있는 JSON 파일 하나에 저장한다.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    model::Fact,
    plan::Pattern,
    session::{Grant, Provider},
};

const MAX_RECENT_FOLDERS: usize = 20;

/// 컨텍스트가 찬 세션에 새 메시지를 보낼 때 할 일
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhenFull {
    /// 인계 메모를 받아 새 세션에 넘기고 옛 세션을 끝낸다.
    NewSession,
    /// 그대로 보낸다. 압축은 각 CLI가 알아서 한다.
    KeepGoing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 비어 있으면 할 일과 남은 사용량을 보고 고른다.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 새 세션에 줄 권한
    pub grant: Grant,
    /// 새 작업의 처리 방식. 비어 있으면 단계를 나눈 뒤 맞는 것을 고른다.
    pub method: Option<Pattern>,
    /// 새 claude 세션이 1M 토큰까지 압축하지 않고 쓰게 할지
    pub wide: bool,
    pub when_full: WhenFull,
    pub full_percent: u64,
    /// 나눈 작업을 모두 합쳐 동시에 도는 세션 수의 상한
    pub sessions: usize,
    pub disconnected: Vec<Provider>,
    /// 화면에서 뺀 세션의 주소. 다시 일을 시작하면 지운다.
    pub hidden: Vec<String>,
    /// 폴더별 기본 완료 확인 명령
    pub folder_checks: BTreeMap<String, String>,
    /// 최근 작업에 사용한 폴더. 앞일수록 최근이다.
    pub recent_folders: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: None,
            effort: None,
            grant: Grant::Ask,
            method: Some(Pattern::Alone),
            wide: false,
            when_full: WhenFull::NewSession,
            full_percent: 80,
            sessions: 6,
            disconnected: Vec::new(),
            hidden: Vec::new(),
            folder_checks: BTreeMap::new(),
            recent_folders: Vec::new(),
        }
    }
}

impl Settings {
    /// 파일이 없으면 기본값이다.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("설정 파일을 해석할 수 없음"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).context("설정 파일을 읽을 수 없음"),
        }
    }

    /// 쓰는 도중에 꺼져도 앞의 설정이 남도록 새 파일을 만든 뒤 바꾼다.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let fresh = path.with_extension("tmp");
        std::fs::write(&fresh, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&fresh, path).context("설정을 저장할 수 없음")
    }

    /// 읽지 못한 파일을 덮어쓰지 않게 다른 이름으로 옮긴다. 옮긴 파일이 있으면 그 경로
    pub fn set_aside(path: &Path) -> Result<Option<PathBuf>> {
        let mut names = (1..).map(|n| match n {
            1 => path.with_extension("broken.json"),
            n => path.with_extension(format!("broken-{n}.json")),
        });
        let kept = names.find(|p| !p.exists()).expect("이름은 끝이 없다");
        match std::fs::rename(path, &kept) {
            Ok(()) => Ok(Some(kept)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("읽지 못한 설정 파일을 옮길 수 없어 저장하지 않음"),
        }
    }

    pub fn connected(&self, provider: Provider) -> bool {
        !self.disconnected.contains(&provider)
    }

    pub fn remember_folder(&mut self, path: &Path) {
        let text = path.to_string_lossy().into_owned();
        if text.is_empty() {
            return;
        }
        self.recent_folders.retain(|p| p != &text);
        self.recent_folders.insert(0, text);
        self.recent_folders.truncate(MAX_RECENT_FOLDERS);
    }

    pub fn toggle(&mut self, provider: Provider) {
        if self.connected(provider) {
            self.disconnected.push(provider);
        } else {
            self.disconnected.retain(|p| *p != provider);
        }
    }

    /// 연결을 해제한 구독의 세션, 화면에서 뺀 세션과 그 관계를 뺀다.
    pub fn visible<'a>(&self, facts: &'a [Fact]) -> Vec<&'a Fact> {
        let hidden = |address: &str| {
            self.hidden.iter().any(|h| h == address)
                || Provider::of(address).is_some_and(|provider| !self.connected(provider))
        };
        // 터미널 주소로 적힌 관계도 가리키는 세션을 따라 숨긴다.
        let aliases: HashSet<&str> = facts
            .iter()
            .filter_map(|fact| match fact {
                Fact::Alias { address, target } if hidden(target) => Some(address.as_str()),
                _ => None,
            })
            .collect();
        let hidden = |address: &str| hidden(address) || aliases.contains(address);
        facts
            .iter()
            .filter(|fact| match fact {
                Fact::Node { address, .. } | Fact::Alias { address, .. } => !hidden(address),
                Fact::Link { from, to, .. } => !hidden(from) && !hidden(to),
            })
            .collect()
    }
}
