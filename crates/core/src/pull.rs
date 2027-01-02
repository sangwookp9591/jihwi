//! 올린 PR을 합쳐지거나 닫힐 때까지 지켜보며 다음에 할 일을 정한다. 읽는 일은 `github`이 한다.

use std::collections::BTreeSet;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::github::Gh;

/// 세션에 다시 맡기는 횟수. 넘으면 사람이 본다.
pub const MAX_CHECKS: u32 = 3;
pub const MAX_CLASHES: u32 = 3;
pub const MAX_REVIEWS: u32 = 5;
/// 이만큼 이어서 읽지 못하면 사람에게 알린다.
pub const MAX_BLIND: u32 = 3;
/// 새 커밋에 검사가 하나도 없으면 CI가 없다고 보기까지 기다리는 초
pub const QUIET: i64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fixing {
    Clash,
    Checks,
    Review,
}

impl Fixing {
    pub fn title(self) -> &'static str {
        match self {
            Self::Clash => "PR 충돌 풀기",
            Self::Checks => "CI 실패 고치기",
            Self::Review => "리뷰 반영하기",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Passed,
    Failed,
    Running,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    /// 기록을 읽을 수 있는 GitHub Actions 작업. 밖의 검사면 없다.
    pub job: Option<String>,
}

/// 저장소에 권한이 있는 사람이 남긴 리뷰 하나와 그 안의 줄 댓글
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub id: u64,
    pub text: String,
}

/// 방금 읽은 PR
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub state: State,
    pub head: String,
    /// GitHub이 아직 계산하는 중이면 없다.
    pub clash: Option<bool>,
    pub checks: Vec<Check>,
    pub reviews: Vec<Said>,
}

impl Seen {
    fn any(&self, state: CheckState) -> bool {
        self.checks.iter().any(|c| c.state == state)
    }

    pub fn failed(&self) -> impl Iterator<Item = &Check> {
        let failed = |c: &&Check| c.state == CheckState::Failed;
        self.checks.iter().filter(failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    Wait,
    /// 맡길 일이 있지만 지금은 세션을 띄울 수 없다.
    Later(Fixing),
    /// 합쳐졌으면 true, 닫혔으면 false
    Ended(bool),
    /// 앱이 더 하지 않고 사람이 봐야 하는 까닭
    Hold(String),
    /// 세션에 맡길 일과 그 근거
    Fix(Fixing, String),
}

/// 작업 하나가 올린 PR
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watch {
    pub slug: String,
    pub number: u64,
    pub url: String,
    pub branch: String,
    /// 앱이 마지막으로 올린 커밋
    pub head: String,
    /// 마지막으로 올렸을 때의 단계 수. 단계가 더 있으면 고치는 중이다.
    pub parts: usize,
    pub fixing: Option<Fixing>,
    pub checks: u32,
    pub clashes: u32,
    pub reviews: u32,
    /// 마지막으로 CI와 충돌을 맡긴 커밋. 같은 커밋에는 한 번만 한다.
    pub checks_at: Option<String>,
    pub clash_at: Option<String>,
    /// 이미 맡긴 리뷰
    pub heard: BTreeSet<u64>,
    /// 고칠 것이 없다고 한 세션의 답
    pub answer: Option<String>,
    /// 세션에 맡길 차례를 기다리는지. 새 이슈보다 먼저 한다.
    pub waits: bool,
    /// 사람이 직접 맡아 앱은 지켜보기만 하는지
    pub mine: bool,
    /// 사람이 봐야 하는 까닭
    pub held: Option<String>,
    /// 이어서 읽지 못한 횟수와 그 까닭
    pub blind: u32,
    pub error: Option<String>,
    pub read_at: Option<i64>,
    /// 마지막으로 읽은 GitHub의 커밋과 상태
    pub latest: Option<String>,
    /// 그 커밋을 처음 읽은 시각
    pub latest_at: Option<i64>,
    pub line: String,
    /// 검사를 모두 통과하고 충돌이 없는지
    pub ready: bool,
    /// 합쳐졌거나 닫혔으면 합쳐졌는지
    pub over: Option<bool>,
}

impl Watch {
    /// 무엇을 할지만 정한다. 실제로 시작하면 `began`을 부른다.
    pub fn next(&self, seen: &Seen) -> Next {
        match seen.state {
            State::Merged => return Next::Ended(true),
            State::Closed => return Next::Ended(false),
            State::Open if self.mine => return Next::Wait,
            State::Open => {}
        }
        if seen.head != self.head {
            return Next::Hold(
                "앱이 올리지 않은 커밋이 PR에 있어 더 고치지 않음. 이어서 맡기면 그 커밋 위에서 고칩니다."
                    .into(),
            );
        }
        let over =
            |what: &str, most: u32| Next::Hold(format!("{what}을(를) {most}번 고쳤는데 다시 생김"));
        let here = Some(&self.head);
        if seen.clash == Some(true) && self.clash_at.as_ref() != here {
            return match self.clashes >= MAX_CLASHES {
                true => over("충돌", MAX_CLASHES),
                false => Next::Fix(
                    Fixing::Clash,
                    "원격 브랜치에 새로 들어온 변경과 이 PR이 충돌합니다.".into(),
                ),
            };
        }
        // 도는 검사가 남았으면 모두 끝난 뒤 한 번에 맡긴다.
        let failed = seen.any(CheckState::Failed) && !seen.any(CheckState::Running);
        let names = || {
            let names: Vec<_> = seen.failed().map(|c| c.name.as_str()).collect();
            names.join(", ")
        };
        if failed && self.checks_at.as_ref() != here {
            if seen.failed().all(|c| c.job.is_none()) {
                return Next::Hold(format!(
                    "앱이 기록을 읽을 수 없는 검사가 실패함: {}",
                    names()
                ));
            }
            return match self.checks >= MAX_CHECKS {
                true => over("CI 실패", MAX_CHECKS),
                false => Next::Fix(Fixing::Checks, format!("실패한 검사: {}", names())),
            };
        }
        let new: Vec<_> = seen
            .reviews
            .iter()
            .filter(|r| !self.heard.contains(&r.id))
            .collect();
        if !new.is_empty() {
            let texts: Vec<_> = new.iter().map(|r| r.text.as_str()).collect();
            return match self.reviews >= MAX_REVIEWS {
                true => over("리뷰의 지적", MAX_REVIEWS),
                false => Next::Fix(Fixing::Review, texts.join("\n\n")),
            };
        }
        if let Some(answer) = &self.answer {
            return Next::Hold(format!("맡은 세션이 아무것도 고치지 않음\n\n{answer}"));
        }
        if failed {
            return Next::Hold(format!("고친 것을 올리지 않아 아직 실패함: {}", names()));
        }
        Next::Wait
    }

    /// 읽은 것을 적는다. 화면과 알림은 이것만 본다.
    pub fn note(&mut self, seen: &Seen, next: &Next, now: i64) {
        (self.blind, self.error, self.read_at) = (0, None, Some(now));
        if self.latest.as_ref() != Some(&seen.head) || self.latest_at.is_none() {
            (self.latest, self.latest_at) = (Some(seen.head.clone()), Some(now));
        }
        // 올린 직후에는 CI가 아직 뜨지 않아 검사가 없는 것처럼 보인다.
        let early = seen.checks.is_empty() && self.latest_at.is_some_and(|at| now - at < QUIET);
        let count = |state| seen.checks.iter().filter(|c| c.state == state).count();
        let (failed, running) = (count(CheckState::Failed), count(CheckState::Running));
        let checks = match seen.checks.len() {
            0 if early => "검사가 뜨기를 기다림".to_owned(),
            0 => "검사 없음".to_owned(),
            _ if failed > 0 => format!("검사 {failed}개 실패"),
            _ if running > 0 => format!("검사 {running}개 도는 중"),
            all => format!("검사 {all}개 통과"),
        };
        self.line = match seen.clash {
            Some(true) => format!("충돌함, {checks}"),
            _ => checks,
        };
        let passed = failed + running == 0 && !early;
        self.ready = seen.clash == Some(false) && passed && *next == Next::Wait;
        self.waits = matches!(next, Next::Later(_));
        if self.waits {
            self.line += ", 고칠 차례를 기다림";
        }
        self.held = match next {
            Next::Hold(why) => Some(why.clone()),
            _ => None,
        };
        if let Next::Ended(merged) = next {
            self.over = Some(*merged);
        }
    }

    pub fn missed(&mut self, why: String) {
        self.blind += 1;
        self.error = Some(why);
    }

    /// 세션에 맡기기 시작했다. `seen`에 있던 리뷰는 다시 맡기지 않는다.
    pub fn began(&mut self, fixing: Fixing, seen: &Seen) {
        let head = Some(self.head.clone());
        match fixing {
            Fixing::Clash => (self.clashes, self.clash_at) = (self.clashes + 1, head),
            Fixing::Checks => (self.checks, self.checks_at) = (self.checks + 1, head),
            Fixing::Review => {
                self.reviews += 1;
                self.heard.extend(seen.reviews.iter().map(|r| r.id));
            }
        }
        (self.fixing, self.answer, self.ready) = (Some(fixing), None, false);
        self.waits = false;
    }

    /// 고친 커밋을 올렸다.
    pub fn pushed(&mut self, head: String, parts: usize) {
        (self.head, self.parts) = (head, parts);
        (self.fixing, self.answer, self.held) = (None, None, None);
        (self.ready, self.line) = (false, "방금 올림".into());
    }

    /// 세션이 고칠 것이 없다고 했다.
    pub fn answered(&mut self, text: String) {
        self.fixing = None;
        self.held = Some(format!("맡은 세션이 아무것도 고치지 않음\n\n{text}"));
        self.answer = Some(text);
    }

    /// 사람이 직접 맡는다.
    pub fn take_over(&mut self) {
        (self.mine, self.fixing, self.held) = (true, None, None);
        self.waits = false;
    }

    /// 지금 PR의 커밋부터 횟수를 새로 세며 다시 맡는다.
    pub fn hand_back(&mut self) {
        if let Some(latest) = self.latest.clone() {
            self.head = latest;
        }
        (self.mine, self.held, self.answer) = (false, None, None);
        (self.checks, self.clashes, self.reviews) = (0, 0, 0);
        (self.checks_at, self.clash_at) = (None, None);
    }

    /// 사람이 봐야 하면 그 까닭
    pub fn trouble(&self) -> Option<String> {
        if self.blind >= MAX_BLIND {
            let why = self.error.as_deref().unwrap_or_default();
            return Some(format!(
                "GitHub에서 PR을 {}번 이어서 읽지 못함. {why}",
                self.blind
            ));
        }
        self.held.clone()
    }

    /// 지금 상태 한 줄
    pub fn status(&self) -> String {
        let number = self.number;
        match self.over {
            Some(true) => return format!("PR #{number} 합쳐짐"),
            Some(false) => return format!("PR #{number} 닫힘"),
            None => {}
        }
        if self.trouble().is_some() {
            return format!("PR #{number}: 사람을 기다림");
        }
        let how = match self.ready {
            true => "합칠 수 있음",
            false => "지켜보는 중",
        };
        let line = match self.line.is_empty() {
            true => String::new(),
            false => format!(", {}", self.line),
        };
        let mine = if self.mine { ", 내가 맡음" } else { "" };
        format!("PR #{number} {how}{line}{mine}")
    }

    /// 앞으로 다시 맡길 수 있는 횟수
    pub fn left(&self) -> String {
        format!(
            "CI {}번, 충돌 {}번, 리뷰 {}번",
            MAX_CHECKS.saturating_sub(self.checks),
            MAX_CLASHES.saturating_sub(self.clashes),
            MAX_REVIEWS.saturating_sub(self.reviews)
        )
    }
}

/// PR을 읽고 할 일을 정한다. `may`가 false면 세션에 맡길 일이 있어도 기다린다.
pub fn look(gh: &Gh, watch: &Watch, base: &str, may: bool) -> Result<(Seen, Next)> {
    let seen = gh.seen(&watch.slug, watch.number)?;
    let next = match watch.next(&seen) {
        Next::Fix(fixing, _) if !may => Next::Later(fixing),
        Next::Fix(Fixing::Checks, names) => {
            // 원래 브랜치에서도 실패하는 검사는 이 PR의 탓이 아니다.
            let before = gh.failing_at(&watch.slug, base)?;
            let (old, own): (Vec<_>, Vec<_>) =
                seen.failed().partition(|c| before.contains(&c.name));
            let old: Vec<_> = old.into_iter().map(|c| c.name.as_str()).collect();
            let own: Vec<_> = own
                .into_iter()
                .filter_map(|c| Some((c, c.job.as_ref()?)))
                .collect();
            if own.is_empty() {
                let old = match old.is_empty() {
                    true => names,
                    false => format!("{base}에서도 실패하는 검사: {}", old.join(", ")),
                };
                Next::Hold(format!("이 PR이 고칠 수 없는 CI 실패. {old}"))
            } else {
                let mut text = names;
                if !old.is_empty() {
                    text += &format!(
                        "\n{base}에서도 실패하므로 고치지 않아도 되는 검사: {}",
                        old.join(", ")
                    );
                }
                // 기록이 길어 앞의 몇 개만 준다. 고치고 나면 남은 것이 다시 온다.
                for (check, job) in own.into_iter().take(3) {
                    let log = gh.failed_log(&watch.slug, job)?;
                    text += &format!("\n\n### {}\n```\n{log}\n```", check.name);
                }
                Next::Fix(Fixing::Checks, text)
            }
        }
        next => next,
    };
    Ok((seen, next))
}
