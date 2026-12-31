//! 세션이 어디까지 왔는지. 모델의 말과 앱이 직접 확인한 결과를 구분한다.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::Result;
use gpui::{Context, prelude::*};
use jihwi_core::{
    graph::Node,
    run::{Phase, Proof},
    transcript::{Usage, Vital},
    verify::{self, Outcome},
};

use crate::{
    alert::Alert,
    crew_map::is_group,
    theme::{Tone, state_label, tone},
    view::Jihwi,
};

pub type RunCheck =
    Arc<dyn Fn(&str, &std::path::Path, &AtomicBool) -> Result<Outcome> + Send + Sync>;

#[derive(Debug, Clone)]
pub enum CheckState {
    Running(Arc<AtomicBool>),
    Done(Outcome),
    /// 실행하지 못했거나 멈춤
    Broken(String),
    /// 확인한 뒤에 세션이 다시 일을 했다.
    Stale,
}

#[derive(Debug, Clone)]
pub struct Check {
    pub command: String,
    pub cwd: PathBuf,
    pub state: CheckState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Waiting,
    Working,
    /// 답은 했지만 앱이 확인하지 않았다.
    Answered,
    Checking,
    Passed,
    /// 실패는 아니지만 사람이 보고 정해야 한다.
    Doubtful,
    Failed,
    Other,
}

impl Jihwi {
    pub fn progress(&self, node: &Node) -> Progress {
        if self.bot_stuck(&node.address) {
            return Progress::Waiting;
        }
        match tone(&node.state) {
            Tone::Attention => return Progress::Waiting,
            Tone::Active => return Progress::Working,
            _ => {}
        }
        // 명령이 통과했어도 단계의 판정이 남았으면 완료로 보이지 않는다.
        match self.verdict(&node.address) {
            Some(Phase::Doubtful(_)) => return Progress::Doubtful,
            Some(Phase::Reviewing) => return Progress::Checking,
            Some(Phase::Accepted) => return Progress::Answered,
            _ => {}
        }
        if self.reviewing(&node.address) || self.errand_judging(&node.address) {
            return Progress::Checking;
        }
        if self.errand_passed(&node.address) {
            return Progress::Passed;
        }
        let check = self.checks.get(&node.address).map(|c| &c.state);
        match check {
            Some(CheckState::Done(outcome)) if !outcome.passed() => return Progress::Failed,
            Some(CheckState::Broken(_)) => return Progress::Failed,
            _ => {}
        }
        // 봇이 뒤에 본 것은 실패가 아니라 제안이다.
        if self.care_label(&node.address).is_none()
            && self.review_label(&node.address).is_some_and(|(_, bad)| bad)
        {
            return Progress::Doubtful;
        }
        match check {
            Some(CheckState::Running(_)) => Progress::Checking,
            Some(CheckState::Done(_)) => Progress::Passed,
            _ if self.answered.contains(&node.address) => Progress::Answered,
            _ => Progress::Other,
        }
    }

    /// 그 세션이 맡은 단계의 판정. 사람을 기다리는 단계가 하나라도 있으면 그것을 따른다.
    fn verdict(&self, address: &str) -> Option<&Phase> {
        let place = self.works.seat_of(address)?;
        let parts = self.run_of(place)?.parts.iter();
        let mine = || parts.clone().filter(|p| p.seat == Some(place.seat));
        let doubtful = mine().find(|p| matches!(p.phase, Phase::Doubtful(_)));
        doubtful.or_else(|| mine().next_back()).map(|p| &p.phase)
    }

    pub fn progress_of(&self, address: &str) -> Option<Progress> {
        self.node(address).map(|n| self.progress(n))
    }

    pub fn node(&self, address: &str) -> Option<&Node> {
        let mut nodes = self.layout.nodes.iter().map(|n| &n.node);
        nodes.find(|n| n.address == address)
    }

    pub fn progress_label(&self, node: &Node) -> String {
        if let Some(label) = self.bot_label(&node.address) {
            return label;
        }
        if let Some(trouble) = self.troubles.get(&node.address) {
            return trouble.label();
        }
        let progress = self.progress(node);
        if !matches!(progress, Progress::Working | Progress::Waiting)
            && let Some(phase @ (Phase::Doubtful(_) | Phase::Reviewing | Phase::Accepted)) =
                self.verdict(&node.address)
        {
            return phase.label().to_owned();
        }
        let failed = self
            .checks
            .get(&node.address)
            .is_some_and(|c| match &c.state {
                CheckState::Done(outcome) => !outcome.passed(),
                CheckState::Broken(_) => true,
                _ => false,
            });
        if !matches!(progress, Progress::Working | Progress::Waiting)
            && !failed
            && let Some(label) = self
                .care_label(&node.address)
                .or_else(|| Some(self.review_label(&node.address)?.0))
        {
            return label;
        }
        let label = match progress {
            Progress::Working if matches!(node.state.as_str(), "active?" | "canceling") => {
                state_label(&node.state)
            }
            Progress::Working => "작업 중",
            Progress::Answered => "응답 끝남, 확인 전",
            Progress::Checking => "완료 확인 중",
            Progress::Passed => "완료 확인됨",
            Progress::Doubtful => "확인 필요",
            Progress::Failed => "완료 확인 실패",
            Progress::Waiting | Progress::Other => state_label(&node.state),
        };
        label.to_owned()
    }

    /// 직접 띄운 세션은 프로토콜이 알려준 값을, 나머지는 기록에서 읽은 값을 쓴다.
    pub fn vital(&self, node: &Node) -> Vital {
        let mut vital = self.vitals.get(&node.address).cloned().unwrap_or_default();
        if let Some(record) = self.record(&node.address) {
            vital.usage = record.usage.or(vital.usage);
            vital.model = record
                .model
                .clone()
                .or(vital.model)
                .or(record.spec.model.clone());
            vital.effort = record.spec.effort.clone().or(vital.effort);
        }
        vital.model = vital.model.or(node.model.clone());
        vital
    }

    /// 상태가 바뀐 세션을 찾아 응답이 끝났음을 남기고, 정해 둔 확인을 다시 실행한다.
    pub(crate) fn note_progress(&mut self, before: &[(String, String)], cx: &mut Context<Self>) {
        let mut again = Vec::new();
        let mut stirred = Vec::new();
        for placed in &self.layout.nodes {
            let node = &placed.node;
            if is_group(node) {
                continue;
            }
            // 짧은 차례는 관측하는 사이에 시작하고 끝나 상태만 봐서는 알 수 없다.
            let answer = self
                .vitals
                .get(&node.address)
                .and_then(|v| v.answer.clone());
            let missed = match answer.filter(|_| self.record(&node.address).is_none()) {
                Some(answer) => {
                    let old = self
                        .last_answers
                        .insert(node.address.clone(), answer.clone());
                    old.is_some_and(|old| old != answer)
                }
                None => false,
            };
            let active = matches!(tone(&node.state), Tone::Active | Tone::Attention);
            if active || missed {
                stirred.push(node.address.clone());
                self.answered.remove(&node.address);
                if let Some(check) = self.checks.get_mut(&node.address) {
                    if let CheckState::Running(stop) = &check.state {
                        stop.store(true, Ordering::Release);
                    }
                    check.state = CheckState::Stale;
                }
            }
            if active {
                continue;
            }
            let was_active = before.iter().any(|(address, state)| {
                *address == node.address && matches!(tone(state), Tone::Active | Tone::Attention)
            });
            if (was_active || missed)
                && node.state == "idle"
                && !self.was_interrupted(&node.address)
            {
                self.answered.insert(node.address.clone());
                again.push(node.address.clone());
            }
        }
        for address in stirred {
            self.drop_review(&address);
        }
        for address in again {
            // 다른 세션을 리뷰한 답은 제 일을 끝낸 것이 아니다.
            if self.judged.remove(&address) {
                continue;
            }
            self.turn_ended(&address);
            self.hand_ended(&address);
            // 여러 세션의 작업은 답이 끝난 순간 이미 확인을 시작했다.
            let running = |c: &Check| matches!(c.state, CheckState::Running(_));
            if self.checks.get(&address).is_some_and(running) {
                continue;
            }
            match self.checks.contains_key(&address) {
                true => self.run_check(&address, cx),
                false => self.review_changes(&address, None, cx),
            }
        }
        self.ask_sessions(cx);
    }

    pub(crate) fn checking(&self, address: &str) -> bool {
        let check = self.checks.get(address).map(|c| &c.state);
        matches!(check, Some(CheckState::Running(_)))
    }

    pub(crate) fn check_stale(&self, address: &str) -> bool {
        let check = self.checks.get(address).map(|c| &c.state);
        matches!(check, Some(CheckState::Stale))
    }

    /// 앞의 결과를 버리고 다시 실행하게 한다.
    pub(crate) fn resume_checks(&mut self, address: &str) {
        if let Some(check) = self.checks.get_mut(address) {
            if let CheckState::Running(stop) = &check.state {
                stop.store(true, Ordering::Release);
            }
            check.state = CheckState::Stale;
        }
        if let Some(review) = self.reviews.get_mut(address) {
            review.fails = 0;
        }
        let mut own = self.works.list.iter_mut();
        if let Some(work) = own.find(|w| w.record.address == address) {
            work.interrupted = false;
        }
    }

    /// 완료 명령을 앱이 돌려 본 결과
    pub(crate) fn check_fact(&self, address: &str) -> Option<String> {
        let check = self.checks.get(address)?;
        Some(match &check.state {
            CheckState::Done(outcome) => outcome.evidence(&check.command),
            CheckState::Broken(why) => format!("{}: 실행하지 못함. {why}", check.command),
            CheckState::Running(_) | CheckState::Stale => return None,
        })
    }

    pub(crate) fn set_check(&mut self, address: &str, command: &str, cwd: PathBuf) {
        self.checks.insert(
            address.to_owned(),
            Check {
                command: command.to_owned(),
                cwd,
                state: CheckState::Stale,
            },
        );
    }

    pub(crate) fn run_check(&mut self, address: &str, cx: &mut Context<Self>) {
        let Some(check) = self.checks.get_mut(address) else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        if let CheckState::Running(old) = &check.state {
            old.store(true, Ordering::Release);
        }
        check.state = CheckState::Running(stop.clone());
        let (command, cwd) = (check.command.clone(), check.cwd.clone());
        let asked = command.clone();
        let (run, address, mine) = (self.run.clone(), address.to_owned(), stop.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { run(&asked, &cwd, &stop) })
                .await;
            this.update(cx, |this, cx| {
                // 그사이 다시 실행했거나 세션이 다시 일을 시작했으면 옛 결과다.
                if let Some(check) = this.checks.get_mut(&address)
                    && matches!(&check.state, CheckState::Running(now) if Arc::ptr_eq(now, &mine))
                {
                    let outcome = result.as_ref().map(Clone::clone);
                    let outcome = outcome.map_err(|e| format!("{e:#}"));
                    check.state = match result {
                        Ok(outcome) => CheckState::Done(outcome),
                        Err(e) => CheckState::Broken(format!("{e:#}")),
                    };
                    this.keep_proof(&address, &command, &outcome);
                    this.seat_checked(&address, outcome.clone(), cx);
                    this.check_decided(&address, &command, &outcome, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// 나눈 작업의 확인은 엔진이 남기므로 혼자 도는 세션의 것만 남긴다.
    fn keep_proof(&mut self, address: &str, command: &str, outcome: &Result<Outcome, String>) {
        if self.runs.checks(address) {
            return;
        }
        let task = self.node(address).map(|n| n.label.clone());
        let task = task.unwrap_or_else(|| address.to_owned());
        let ok = outcome.as_ref().is_ok_and(Outcome::passed);
        let detail = match outcome {
            Ok(outcome) => outcome.evidence(command),
            Err(reason) => format!("$ {command}\n{reason}"),
        };
        let proof = Proof::now(&task, "", "완료 명령", ok, detail);
        if let Err(e) = self.runs.prove(&proof) {
            self.works.warning = Some(Alert::failed(format!("확인 기록을 남기지 못함. {e:#}")));
        }
    }

    /// 도는 명령까지 멈추고 확인을 없앤다.
    pub(crate) fn drop_check(&mut self, address: &str) {
        if let Some(Check {
            state: CheckState::Running(stop),
            ..
        }) = self.checks.remove(address)
        {
            stop.store(true, Ordering::Release);
        }
    }

    pub(crate) fn stop_check(&mut self) -> bool {
        if let Some(address) = self.selected.clone()
            && self.reviewing(&address)
        {
            self.drop_review(&address);
            return true;
        }
        let check = self.selected.as_ref().and_then(|a| self.checks.get(a));
        if let Some(CheckState::Running(stop)) = check.map(|c| &c.state) {
            stop.store(true, Ordering::Release);
            return true;
        }
        false
    }
}

pub(crate) fn default_run() -> RunCheck {
    Arc::new(verify::run)
}

/// `claude-opus-5-6`은 아이콘으로 회사를 알 수 있으므로 `opus-5-6`만 적는다.
pub fn short_model(model: &str) -> &str {
    model.strip_prefix("claude-").unwrap_or(model)
}

pub fn tokens(count: u64) -> String {
    match count {
        ..1000 => count.to_string(),
        1000..1_000_000 => format!("{}k", count / 1000),
        _ => format!("{:.1}M", count as f64 / 1e6),
    }
}

pub fn usage_text(usage: Usage) -> String {
    let used = tokens(usage.used);
    match usage.size {
        Some(size) => {
            let note = if usage.assumed {
                ", 기본값으로 추정"
            } else {
                ""
            };
            format!("{used} / {}{note}", tokens(size))
        }
        None => format!("{used} 토큰, 한도 모름"),
    }
}
