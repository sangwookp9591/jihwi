//! 여러 세션이 나눠 하는 작업을 실행하고 보여주는 화면. 무엇을 할지는 `core::run`이 정한다.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result};
use gpui::{
    Animation, AnimationExt, Context, FontWeight, Role, ScrollHandle, Window, div, ease_out_quint,
    prelude::*, px,
};
use jihwi_core::{
    budget::BudgetState,
    model::{Certainty, Fact, LinkKind},
    plan::{Pattern, Plan},
    run::{Action, Journal, MAX_ATTEMPTS, Phase, Proof, Run},
    session::{Line, Provider, Spec},
    verify::Outcome,
    worktree::{Ground, Repo},
};

use crate::{
    command::{
        Approve, Delete, Dismiss, Inbox, Interrupt, MoveRight, NextAttention, Open, PlanWork,
    },
    plan::{turn_effort, turn_model},
    progress::short_model,
    theme::{Theme, color},
    view::{ActionOf, Detail, Jihwi, LEAVE, popup, row},
    work::{Confirm, EXIT_LIMIT, Mode, full_percent, shorten},
};

/// 작업을 끝맺는 방법. 둘 다 사람이 확인한 뒤에 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    /// 결과를 사용자의 폴더에 합친다.
    Merge,
    /// 결과를 버린다.
    Discard,
}

#[derive(Default)]
pub(crate) struct Runs {
    pub now: Option<Run>,
    journal: Option<Journal>,
    /// worktree를 만들 폴더
    grounds: PathBuf,
    /// 확인 중인 세션의 주소와 단계
    checking: HashMap<String, usize>,
    /// 시작하거나 끝맺는 중
    busy: bool,
    /// 뒤에서 도는 git 명령의 수
    pending: usize,
    /// 도는 검토를 멈추는 표시
    reviews: Vec<Arc<AtomicBool>>,
    row: usize,
    pub scroll: ScrollHandle,
}

impl Runs {
    fn folder(&self, id: &str) -> PathBuf {
        self.grounds.join(id)
    }

    /// 나눈 작업의 단계를 확인하는 중인지
    pub fn checks(&self, address: &str) -> bool {
        self.checking.contains_key(address)
    }

    pub fn proofs(&self, limit: usize) -> Result<Vec<Proof>> {
        let journal = self.journal.as_ref();
        journal.map_or(Ok(Vec::new()), |j| j.proofs(limit))
    }

    pub fn prove(&self, proof: &Proof) -> Result<()> {
        self.journal.as_ref().map_or(Ok(()), |j| j.prove(proof))
    }

    pub fn forget_proofs(&self) -> Result<()> {
        self.journal.as_ref().map_or(Ok(()), Journal::forget_proofs)
    }

    /// 세션 사이의 순서와 토론을 그래프의 선으로 보여준다.
    pub fn links(&self, address: impl Fn(usize, usize) -> Option<String>) -> Vec<Fact> {
        let Some(run) = &self.now else {
            return Vec::new();
        };
        let mut pairs = Vec::new();
        for (at, part) in run.parts.iter().enumerate() {
            let Some(seat) = part.seat else {
                continue;
            };
            let to = address(seat, 0);
            for who in 1..jihwi_core::plan::DEBATERS {
                pairs.push((address(seat, who), to.clone(), "의견을 모음"));
            }
            for &before in &run.plan.steps[at].after {
                let from = run.parts[before].seat.and_then(|s| address(s, 0));
                pairs.push((from, to.clone(), "앞 단계의 결과를 넘김"));
            }
        }
        let mut links: Vec<Fact> = Vec::new();
        for (from, to, evidence) in pairs {
            if let (Some(from), Some(to)) = (from, to)
                && from != to
            {
                links.push(Fact::Link {
                    id: format!("run/{from}/{to}"),
                    from,
                    to,
                    kind: LinkKind::Relays,
                    certainty: Certainty::Confirmed,
                    evidence: evidence.into(),
                    at: None,
                });
            }
        }
        links
    }
}

fn title(task: &str) -> String {
    let line = task.trim().lines().next().unwrap_or_default();
    line.chars().take(60).collect()
}

/// 지금 작업이 어디까지 왔는지 한 줄로
fn summary(run: &Run) -> (String, bool) {
    let done = run.parts.iter().filter(|p| p.phase.done()).count();
    let failed = run
        .parts
        .iter()
        .any(|p| matches!(p.phase, Phase::Failed(_)));
    let doubtful = run
        .parts
        .iter()
        .any(|p| matches!(p.phase, Phase::Doubtful(_)));
    let (state, attention) = if run.done() {
        ("모두 끝남, 합치기 전", true)
    } else if run.halted {
        ("멈춤", true)
    } else if doubtful {
        ("확인할 단계 있음", true)
    } else if failed {
        ("실패한 단계 있음", true)
    } else {
        ("진행 중", false)
    };
    (
        format!("작업 {done}/{} {state}", run.parts.len()),
        attention,
    )
}

impl Jihwi {
    /// 저장해 둔 작업을 불러온다. 사람이 이어 하기를 고를 때까지 아무것도 실행하지 않는다.
    pub fn load_runs(&mut self, file: &Path, grounds: PathBuf) {
        self.runs.grounds = grounds;
        let loaded = Journal::open(file).and_then(|journal| {
            let last = journal.last();
            self.runs.journal = Some(journal);
            last
        });
        match loaded {
            Ok(Some(run)) => {
                self.works.warning = Some(format!(
                    "끝맺지 않은 작업이 있음: {}. ⌘P로 보기",
                    title(&run.plan.task)
                ));
                self.runs.now = Some(run);
            }
            Ok(None) => {}
            Err(e) => self.works.warning = Some(format!("{e:#}")),
        }
    }

    pub fn run_now(&self) -> Option<&Run> {
        self.runs.now.as_ref()
    }

    pub(crate) fn has_run(&self) -> bool {
        self.runs.now.is_some()
    }

    pub(crate) fn show_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_run() {
            self.works.mode = Mode::Run;
            self.clear_input(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn begin_run(
        &mut self,
        mut plan: Plan,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_run() || self.runs.busy {
            self.works.warning =
                Some("앞의 작업을 먼저 합치거나 버려야 함. esc로 나가 ⌘P로 보기".into());
            return;
        }
        if plan.steps.iter().any(|s| s.assigned.is_none()) {
            self.works.warning = Some("모델을 고르지 않은 단계가 있음".into());
            return;
        }
        plan.assign_others(
            &self.works.rules,
            &self.usable_models(),
            &self.budget_states(),
        );
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let id = now.map_or(0, |d| d.as_millis()).to_string();
        self.runs.busy = true;
        self.runs.row = 0;
        self.works.mode = Mode::Browse;
        self.clear_input(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let folder = root.clone();
            let repo = cx
                .background_spawn(async move { Repo::find(&folder) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.runs.busy = false;
                this.runs.now = Some(Run::new(id, plan, root, repo));
                this.slow_run();
                this.show_run(window, cx);
                this.drive(Vec::new(), cx);
            })
            .ok();
        })
        .detach();
    }

    /// 엔진이 시킨 일을 하고, 더 시작할 단계가 있으면 이어서 시작한다.
    pub(crate) fn drive(&mut self, actions: Vec<Action>, cx: &mut Context<Self>) {
        let mut queue = VecDeque::from(actions);
        loop {
            let Some(action) = queue.pop_front() else {
                let more = self
                    .runs
                    .now
                    .as_mut()
                    .map(Run::start_ready)
                    .unwrap_or_default();
                if more.is_empty() {
                    break;
                }
                queue.extend(more);
                continue;
            };
            queue.extend(self.act(action, cx));
        }
        self.save_run();
        self.refresh(cx);
    }

    fn save_run(&mut self) {
        let proofs = self.runs.now.as_mut().map(Run::take_proofs);
        for proof in proofs.unwrap_or_default() {
            if let Err(e) = self.runs.prove(&proof) {
                self.works.warning = Some(format!("확인 기록을 남기지 못함. {e:#}"));
            }
        }
        if let (Some(journal), Some(run)) = (&self.runs.journal, &self.runs.now)
            && let Err(e) = journal.save(run)
        {
            self.works.warning = Some(format!("작업을 저장하지 못함. {e:#}"));
        }
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) -> Vec<Action> {
        let Some(run) = &mut self.runs.now else {
            return Vec::new();
        };
        let (id, repo, root) = (run.id.clone(), run.repo.clone(), run.root.clone());
        match action {
            Action::Prepare {
                part,
                turn,
                seat,
                commits,
            } => {
                let folder = self.runs.folder(&id).join(seat.to_string());
                self.in_background(
                    id,
                    cx,
                    move || match repo {
                        Some(repo) => repo.prepare(&folder, &commits),
                        None => Ok(Ground {
                            cwd: root,
                            conflicts: Vec::new(),
                            start: None,
                        }),
                    },
                    move |run, ground| run.prepared(part, turn, ground),
                );
                Vec::new()
            }
            Action::Seal {
                part,
                turn,
                seat,
                title,
                wanted,
                start,
            } => {
                let folder = self.runs.folder(&id).join(seat.to_string());
                self.in_background(
                    id,
                    cx,
                    move || {
                        let repo = repo.as_ref();
                        repo.map(|r| r.seal(&folder, &title, &wanted, start.as_deref()))
                            .transpose()
                    },
                    move |run, commit| run.sealed(part, turn, commit),
                );
                Vec::new()
            }
            Action::Review {
                part,
                turn,
                by,
                cwd,
                prompt,
            } => {
                let stop = Arc::new(AtomicBool::new(false));
                self.runs.reviews.push(stop.clone());
                let review = self.works.review.clone();
                self.in_background(
                    id,
                    cx,
                    move || review(&by, cwd, &prompt, &stop),
                    move |run, verdict| run.reviewed(part, turn, verdict),
                );
                Vec::new()
            }
            Action::Start {
                seat,
                who,
                assigned,
                cwd,
                prompt,
            } => {
                self.leave_seat(seat, who);
                let spec = Spec {
                    provider: assigned.provider,
                    model: Some(assigned.model),
                    effort: assigned.effort,
                    cwd,
                    resume: None,
                    prompt,
                    read_only: self.may_not_act((seat, who)),
                };
                if let Some((key, _)) = self.open_session(spec, false, cx) {
                    self.works.seat(key, (seat, who));
                    return Vec::new();
                }
                let reason = self.works.warning.clone().unwrap_or_default();
                let run = self.runs.now.as_mut();
                run.map(|run| run.exited(seat, who, reason, false))
                    .unwrap_or_default()
            }
            Action::Send { seat, who, prompt } => {
                let Some(work) = self.works.seated((seat, who)) else {
                    return run.exited(seat, who, "세션이 없음".into(), false);
                };
                if !run.debating(seat)
                    && full_percent(work.record.usage, &self.works.settings).is_some()
                {
                    return run.renew(seat);
                }
                let key = work.key;
                self.works.tell(key, &prompt);
                Vec::new()
            }
            Action::Check {
                part,
                seat,
                command,
                cwd,
            } => {
                let work = self.works.seated((seat, 0));
                let address =
                    work.map_or_else(|| format!("run:{part}"), |w| w.record.address.clone());
                self.runs.checking.insert(address.clone(), part);
                self.set_check(&address, &command, cwd);
                self.run_check(&address, cx);
                Vec::new()
            }
            Action::Close { seat, who } => {
                self.leave_seat(seat, who);
                Vec::new()
            }
        }
    }

    /// 느린 git 명령을 뒤에서 실행하고 결과를 엔진에 알린다.
    fn in_background<T: Send + 'static>(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        then: impl FnOnce(&mut Run, Result<T>) -> Vec<Action> + 'static,
    ) {
        self.runs.pending += 1;
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { work() }).await;
            this.update(cx, |this, cx| {
                this.runs.pending -= 1;
                // 그사이 버린 작업이면 할 일이 없다.
                if let Some(run) = this.runs.now.as_mut().filter(|r| r.id == id) {
                    let actions = then(run, result);
                    this.drive(actions, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn leave_seat(&mut self, seat: usize, who: usize) {
        let key = self.works.seated((seat, who)).map(|w| w.key);
        if let Some(work) = key.and_then(|key| self.works.remove(key)) {
            self.drop_check(&work.record.address);
            work.agent.close();
        }
    }

    /// 작업에 속한 세션의 한 차례가 끝났다.
    pub(crate) fn seat_answered(
        &mut self,
        place: (usize, usize),
        answer: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(run) = &mut self.runs.now {
            let actions = run.answered(place.0, place.1, answer);
            self.drive(actions, cx);
        }
    }

    pub(crate) fn seat_left(
        &mut self,
        place: (usize, usize),
        reason: String,
        by_hand: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(run) = &mut self.runs.now {
            let actions = run.exited(place.0, place.1, reason, by_hand);
            self.drive(actions, cx);
        }
    }

    pub(crate) fn seat_checked(
        &mut self,
        address: &str,
        outcome: Result<Outcome, String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(part) = self.runs.checking.remove(address)
            && let Some(run) = &mut self.runs.now
        {
            let actions = run.checked(part, outcome);
            self.drive(actions, cx);
        }
    }

    /// 토론하는 세션은 파일을 고칠 수 없으므로 승인 요청을 앱이 거부한다.
    pub(crate) fn may_not_act(&self, place: (usize, usize)) -> bool {
        self.runs.now.as_ref().is_some_and(|r| r.debating(place.0))
    }

    /// 단계를 맡아 아직 끝나지 않은 세션
    pub(crate) fn on_duty(&self, address: &str) -> bool {
        let seat = self.works.seat_of(address);
        let run = self.runs.now.as_ref();
        seat.zip(run)
            .is_some_and(|((seat, _), run)| run.part_at(seat).is_some())
    }

    /// 구독 사용량이 부족해지면 동시에 도는 세션을 줄인다.
    pub(crate) fn slow_run(&mut self) {
        let budgets = self.budget_states();
        let low = |s: &BudgetState| matches!(s, BudgetState::Low | BudgetState::Exhausted);
        let short: Vec<Provider> = budgets
            .into_iter()
            .filter(|(_, s)| low(s))
            .map(|(p, _)| p)
            .collect();
        if let Some(run) = &mut self.runs.now
            && run.slow_down(&short)
        {
            self.save_run();
        }
    }

    fn close_seats(&mut self) -> Vec<crate::work::Work> {
        for stop in self.runs.reviews.drain(..) {
            stop.store(true, Ordering::Release);
        }
        let closing = self.works.take_seated();
        for work in &closing {
            self.drop_check(&work.record.address);
            work.agent.close();
        }
        for address in std::mem::take(&mut self.runs.checking).into_keys() {
            self.drop_check(&address);
        }
        closing
    }

    /// 도는 세션을 모두 끝낸다. 하던 변경은 worktree에 남아 이어 할 수 있다.
    pub(crate) fn halt_run(&mut self) {
        if let Some(run) = self.runs.now.as_mut().filter(|r| !r.done()) {
            run.halt();
            self.close_seats();
            self.save_run();
        }
    }

    pub(crate) fn can_halt(&self) -> bool {
        matches!(self.works.mode, Mode::Run)
            && self.run_now().is_some_and(|r| !r.halted && !r.done())
    }

    /// 고른 단계가 사람의 판단을 기다리는지
    pub(crate) fn doubtful_row(&self) -> Option<usize> {
        let part = self.runs.row.checked_sub(1)?;
        let run = self.runs.now.as_ref()?;
        matches!(run.parts.get(part)?.phase, Phase::Doubtful(_)).then_some(part)
    }

    /// 확인이 필요한 단계를 받아들이거나 다시 맡긴다.
    pub(crate) fn settle_step(&mut self, accept: bool, cx: &mut Context<Self>) {
        let part = self.doubtful_row();
        if let (Some(part), Some(run)) = (part, &mut self.runs.now) {
            if accept {
                run.accept(part);
            } else {
                run.retry(part);
            }
            self.works.calm();
            self.drive(Vec::new(), cx);
        }
    }

    pub(crate) fn seat_replied(&mut self, place: (usize, usize), model: String) {
        if let Some(run) = &mut self.runs.now {
            run.replied(place.0, place.1, model);
            self.save_run();
        }
    }

    pub(crate) fn step_run(&mut self, down: isize, right: isize, cx: &mut Context<Self>) {
        let models = self.usable_models();
        let Some(run) = &mut self.runs.now else {
            return;
        };
        let at = self.runs.row.saturating_add_signed(down);
        self.runs.row = at.min(run.parts.len());
        if right != 0 {
            match self.runs.row.checked_sub(1) {
                None => run.turn_pattern(right),
                Some(part) if run.can_reassign(part) => {
                    let step = &mut run.plan.steps[part];
                    step.assigned = turn_model(step.assigned.as_ref(), &models, right);
                }
                Some(_) => {
                    self.works.warning = Some("도는 단계와 끝난 단계는 바꿀 수 없음".into());
                }
            }
            self.drive(Vec::new(), cx);
        }
        cx.notify();
    }

    /// 패턴 줄에서는 동시 세션 수를, 실패한 단계는 다시 맡기고, 기다리는 단계는 effort를 바꾼다.
    pub(crate) fn turn_run(&mut self, cx: &mut Context<Self>) {
        let models = self.usable_models();
        let Some(run) = &mut self.runs.now else {
            return;
        };
        match self.runs.row.checked_sub(1) {
            None if run.repo.is_none() => {
                self.works.warning = Some("git 저장소가 아니면 한 단계씩만 실행할 수 있음".into());
            }
            None => run.plan.turn_together(),
            Some(part) if run.retry(part) => {}
            Some(part) if run.can_reassign(part) => {
                if let Some(assigned) = &mut run.plan.steps[part].assigned {
                    turn_effort(assigned, &models);
                }
            }
            Some(_) => {}
        }
        self.drive(Vec::new(), cx);
    }

    pub(crate) fn enter_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = &mut self.runs.now else {
            return;
        };
        if let Some(part) = self.runs.row.checked_sub(1) {
            let work = run.parts[part]
                .seat
                .and_then(|seat| self.works.seated((seat, 0)));
            let Some(address) = work.map(|w| w.record.address.clone()) else {
                self.works.warning = Some("이 단계의 세션이 지금은 없음".into());
                return;
            };
            self.works.mode = Mode::Browse;
            self.selected = Some(address);
            self.detail = Detail::Open;
            if let Some(index) = self.selected_index() {
                self.reveal(index, window);
            }
        } else if run.done() {
            self.ask_end(End::Merge, cx);
        } else if run.halted && self.runs.pending > 0 {
            self.works.warning = Some("하던 일을 정리하는 중. 잠시 뒤에 다시".into());
        } else if run.halted {
            run.resume();
            self.drive(Vec::new(), cx);
        }
        cx.notify();
    }

    /// 합치거나 버리기 전에 무엇이 바뀌는지 보여준다.
    pub(crate) fn ask_end(&mut self, end: End, cx: &mut Context<Self>) {
        let Some(run) = self.runs.now.as_ref().filter(|_| !self.runs.busy) else {
            return;
        };
        let (id, repo, results) = (run.id.clone(), run.repo.clone(), run.results());
        cx.spawn(async move |this, cx| {
            let found = repo.clone();
            let changes = cx
                .background_spawn(async move { found.map(|r| r.summary(&results)).transpose() })
                .await;
            this.update(cx, |this, cx| {
                let here = matches!(this.works.mode, Mode::Run);
                let same = this.runs.now.as_ref().is_some_and(|r| r.id == id);
                if here && same {
                    let confirm = this.confirm_run(end, repo, changes.map(Option::flatten));
                    this.works.mode = Mode::Confirm(confirm);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn confirm_run(
        &self,
        end: End,
        repo: Option<Repo>,
        changes: Result<Option<String>>,
    ) -> Confirm {
        let mut detail = Vec::new();
        let run = self.runs.now.as_ref();
        match (&repo, end) {
            (None, _) => detail.push("파일은 이미 폴더에 있고 그대로 둡니다.".to_owned()),
            (Some(repo), End::Merge) => {
                detail.push(format!(
                    "폴더: {}",
                    shorten(&repo.top.display().to_string())
                ));
                detail.push(format!(
                    "브랜치: {}",
                    repo.branch.as_deref().unwrap_or("없음")
                ));
            }
            (Some(_), End::Discard) => {
                detail.push("작업용 폴더와 그 안의 변경을 지웁니다. 되돌릴 수 없습니다.".into());
                detail.push("원래 폴더는 바뀌지 않습니다.".into());
            }
        }
        if repo.is_some() {
            detail.push(match changes {
                Ok(Some(changes)) => format!("변경: {changes}"),
                Ok(None) => "변경: 없음".into(),
                Err(e) => format!("변경을 읽지 못함. {e:#}"),
            });
        }
        let unchecked = run.map_or(0, |r| {
            let unchecked = r.parts.iter().filter(|p| p.phase == Phase::Unchecked);
            unchecked.count()
        });
        if end == End::Merge && unchecked > 0 {
            detail.push(format!(
                "명령으로 확인하지 않은 단계가 {unchecked}개 있습니다."
            ));
        }
        let count = |f: fn(&jihwi_core::run::Part) -> bool| {
            run.map_or(0, |r| r.parts.iter().filter(|p| f(p)).count())
        };
        let accepted = count(|p| p.phase == Phase::Accepted);
        let unreviewed = count(|p| p.unreviewed);
        if end == End::Merge && accepted > 0 {
            detail.push(format!(
                "문제를 보고도 받아들인 단계가 {accepted}개 있습니다."
            ));
        }
        if end == End::Merge && unreviewed > 0 {
            detail.push(format!(
                "교차 검토를 받지 못한 단계가 {unreviewed}개 있습니다."
            ));
        }
        detail.push("이 작업의 세션을 모두 끝냅니다. 대화 기록은 남습니다.".into());
        let name = run.map(|r| title(&r.plan.task)).unwrap_or_default();
        let (action, word) = match (end, &repo) {
            (End::Merge, Some(_)) => ("작업 합치기", None),
            (End::Discard, Some(_)) => ("작업 버리기", Some("삭제")),
            (_, None) => ("작업 끝맺기", None),
        };
        Confirm {
            title: format!("{action}: {name}"),
            detail,
            word,
            end: Some(end),
            ..Confirm::default()
        }
    }

    pub(crate) fn end_run(&mut self, end: End, cx: &mut Context<Self>) {
        let Some(run) = self.runs.now.as_mut().filter(|_| !self.runs.busy) else {
            return;
        };
        self.runs.busy = true;
        if end == End::Discard {
            run.halt();
            self.save_run();
        }
        let Some(run) = &self.runs.now else {
            return;
        };
        let (repo, results) = (run.repo.clone(), run.results());
        let (id, name) = (run.id.clone(), title(&run.plan.task));
        let folder = self.runs.folder(&id);
        let mut closing = Vec::new();
        if end == End::Discard {
            closing = self.close_seats();
        }
        self.works.warning = Some("작업을 끝맺는 중".into());
        cx.spawn(async move |this, cx| {
            if end == End::Merge
                && let Some(repo) = repo.clone()
            {
                let place = folder.join("merge");
                let merged = cx
                    .background_spawn(async move { repo.merge(&results, &name, &place) })
                    .await;
                let stopped = this.update(cx, |this, cx| {
                    if let Err(e) = &merged {
                        this.runs.busy = false;
                        this.works.warning = Some(format!("{e:#}"));
                        cx.notify();
                    }
                    merged.is_err()
                });
                if stopped.unwrap_or(true) {
                    return;
                }
            }
            if end == End::Merge {
                let Ok(works) = this.update(cx, |this, _| this.close_seats()) else {
                    return;
                };
                closing = works;
            }
            // 아직 쓰고 있는 폴더를 지우지 않도록 끝날 때까지 기다린다.
            let step = Duration::from_millis(100);
            let mut waited = Duration::ZERO;
            while waited < EXIT_LIMIT {
                let pending = this.read_with(cx, |this, _| this.runs.pending);
                if pending.unwrap_or(0) == 0 && closing.iter().all(|w| w.agent.closed()) {
                    break;
                }
                cx.background_executor().timer(step).await;
                waited += step;
            }
            let left = folder.clone();
            let removed = cx
                .background_spawn(async move {
                    let removed = repo.map(|repo| repo.remove(&folder));
                    removed.transpose().map(drop)
                })
                .await;
            this.update(cx, |this, cx| {
                this.runs.busy = false;
                this.runs.now = None;
                let closed = this.runs.journal.as_ref().map(|j| j.close(&id));
                let result = removed
                    .with_context(|| format!("작업용 폴더가 남음: {}", left.display()))
                    .and(closed.transpose().map(drop));
                this.works.warning = Some(match (result, end) {
                    (Err(e), _) => format!("{e:#}"),
                    (Ok(()), End::Merge) => "작업을 끝맺음".into(),
                    (Ok(()), End::Discard) => "작업을 버림".into(),
                });
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn run_hints(&self) -> Vec<(String, &'static str, Option<ActionOf>)> {
        let Some(run) = &self.runs.now else {
            return Vec::new();
        };
        let hint = |key: &str, label, action| (key.to_owned(), label, action);
        let mut hints = vec![hint("↑↓", "고르기", None)];
        let open: Option<ActionOf> = Some(|| Box::new(Open));
        let side: Option<ActionOf> = Some(|| Box::new(MoveRight));
        let tab: Option<ActionOf> = Some(|| Box::new(NextAttention));
        match self.runs.row.checked_sub(1) {
            None => {
                if run.done() {
                    hints.push(hint("↩", "합치기", open));
                } else {
                    if run.halted {
                        hints.push(hint("↩", "이어 하기", open));
                    }
                    if run.repo.is_some() && run.parts.len() > 1 {
                        hints.push(hint("←→", "남은 단계의 패턴", side));
                    }
                    if run.repo.is_some()
                        && matches!(run.plan.pattern, Pattern::Split | Pattern::Board)
                    {
                        hints.push(hint("tab", "동시 세션 수", tab));
                    }
                }
            }
            Some(part) => {
                let seat = run.parts[part].seat;
                if seat.is_some_and(|s| self.works.seated((s, 0)).is_some()) {
                    hints.push(hint("↩", "세션 보기", open));
                }
                if self.doubtful_row().is_some() {
                    let accept: Option<ActionOf> = Some(|| Box::new(Approve));
                    hints.push(hint("⌘Y", "받아들이기", accept));
                }
                if run.can_reassign(part) {
                    hints.push(hint("←→", "모델", side));
                    let failed =
                        matches!(run.parts[part].phase, Phase::Failed(_) | Phase::Doubtful(_));
                    hints.push(hint(
                        "tab",
                        if failed { "다시 맡기기" } else { "effort" },
                        tab,
                    ));
                }
            }
        }
        if self.can_halt() {
            hints.push(hint("⌘.", "모두 멈추기", Some(|| Box::new(Interrupt))));
        }
        if self.has_asks() {
            hints.push(hint("⌘I", "승인 요청", Some(|| Box::new(Inbox))));
        }
        hints.push(hint("⌘⌫", "작업 버리기", Some(|| Box::new(Delete))));
        hints.push(hint("esc", "닫기", Some(|| Box::new(Dismiss))));
        hints
    }

    /// 창 위쪽에 늘 보이는 작업 상태. 누르면 작업 화면이 열린다.
    pub(crate) fn render_run_line(&self, theme: Theme) -> Option<impl IntoElement + use<>> {
        let (text, attention) = summary(self.runs.now.as_ref()?);
        let ink = if attention {
            theme.attention
        } else {
            theme.text
        };
        Some(
            div()
                .id("run-line")
                .role(Role::Button)
                .aria_label(text.clone())
                .flex_none()
                .text_color(color(ink))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(PlanWork), cx))
                .child(text),
        )
    }

    pub(crate) fn render_run(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !matches!(self.works.mode, Mode::Run) {
            return None;
        }
        let run = self.runs.now.as_ref()?;
        let muted = color(theme.muted);
        let (state, attention) = summary(run);
        let together = run.together();
        let head = row(theme, self.runs.row == 0)
            .id(("run", 0_usize))
            .role(Role::ListBoxOption)
            .flex_none()
            .on_click(cx.listener(|this, _, _, cx| this.select_run(0, cx)))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(run.plan.pattern.name()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(run.note.clone().unwrap_or_else(|| run.plan.reason.clone())),
            )
            .child(div().flex_none().child(format!("동시에 {together}개")));
        let mut steps = Vec::new();
        for (at, (step, part)) in run.plan.steps.iter().zip(&run.parts).enumerate() {
            let selected = self.runs.row == at + 1;
            let asks = part
                .seat
                .is_some_and(|seat| part.phase == Phase::Running && self.works.asks_at(seat));
            let trouble = part
                .seat
                .filter(|_| part.phase == Phase::Running)
                .and_then(|seat| self.works.seated((seat, 0)))
                .and_then(|w| self.troubles.get(&w.record.address));
            let (label, ink) = match &part.phase {
                _ if asks => ("승인 대기", theme.attention),
                Phase::Failed(_) | Phase::Doubtful(_) => (part.phase.label(), theme.attention),
                Phase::Passed => (part.phase.label(), theme.active),
                phase if phase.active() => (phase.label(), theme.active),
                phase => (phase.label(), theme.muted),
            };
            let tries = if part.attempts > 0 && !part.phase.done() {
                format!("{}/{MAX_ATTEMPTS}번 실패", part.attempts)
            } else {
                String::new()
            };
            let model = step.assigned.as_ref().map(|a| {
                let effort = a.effort.clone().unwrap_or_default();
                format!("{} {effort}", short_model(&a.model))
            });
            let label = trouble.map_or_else(|| label.to_owned(), |t| t.label());
            let ink = if trouble.is_some() {
                theme.attention
            } else {
                ink
            };
            let mut more = Vec::new();
            let mut review = part.review.clone();
            match &part.phase {
                Phase::Failed(reason) => more.push(reason.clone()),
                Phase::Doubtful(reason) => {
                    more.push(reason.clone());
                    // 검토 때문에 멈췄으면 이유가 곧 검토 결과다.
                    review = review.filter(|r| r != reason);
                    if !part.result.is_empty() {
                        more.push(format!("세션의 답\n{}", part.result));
                    }
                }
                _ if !part.result.is_empty() => more.push(part.result.clone()),
                _ => more.push(step.task.clone()),
            }
            if let Some(answered) = &part.answered_by {
                more.insert(0, format!("요청과 다른 모델이 답함: {answered}"));
            }
            more.extend(trouble.map(|t| t.advice()));
            more.extend(review);
            let more = more.join("\n\n");
            let element = div()
                .id(("run", at + 1))
                .role(Role::ListBoxOption)
                .flex_none()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .when(selected, |el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, _, cx| this.select_run(at + 1, cx)))
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .line_height(px(20.0))
                        .child(
                            div()
                                .flex_none()
                                .w(px(14.0))
                                .text_color(muted)
                                .child(format!("{}", at + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(step.title.clone()),
                        )
                        .child(div().flex_none().text_color(muted).child(tries))
                        .child(div().flex_none().text_color(muted).children(model))
                        .child(div().flex_none().text_color(color(ink)).child(label)),
                )
                .when(selected, |el| {
                    el.child(
                        div()
                            .id(("run-more", at))
                            .pl(px(24.0))
                            .pt(px(4.0))
                            .max_h(px(160.0))
                            .overflow_y_scroll()
                            .line_height(px(19.0))
                            .text_color(muted)
                            .child(more),
                    )
                });
            steps.push(element);
        }
        Some(
            popup("run-panel", "작업 진행", 760.0, theme)
                .role(Role::ListBox)
                .child(
                    row(theme, false)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(run.plan.task.replace('\n', " ")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(color(if attention {
                                    theme.attention
                                } else {
                                    theme.muted
                                }))
                                .child(state),
                        ),
                )
                .child(
                    div()
                        .id("run-rows")
                        .max_h(px(480.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .child(head)
                        .children(steps),
                )
                .with_animation(
                    "run-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }

    fn select_run(&mut self, row: usize, cx: &mut Context<Self>) {
        self.runs.row = row;
        cx.notify();
    }

    pub(crate) fn has_asks(&self) -> bool {
        self.works.asking().next().is_some()
    }

    pub(crate) fn can_open_inbox(&self) -> bool {
        self.has_asks() && matches!(self.works.mode, Mode::Browse | Mode::Run)
    }

    pub(crate) fn open_inbox(&mut self, _: &Inbox, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_open_inbox() {
            self.works.mode = Mode::Inbox;
            self.clear_input(window, cx);
            self.step_inbox(0);
            cx.notify();
        }
    }

    /// 요청이 있는 세션 사이를 옮겨 다닌다. 고른 세션의 요청이 끝났으면 다음 것을 고른다.
    pub(crate) fn step_inbox(&mut self, by: isize) {
        let waiting: Vec<String> = self.works.asking().map(|r| r.address.clone()).collect();
        if waiting.is_empty() {
            if matches!(self.works.mode, Mode::Inbox) {
                self.works.mode = Mode::Browse;
            }
            return;
        }
        let at = waiting
            .iter()
            .position(|a| Some(a) == self.selected.as_ref());
        let next = at.map_or(0, |at| at.saturating_add_signed(by).min(waiting.len() - 1));
        self.selected = Some(waiting[next].clone());
    }

    pub(crate) fn render_inbox(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !matches!(self.works.mode, Mode::Inbox) {
            return None;
        }
        let mut rows = Vec::new();
        for (at, record) in self.works.asking().enumerate() {
            let Some(ask) = record.asks.front() else {
                continue;
            };
            let selected = self.selected.as_ref() == Some(&record.address);
            let address = record.address.clone();
            let more = record.asks.len() - 1;
            rows.push(
                div()
                    .id(("ask-row", at))
                    .role(Role::ListBoxOption)
                    .flex_none()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .when(selected, |el| el.bg(color(theme.selection)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(address.clone());
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(px(10.0))
                            .line_height(px(20.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(record.spec.label()),
                            )
                            .when(more > 0, |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_color(color(theme.muted))
                                        .child(format!("뒤에 {more}개")),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(color(theme.attention))
                                    .child(ask.title.clone()),
                            ),
                    )
                    // 허용할 것은 고른 요청 하나이므로 그 내용은 줄이지 않는다.
                    .child(
                        div()
                            .id(("ask-text", at))
                            .font_family("Menlo")
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(color(theme.muted))
                            .map(|el| {
                                if selected {
                                    el.max_h(px(240.0))
                                        .overflow_y_scroll()
                                        .text_color(color(theme.text))
                                        .child(ask.detail.clone())
                                } else {
                                    el.truncate().child(ask.detail.replace('\n', " "))
                                }
                            }),
                    ),
            );
        }
        Some(
            popup("inbox", "승인 요청", 760.0, theme)
                .role(Role::ListBox)
                .border_color(color(theme.attention))
                .child(
                    row(theme, false)
                        .font_weight(FontWeight::MEDIUM)
                        .child(format!("승인을 기다리는 세션 {}개", rows.len())),
                )
                .child(
                    div()
                        .id("inbox-rows")
                        .max_h(px(480.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                ),
        )
    }
}

/// 이번 차례의 마지막 답. 오류로 끝났거나 아무것도 하지 않았으면 그 이유
pub(crate) fn last_answer(lines: &[Line]) -> Result<String, String> {
    if let Some(Line::Error(e)) = lines.last() {
        return Err(e.clone());
    }
    let mut worked = false;
    for line in lines.iter().rev() {
        match line {
            Line::Agent(text) => return Ok(text.clone()),
            Line::Tool(_) => worked = true,
            Line::You(_) => break,
            Line::Error(_) => {}
        }
    }
    if worked {
        Ok(String::new())
    } else {
        Err("답이 없음".into())
    }
}
