//! 사용자가 고른 설정. 사람이 읽을 수 있는 JSON 파일 하나에 저장한다.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    keeper,
    model::Fact,
    plan::Pattern,
    qa,
    review::{Reviewer, Rule},
    session::{Grant, Provider, Spec},
    worktree::Joined,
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

/// 합친 뒤 원래 폴더에서 완료 명령을 다시 확인할 것
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Landed {
    pub joined: Joined,
    pub title: String,
    pub command: String,
    /// 작업한 세션의 worktree. 나눈 작업이면 이미 지웠으므로 없다.
    pub folder: Option<PathBuf>,
    /// 명령이 실패했으면 그 결과. 아직 확인하지 않았으면 비어 있다.
    pub why: Option<String>,
}

/// 같은 폴더에서 일하는 세션이 끝나면 시작할 새 작업
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Later {
    pub id: String,
    pub spec: Spec,
    /// 봇의 역할과 기억을 붙이기 전의 할 일
    pub goal: String,
    pub auto: bool,
    pub review: Option<Reviewer>,
    pub qa: Option<qa::Plan>,
    pub bot: Option<String>,
    /// 계획에서 본 완료 명령
    pub check: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// 나중에 보려고 미뤄 둔 세션의 주소와 다시 보일 시각(밀리초)
    pub snoozed: BTreeMap<String, i64>,
    /// 기본 모델의 사용량을 다 쓰면 다른 모델을 고를지
    pub spare: bool,
    /// 새 작업을 새 worktree에서 시작할지
    pub apart: bool,
    /// 새 worktree를 원격의 최신 커밋에서 만들지
    pub fresh: bool,
    /// 띄운 세션이 일하는 동안 Mac이 잠들지 않게 할지
    pub awake: bool,
    /// 하던 중에 끊긴 세션을 다시 켤 때 저절로 이을지
    pub go_on: bool,
    /// 환경 변수의 API 키로 부르는 것을 허락할지. 쓴 만큼 돈을 낸다.
    pub paid: bool,
    /// 일정, 웹훅, 봇이 저절로 시작하는 일을 모두 멈춰 둘지
    pub hold: bool,
    /// 새 작업이 끝나면 할 리뷰
    pub review: Option<Reviewer>,
    /// 세션마다 정한 리뷰. 앱을 꺼도 남는다.
    pub reviews: BTreeMap<String, Rule>,
    /// 세션마다 정한 QA
    pub qas: BTreeMap<String, qa::Plan>,
    /// 폴더마다 적어 둔 QA 안내. 실행 방법과 볼 주소다.
    pub qa_guides: BTreeMap<String, String>,
    /// 통과한 QA가 안내에 더하자고 한 것. 폴더는 `qa_guides`와 같게 적는다.
    pub qa_tips: BTreeMap<String, qa::Tip>,
    /// 봇이 맡은 세션들. 봇의 ID로 찾는다.
    pub groups: BTreeMap<String, keeper::Group>,
    /// 봇이 직접 하는 세션과 그 봇의 ID
    pub hands: BTreeMap<String, String>,
    /// 폴더별 기본 완료 확인 명령
    pub folder_checks: BTreeMap<String, String>,
    /// 최근 작업에 사용한 폴더. 앞일수록 최근이다.
    pub recent_folders: Vec<String>,
    /// 앞 작업이 끝나기를 기다리는 새 작업. 먼저 시킨 것이 앞이다.
    pub later: Vec<Later>,
    /// 합쳤지만 원래 폴더에서 아직 통과하지 않은 것
    pub landed: Vec<Landed>,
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
            snoozed: BTreeMap::new(),
            spare: false,
            apart: false,
            fresh: false,
            awake: false,
            go_on: false,
            paid: false,
            hold: false,
            review: None,
            reviews: BTreeMap::new(),
            qas: BTreeMap::new(),
            qa_guides: BTreeMap::new(),
            qa_tips: BTreeMap::new(),
            groups: BTreeMap::new(),
            hands: BTreeMap::new(),
            folder_checks: BTreeMap::new(),
            recent_folders: Vec::new(),
            later: Vec::new(),
            landed: Vec::new(),
        }
    }
}

impl Settings {
    /// 세션마다 정한 것을 새 주소로 옮긴다. 옮긴 것이 있는지
    pub fn move_session(&mut self, old: &str, new: &str) -> bool {
        fn turn<T>(map: &mut BTreeMap<String, T>, old: &str, new: &str) -> bool {
            let found = map.remove(old);
            found.map(|v| map.insert(new.to_owned(), v)).is_some()
        }
        let mut moved = turn(&mut self.reviews, old, new);
        moved |= turn(&mut self.qas, old, new);
        moved |= turn(&mut self.hands, old, new);
        for group in self.groups.values_mut() {
            if group.sessions.remove(old) {
                group.sessions.insert(new.to_owned());
                moved = true;
            }
        }
        moved
    }

    /// 끝난 세션에 정한 것을 치운다.
    pub fn drop_sessions(&mut self, gone: impl Fn(&str) -> bool) {
        self.reviews.retain(|address, _| !gone(address));
        self.qas.retain(|address, _| !gone(address));
        self.hands.retain(|address, _| !gone(address));
        for group in self.groups.values_mut() {
            group.sessions.retain(|address| !gone(address));
        }
    }

    /// 세션을 맡은 봇. 세션을 직접 고른 봇이 폴더로 맡은 봇보다 먼저다.
    pub fn keeper_of(&self, address: &str, folder: Option<&Path>) -> Option<&str> {
        let own = |g: &keeper::Group| g.sessions.contains(address);
        let near = |g: &keeper::Group| folder.is_some_and(|f| g.covers_folder(f));
        let find = |fits: &dyn Fn(&keeper::Group) -> bool| {
            let mut groups = self.groups.iter();
            groups.find(|(_, g)| fits(g)).map(|(id, _)| id.as_str())
        };
        find(&own).or_else(|| find(&near))
    }

    /// 파일이 없으면 기본값이다.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mut settings: Self =
                    serde_json::from_slice(&bytes).context("설정 파일을 해석할 수 없음")?;
                // 주소를 받기 전에 꺼진 세션의 임시 주소는 다음에 다른 세션이 쓴다.
                settings.drop_sessions(|address| address.starts_with("new:"));
                Ok(settings)
            }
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
