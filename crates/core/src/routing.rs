//! 할 일과 초기화까지 남은 사용량으로 모델을 고른다. 표는 model-routing 스킬(2026-12-22)을 옮겼다.
//!
//! 모델을 부르지 않으므로 할 일의 종류는 낱말로 짐작한다. 틀릴 수 있어 이유를 함께 보여주고
//! 시작하기 전에 사람이 바꿀 수 있게 한다.

use std::collections::HashMap;

use crate::{
    budget::BudgetState,
    session::{Choice, Provider},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 로그인, 결제, 삭제, 배포처럼 되돌리기 어려운 조작
    Boundary,
    Security,
    Design,
    Judgment,
    Debugging,
    Writing,
    Lookup,
    Build,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// 모델 목록에서의 자리
    pub model: usize,
    pub effort: usize,
    pub reason: String,
}

/// 앞에 있는 종류일수록 잘못 골랐을 때 위험해서 먼저 찾는다.
const WORDS: [(Kind, &[&str]); 7] = [
    (
        Kind::Boundary,
        &[
            "배포",
            "결제",
            "삭제",
            "지워",
            "로그인",
            "deploy",
            "delete",
            "payment",
            "login",
        ],
    ),
    (
        Kind::Security,
        &["보안", "취약", "암호", "security", "vulnerab", "crypto"],
    ),
    (
        Kind::Design,
        &["디자인", "화면", "애니메이션", "design", "ui"],
    ),
    (
        Kind::Judgment,
        &["설계", "아키텍처", "리뷰", "검토", "architect", "review"],
    ),
    (
        Kind::Debugging,
        &[
            "버그", "원인", "오류", "에러", "안 돼", "안돼", "느려", "bug", "debug", "error",
            "crash",
        ],
    ),
    (
        Kind::Writing,
        &["문서", "글", "readme", "메일", "보고서", "docs"],
    ),
    (
        Kind::Lookup,
        &["찾아", "검색", "로그", "목록", "find", "search", "list"],
    ),
];

impl Kind {
    pub fn guess(task: &str) -> Self {
        let task = task.to_lowercase();
        let words: Vec<&str> = task.split(|c: char| !c.is_alphanumeric()).collect();
        let says = |word: &str| {
            // `build`의 ui처럼 짧은 영어 낱말이 다른 낱말 안에서 걸리지 않게 한다.
            if word.is_ascii() {
                words
                    .iter()
                    .any(|w| w.starts_with(word) && (word.len() > 3 || *w == word))
            } else {
                task.contains(word)
            }
        };
        WORDS
            .iter()
            .find(|(_, list)| list.iter().any(|w| says(w)))
            .map_or(Self::Build, |(kind, _)| *kind)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Boundary => "되돌리기 어려운 작업",
            Self::Security => "보안 작업",
            Self::Design => "디자인",
            Self::Judgment => "설계와 검토",
            Self::Debugging => "원인 찾기",
            Self::Writing => "글쓰기",
            Self::Lookup => "찾기",
            Self::Build => "구현",
        }
    }

    /// 앞에서부터 1순위
    fn models(self) -> &'static [(Provider, &'static str, &'static str)] {
        use Provider::{Agy, Claude, Codex};
        match self {
            Self::Boundary => &[
                (Claude, "opus", "medium"),
                (Codex, "-sol", "medium"),
                (Agy, "neon", "high"),
            ],
            Self::Security => &[(Codex, "-astra", "high"), (Agy, "neon", "high")],
            Self::Design => &[
                (Claude, "opus", "medium"),
                (Codex, "-astra", "high"),
                (Agy, "neon", "high"),
            ],
            Self::Judgment => &[
                (Claude, "opus", "high"),
                (Codex, "-astra", "high"),
                (Agy, "neon", "high"),
            ],
            Self::Debugging => &[
                (Codex, "-astra", "medium"),
                (Claude, "opus", "medium"),
                (Agy, "neon", "high"),
            ],
            Self::Writing => &[
                (Claude, "opus", "medium"),
                (Codex, "-astra", "high"),
                (Agy, "neon", "high"),
            ],
            Self::Lookup => &[
                (Codex, "-luna", "low"),
                (Claude, "haiku", "low"),
                (Agy, "helium", "low"),
            ],
            Self::Build => &[
                (Codex, "-sol", "medium"),
                (Claude, "sonnet", "low"),
                (Agy, "helium", "medium"),
            ],
        }
    }

    /// 결과를 다시 확인하기 쉬운 일. 사용량이 더 남은 구독으로 넘겨도 손해가 작다.
    fn light(self) -> bool {
        matches!(self, Self::Lookup | Self::Build)
    }
}

/// `models`에는 연결된 구독의 모델만 넣는다. 맞는 모델이 없으면 `None`이다.
pub fn route(
    task: &str,
    models: &[Choice],
    budgets: &HashMap<Provider, BudgetState>,
) -> Option<Route> {
    let kind = Kind::guess(task);
    let state = |p: Provider| budgets.get(&p).copied().unwrap_or(BudgetState::Unknown);
    let cost = |p: Provider| match state(p) {
        BudgetState::Low => 2,
        BudgetState::Normal if kind.light() => 1,
        _ => 0,
    };
    let found = |provider: Provider, name: &str| {
        // 같은 계열이 여럿이면 버전이 높은 쪽을 쓴다.
        let same = models.iter().enumerate();
        same.filter(|(_, m)| m.provider == provider && m.model.contains(name))
            .max_by(|a, b| a.1.model.cmp(&b.1.model))
    };
    let first = kind.models().first()?.0;
    let (model, choice, effort) = kind
        .models()
        .iter()
        .filter(|(p, ..)| state(*p) != BudgetState::Exhausted)
        .filter_map(|&(p, name, effort)| found(p, name).map(|(i, c)| (i, c, effort)))
        .min_by_key(|(_, c, _)| cost(c.provider))?;
    let provider = choice.provider;
    let why = if provider == first {
        match state(provider) {
            BudgetState::Low => "부족하지만 나은 대안이 없음".to_owned(),
            BudgetState::Unknown => format!("{} 우선", provider.name()),
            BudgetState::Normal => format!("{} 우선, 사용량은 보통", provider.name()),
            _ => format!("{} 사용량으로 초기화까지 충분", provider.name()),
        }
    } else {
        match state(first) {
            BudgetState::Exhausted => format!("{}를 다 써서 대신", first.name()),
            BudgetState::Low => format!("{}는 초기화 전에 모자라서 대신", first.name()),
            BudgetState::Normal => format!("{}보다 여유가 있어서", provider.name()),
            _ => format!("{}를 쓸 수 없어서 대신", first.name()),
        }
    };
    Some(Route {
        model,
        effort: choice
            .efforts
            .iter()
            .position(|e| e == effort)
            .unwrap_or_else(|| choice.default_effort()),
        reason: format!("{}: {why}", kind.name()),
    })
}
