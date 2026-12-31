//! 할 일의 종류와 초기화까지 남은 사용량으로 모델을 고른다. 규칙은 `routing.toml`에 있다.
//!
//! 같은 입력이면 항상 같은 모델이 나온다. 고른 이유를 함께 돌려주고, 시작하기 전에 사람이
//! 바꿀 수 있게 한다.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    budget::BudgetState,
    metrics::ResourcePressure,
    session::{Choice, Provider},
};

/// 한 프로바이더의 활성 세션이 이 수 이상이면 가벼운 작업을 다른 구독으로 분산한다.
pub const BUSY_PROVIDER_THRESHOLD: usize = 3;

/// 현재 PC 자원 압박도와 프로바이더별 활성 세션 수.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceContext {
    pub pressure: ResourcePressure,
    pub active_by_provider: HashMap<Provider, usize>,
}

const DEFAULT: &str = include_str!("../routing.toml");
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// 등급과 능력. 뒤에 있을수록 어려운 일이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Duty {
    T0Machine,
    T1Code,
    T1Judge,
    T1Vision,
    T1Facts,
    T2Code,
    T2Design,
    T2Mockup,
    T2Facts,
    T2Judge,
    T2Boundary,
    T2Writing,
    T3Code,
    T3Research,
}

impl Duty {
    pub const ALL: [Self; 14] = [
        Self::T0Machine,
        Self::T1Code,
        Self::T1Judge,
        Self::T1Vision,
        Self::T1Facts,
        Self::T2Code,
        Self::T2Design,
        Self::T2Mockup,
        Self::T2Facts,
        Self::T2Judge,
        Self::T2Boundary,
        Self::T2Writing,
        Self::T3Code,
        Self::T3Research,
    ];
}

/// 특정 모델을 쓰지 못하게 하는 주제
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Security,
    Pretraining,
    /// 로그인, 결제, 삭제, 배포처럼 되돌리기 어려운 조작
    Boundary,
}

impl Topic {
    pub const ALL: [Self; 3] = [Self::Security, Self::Pretraining, Self::Boundary];
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub duty: Duty,
    pub topics: BTreeSet<Topic>,
    /// 검토할 결과를 만든 구독. 다른 구독을 쓸 수 있으면 피한다.
    pub avoid: BTreeSet<Provider>,
}

impl From<Duty> for Need {
    fn from(duty: Duty) -> Self {
        Self {
            duty,
            topics: BTreeSet::new(),
            avoid: BTreeSet::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// 모델 목록에서의 자리
    pub model: usize,
    pub effort: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Family {
    provider: Provider,
    id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub duty: Duty,
    pub name: String,
    pub when: String,
    picks: Vec<String>,
    #[serde(default)]
    light: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exclude {
    pub topic: Topic,
    pub when: String,
    models: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Guess {
    duty: Duty,
    topic: Option<Topic>,
    #[serde(default)]
    anywhere: bool,
    words: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    models: BTreeMap<String, Family>,
    place: Vec<Place>,
    exclude: Vec<Exclude>,
    guess: Vec<Guess>,
}

impl Default for Rules {
    fn default() -> Self {
        Self::parse(DEFAULT).expect("앱에 든 규칙은 테스트로 확인했다")
    }
}

impl Rules {
    /// 파일이 없으면 기본 규칙이다.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).context("routing.toml을 해석할 수 없음"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).context("routing.toml을 읽을 수 없음"),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let rules: Self = toml::from_str(text)?;
        for duty in Duty::ALL {
            let rows = rules.place.iter().filter(|p| p.duty == duty).count();
            ensure!(rows == 1, "{duty:?}의 배치가 {rows}개임. 하나여야 함");
        }
        for topic in Topic::ALL {
            let rows = rules.exclude.iter().filter(|e| e.topic == topic).count();
            ensure!(rows == 1, "{topic:?}의 제외 조건이 {rows}개임. 하나여야 함");
        }
        for place in &rules.place {
            ensure!(!place.picks.is_empty(), "{}에 모델이 없음", place.name);
            for pick in &place.picks {
                let (model, effort) = split(pick);
                ensure!(rules.models.contains_key(model), "모르는 모델: {pick}");
                ensure!(EFFORTS.contains(&effort), "모르는 effort: {pick}");
            }
        }
        for model in rules.exclude.iter().flat_map(|e| &e.models) {
            ensure!(rules.models.contains_key(model), "모르는 모델: {model}");
        }
        Ok(rules)
    }

    pub fn places(&self) -> &[Place] {
        &self.place
    }

    pub fn exclusions(&self) -> &[Exclude] {
        &self.exclude
    }

    pub fn place(&self, duty: Duty) -> &Place {
        let found = self.place.iter().find(|p| p.duty == duty);
        found.expect("모든 종류가 있는지 읽을 때 확인했다")
    }

    /// 낱말로 짐작한다. 틀릴 수 있으므로 이유를 함께 보여줘야 한다.
    pub fn guess(&self, task: &str) -> Need {
        let task = task.to_lowercase();
        let words: Vec<&str> = task.split(|c: char| !c.is_alphanumeric()).collect();
        let says = |word: &str, anywhere: bool| {
            // 짧은 영어 낱말은 `build`의 ui처럼 다른 낱말 안에서 걸리지 않게 통째로 맞춘다.
            if word.contains(' ') || (anywhere && !word.is_ascii()) {
                task.contains(word)
            } else if word.is_ascii() && word.len() <= 3 {
                words.contains(&word)
            } else {
                words.iter().any(|w| w.starts_with(word))
            }
        };
        let found = self
            .guess
            .iter()
            .find(|g| g.words.iter().any(|w| says(w, g.anywhere)));
        let mut need = Need::from(found.map_or(Duty::T1Code, |g| g.duty));
        need.topics.extend(found.and_then(|g| g.topic));
        need
    }

    /// 배치표에 맞는 모델이 없을 때 대신 써도 되는지. 제외한 모델과 한도를 다 쓴 모델은 안 된다.
    pub fn allows(
        &self,
        need: &Need,
        choice: &Choice,
        budgets: &HashMap<Provider, BudgetState>,
    ) -> bool {
        // 되돌리기 어려운 조작은 배치표에 적힌 모델만 쓴다.
        let boundary = need.topics.contains(&Topic::Boundary) || need.duty == Duty::T2Boundary;
        let named = |name: &String| {
            let family = &self.models[name];
            choice.provider == family.provider && choice.model.contains(&family.id)
        };
        let excluded = self
            .exclude
            .iter()
            .filter(|e| need.topics.contains(&e.topic))
            .any(|e| e.models.iter().any(named));
        !boundary && !excluded && budgets.get(&choice.provider) != Some(&BudgetState::Exhausted)
    }

    /// `models`에는 연결된 구독의 모델만 넣는다. 맞는 모델이 없으면 `None`이다.
    pub fn route(
        &self,
        need: &Need,
        models: &[Choice],
        budgets: &HashMap<Provider, BudgetState>,
    ) -> Option<Route> {
        self.route_with_resources(need, models, budgets, &ResourceContext::default())
    }

    /// PC 자원 압박도와 프로바이더별 활성 세션 부하를 함께 고려해 모델·effort를 동적으로 고른다.
    pub fn route_with_resources(
        &self,
        need: &Need,
        models: &[Choice],
        budgets: &HashMap<Provider, BudgetState>,
        resources: &ResourceContext,
    ) -> Option<Route> {
        // 되돌리기 어려운 조작은 다른 종류로 분류됐어도 그 줄의 모델만 쓴다.
        let boundary = need.topics.contains(&Topic::Boundary) || need.duty == Duty::T2Boundary;
        let duty = if boundary {
            Duty::T2Boundary
        } else {
            need.duty
        };
        let place = self.place(duty);
        let excluded = |model: &str| {
            self.exclude.iter().any(|e| {
                let applies =
                    need.topics.contains(&e.topic) || (boundary && e.topic == Topic::Boundary);
                applies && e.models.iter().any(|m| m == model)
            })
        };
        let state = |p: Provider| budgets.get(&p).copied().unwrap_or(BudgetState::Unknown);
        let active = |p: Provider| resources.active_by_provider.get(&p).copied().unwrap_or(0);
        let cost = |p: Provider| match state(p) {
            BudgetState::Low => 2,
            // 읽지 못한 사용량을 넉넉하다고 치면 바닥난 구독에 일이 몰릴 수 있다.
            BudgetState::Normal | BudgetState::Unknown if place.light => 1,
            _ => 0,
        };
        let load_penalty = |p: Provider| {
            if !place.light {
                return 0;
            }
            let count = active(p);
            if count >= BUSY_PROVIDER_THRESHOLD || resources.pressure >= ResourcePressure::Elevated
            {
                count
            } else {
                0
            }
        };
        let found = |family: &Family| {
            models
                .iter()
                .enumerate()
                .filter(|(_, m)| m.provider == family.provider && m.model.contains(&family.id))
                .max_by(|a, b| a.1.model.cmp(&b.1.model))
        };
        let picks = place.picks.iter().map(|pick| split(pick));
        let picks: Vec<_> = picks
            .map(|(model, effort)| (model, &self.models[model], effort))
            .collect();
        let (top, first) = picks
            .first()
            .map(|(model, family, _)| (*model, family.provider))?;
        let (model, choice, effort) = picks
            .iter()
            .filter(|(model, family, _)| {
                !excluded(model) && state(family.provider) != BudgetState::Exhausted
            })
            .filter_map(|(_, family, effort)| found(family).map(|(i, c)| (i, c, *effort)))
            .min_by_key(|(_, c, _)| {
                (
                    need.avoid.contains(&c.provider),
                    cost(c.provider),
                    load_penalty(c.provider),
                )
            })?;
        let provider = choice.provider;
        let first_busy = place.light
            && provider != first
            && (active(first) >= BUSY_PROVIDER_THRESHOLD
                || (resources.pressure >= ResourcePressure::Elevated
                    && active(first) > active(provider)));
        let why = if provider == first {
            match state(provider) {
                BudgetState::Low => "부족하지만 나은 대안이 없음".to_owned(),
                BudgetState::Unknown => format!("{} 우선", provider.name()),
                BudgetState::Normal => format!("{} 우선, 사용량은 보통", provider.name()),
                _ => format!("{} 사용량으로 초기화까지 충분", provider.name()),
            }
        } else if excluded(top) {
            format!("이 주제에는 {top}를 쓰지 않아서")
        } else if need.avoid.contains(&first) {
            format!("{}가 만든 결과를 다른 구독으로 검토", first.name())
        } else if first_busy && active(first) >= BUSY_PROVIDER_THRESHOLD {
            format!(
                "{} 활성 세션이 많아({}) {}로 분산",
                first.name(),
                active(first),
                provider.name()
            )
        } else if first_busy {
            format!(
                "PC 자원 압박으로 {} 대신 {}로 분산",
                first.name(),
                provider.name()
            )
        } else {
            match state(first) {
                BudgetState::Exhausted => format!("{}를 다 써서 대신", first.name()),
                BudgetState::Low => format!("{}는 초기화 전에 모자라서 대신", first.name()),
                BudgetState::Normal => format!("{}보다 여유가 있어서", provider.name()),
                _ => format!("{}를 쓸 수 없어서 대신", first.name()),
            }
        };
        let mut position = choice
            .efforts
            .iter()
            .position(|e| e == effort)
            .unwrap_or_else(|| choice.default_effort());
        let saved_effort =
            place.light && resources.pressure == ResourcePressure::High && position > 0;
        if saved_effort {
            position = position.saturating_sub(1);
        }
        let reason = if saved_effort {
            format!("{}: {why} (PC 자원 절약)", place.name)
        } else {
            format!("{}: {why}", place.name)
        };
        Some(Route {
            model,
            effort: position,
            reason,
        })
    }
}

/// `sol medium`을 모델과 effort로 나눈다.
fn split(pick: &str) -> (&str, &str) {
    pick.split_once(' ').unwrap_or((pick, ""))
}
