//! 혼자 일한 세션이 끝나면 다른 모델에게 리뷰를 맡기고, 문제가 있으면 돌려보내는 일.
//!
//! 나눈 작업은 엔진(`core::run`)이 따로 검토하므로 여기서 다루지 않는다.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context as _, Result, anyhow};
use gpui::{Context, prelude::*};
use jihwi_core::{
    keeper::{self, Order},
    plan::Assigned,
    qa,
    review::{self, Reviewer, Rule, Verdict},
    routing::{Duty, Need},
    run::{MAX_ATTEMPTS, MAX_REVIEWS, Proof},
    session::{Choice, Line, Provider, Spec, State},
    verify::{Outcome, same_result},
    worktree,
};

use crate::{alert::Alert, view::Jihwi};

#[derive(Debug, Default)]
pub(crate) enum Stage {
    #[default]
    Rest,
    Running(Arc<AtomicBool>),
    /// 열린 세션이 일을 마치기를 기다린다.
    Queued {
        key: usize,
        prompt: String,
    },
    /// 열린 세션에 물었다.
    Asked(usize),
    /// QA 세션이 써 보는 중이다.
    Testing(usize),
    Clean,
    Problems(Vec<String>),
    Broken(String),
}

#[derive(Debug, Default)]
pub(crate) struct Review {
    pub stage: Stage,
    /// 사람이 시킨 뒤로 문제가 나온 횟수
    rounds: u32,
    /// 사람이 시킨 뒤로 완료 명령이 실패한 횟수
    pub(crate) fails: u32,
    /// 바로 앞에 실패한 완료 명령의 결과
    failed: Option<String>,
    /// 지금 차례를 앱이 시켰는지
    sent: bool,
    /// 마지막으로 본 변경. 그대로면 다시 보지 않는다.
    seen: Option<u64>,
    by: String,
    /// `stage`가 리뷰가 아니라 QA의 것인지
    qa: bool,
    /// 사람이 시킨 뒤로 QA에서 문제가 나온 횟수
    tries: u32,
    /// 마지막으로 QA한 변경
    tested: Option<u64>,
    /// 마지막 QA 세션. 다음 QA를 띄울 때 치운다.
    tester: Option<usize>,
    pub care: Care,
    /// 사람이 시킨 뒤로 봇이 시킨 횟수
    pub orders: u32,
    /// 봇이 시작한 워크플로우가 어떻게 끝났는지
    pub handled: Option<String>,
    /// 봇이 마지막으로 본, 사람이 시킨 말
    pub heard: Option<String>,
}

/// 맡은 봇이 어디까지 봤는지
#[derive(Debug, Default)]
pub(crate) enum Care {
    #[default]
    Rest,
    Thinking {
        bot: String,
        stop: Arc<AtomicBool>,
    },
    Said {
        bot: String,
        order: Order,
        /// 앱이 이미 했는지. 아니면 사람이 눌러야 한다.
        acted: bool,
    },
    Broken {
        bot: String,
        why: String,
    },
}

impl Review {
    fn pending(&self) -> bool {
        matches!(
            self.stage,
            Stage::Running(_) | Stage::Queued { .. } | Stage::Asked(_) | Stage::Testing(_)
        ) || matches!(self.care, Care::Thinking { .. })
    }

    fn stop(&mut self) {
        if let Stage::Running(stop) = &self.stage {
            stop.store(true, Ordering::Release);
        }
        if let Care::Thinking { stop, .. } = &self.care {
            stop.store(true, Ordering::Release);
        }
        self.stage = Stage::Rest;
        self.care = Care::Rest;
    }
}

/// 어디에 맡길지
pub(crate) enum Judge {
    Model { by: Assigned, role: String },
    Session(usize),
}

fn mark(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

impl Jihwi {
    pub(crate) fn rule_of(&self, address: &str) -> Option<&Rule> {
        self.works.settings.reviews.get(address)
    }

    pub(crate) fn set_review(
        &mut self,
        address: &str,
        by: Option<Reviewer>,
        cx: &mut Context<Self>,
    ) {
        let mut settings = self.works.settings.clone();
        if let Some(mut old) = self.reviews.remove(address) {
            old.stop();
        }
        match by {
            None => {
                settings.reviews.remove(address);
            }
            Some(by) => {
                let old = settings.reviews.remove(address).and_then(|r| r.base);
                let base = old.or_else(|| {
                    let cwd = self.folder_of(address)?;
                    worktree::Repo::find(&cwd).map(|r| r.base)
                });
                settings
                    .reviews
                    .insert(address.to_owned(), Rule { by, base });
            }
        }
        self.keep(settings, cx);
        cx.notify();
    }

    /// 세션의 주소가 바뀌거나 새 세션이 일을 이어받으면 정한 것도 따라간다.
    pub(crate) fn move_review(&mut self, old: &str, new: &str) {
        self.move_errands(old, new);
        self.move_deeds(old, new);
        self.move_handler(old, new);
        if let Some(review) = self.reviews.remove(old) {
            self.reviews.insert(new.to_owned(), review);
        }
        let mut settings = self.works.settings.clone();
        if settings.move_session(old, new) {
            self.store(settings);
        }
    }

    /// 끝낸 세션에 정한 것을 치운다.
    pub(crate) fn end_reviews(&mut self, ended: &[String]) {
        for address in ended {
            self.stir_errand(address);
            self.stick_errand(address, "맡은 세션을 끝냄");
            if let Some(mut review) = self.reviews.remove(address) {
                review.stop();
            }
        }
        let mut settings = self.works.settings.clone();
        settings.drop_sessions(|address| ended.iter().any(|e| e == address));
        if settings != self.works.settings {
            self.store(settings);
        }
    }

    pub(crate) fn folder_of(&self, address: &str) -> Option<PathBuf> {
        let own = self.record(address).map(|r| r.spec.cwd.clone());
        own.or_else(|| self.node(address)?.cwd.as_ref().map(PathBuf::from))
    }

    /// 리뷰하는 쪽을 화면에 부르는 이름
    pub(crate) fn reviewer_name(&self, by: &Reviewer) -> String {
        match by {
            Reviewer::Auto => "자동".into(),
            Reviewer::Model { model, .. } => crate::progress::short_model(model).to_owned(),
            Reviewer::Bot { id } => self
                .worker(id)
                .map_or_else(|| "지워진 봇".into(), |b| b.name),
            Reviewer::Session { address } => match self.node(address) {
                Some(node) => crate::view::one_line(&node.label),
                None => "닫힌 세션".into(),
            },
        }
    }

    /// 세션이 답을 마쳤다. 사람이 시킨 차례였으면 횟수를 새로 센다.
    pub(crate) fn turn_ended(&mut self, address: &str) {
        if let Some(review) = self.reviews.get_mut(address) {
            if !std::mem::take(&mut review.sent) {
                review.rounds = 0;
                review.fails = 0;
                review.tries = 0;
            }
            review.stop();
        }
    }

    /// 세션이 다시 일을 시작했으면 앞의 리뷰는 옛 변경을 본 것이다.
    pub(crate) fn drop_review(&mut self, address: &str) {
        self.stir_errand(address);
        self.stir_land(address);
        let Some(review) = self.reviews.get_mut(address) else {
            return;
        };
        let tester = match review.stage {
            Stage::Testing(key) => Some(key),
            _ => None,
        };
        review.stop();
        if let Some(work) = tester.and_then(|key| self.works.by_key_mut(key)) {
            work.interrupted = true;
            work.agent.interrupt();
        }
    }

    /// 사람이 멈춘 차례 뒤에는 아무것도 저절로 하지 않는다.
    pub(crate) fn halted(&self, address: &str) -> bool {
        let mut own = self.works.list.iter();
        own.any(|w| w.record.address == address && w.interrupted)
    }

    pub(crate) fn reviewing(&self, address: &str) -> bool {
        self.reviews.get(address).is_some_and(Review::pending)
    }

    /// 완료 명령의 결과가 나왔다. 실패하면 출력을 붙여 돌려보내고, 성공하면 리뷰한다.
    pub(crate) fn check_decided(
        &mut self,
        address: &str,
        command: &str,
        outcome: &Result<Outcome, String>,
        cx: &mut Context<Self>,
    ) {
        if self.works.seat_of(address).is_some() || self.halted(address) {
            return;
        }
        // 봇이 맡은 일은 리뷰를 정하지 않았어도 명령이 실패한 채로 끝내지 않는다.
        let hand = self.works.settings.hands.contains_key(address);
        let Ok(outcome) = outcome else {
            // 실행하지 못했다는 사실도 판정하는 쪽이 본다.
            if hand {
                self.look_after(address, cx);
            }
            return;
        };
        if self.rule_of(address).is_none() && self.qa_of(address).is_none() && !hand {
            self.look_after(address, cx);
            return;
        }
        if outcome.passed() {
            self.review_changes(address, Some(outcome.evidence(command)), cx);
            return;
        }
        if hand && self.record(address).is_none() {
            self.leave_errand(
                address,
                &outcome.evidence(command),
                "완료 명령이 실패함",
                cx,
            );
            return;
        }
        let review = self.reviews.entry(address.to_owned()).or_default();
        review.fails += 1;
        let now = outcome.evidence(command);
        let old = review.failed.replace(now.clone());
        // 고쳤는데도 결과가 같으면 더 시켜도 구독만 쓴다.
        let stuck = review.fails > 1 && old.is_some_and(|old| same_result(&old, &now));
        if stuck || review.fails >= MAX_ATTEMPTS {
            let why = match stuck {
                true => "고친 뒤에도 완료 명령의 결과가 같아 멈춤".to_owned(),
                false => format!("완료 명령이 {MAX_ATTEMPTS}번 실패해 멈춤"),
            };
            self.call_person(address, why, cx);
            self.call_keeper(address, cx);
            return;
        }
        let text = format!(
            "앱이 완료 명령을 직접 실행했는데 실패했습니다. 원인을 찾아 고쳐 주세요. 테스트를 지우거나 건너뛰게 하지 마세요.\n\n{}",
            outcome.evidence(command)
        );
        self.send_back(address, "완료 명령이 실패해 돌려보냄", &text, cx);
    }

    pub(crate) fn review_changes(
        &mut self,
        address: &str,
        evidence: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.works.seat_of(address).is_some() || self.halted(address) {
            return;
        }
        let Some(rule) = self.rule_of(address).cloned() else {
            self.test_changes(address, cx);
            return;
        };
        let Some(cwd) = self.folder_of(address) else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let review = self.reviews.entry(address.to_owned()).or_default();
        review.stop();
        review.qa = false;
        review.stage = Stage::Running(stop.clone());
        cx.notify();
        let address = address.to_owned();
        let place = cwd.clone();
        cx.spawn(async move |this, cx| {
            let diff = cx
                .background_spawn(async move { worktree::changes(&place, rule.base.as_deref()) })
                .await;
            this.update(cx, |this, cx| {
                if !this.is_mine(&address, &stop) {
                    return;
                }
                match diff {
                    Ok(diff) => this.judge(&address, &rule.by, cwd, diff, evidence, stop, cx),
                    Err(e) => this.decided(&address, Err(e), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// 리뷰를 지났으면 QA 세션을 띄운다. 정하지 않았으면 봇이 볼 차례다.
    fn test_changes(&mut self, address: &str, cx: &mut Context<Self>) {
        let Some(plan) = self.qa_of(address).cloned() else {
            self.look_after(address, cx);
            return;
        };
        let Some(cwd) = self.folder_of(address) else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let review = self.reviews.entry(address.to_owned()).or_default();
        review.stop();
        review.qa = true;
        review.stage = Stage::Running(stop.clone());
        cx.notify();
        let address = address.to_owned();
        let (place, base) = (cwd.clone(), plan.base.clone());
        cx.spawn(async move |this, cx| {
            let diff = cx
                .background_spawn(async move { worktree::changes(&place, base.as_deref()) })
                .await;
            this.update(cx, |this, cx| {
                if !this.is_mine(&address, &stop) {
                    return;
                }
                let begun = diff.and_then(|diff| this.begin_qa(&address, &plan, cwd, &diff, cx));
                match begun {
                    Ok(true) => cx.notify(),
                    Ok(false) => {
                        if let Some(review) = this.reviews.get_mut(&address) {
                            review.stage = Stage::Rest;
                        }
                        this.look_after(&address, cx);
                    }
                    Err(e) => this.decided(&address, Err(e), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// 볼 변경이 없으면 띄우지 않고 `false`를 돌려준다.
    fn begin_qa(
        &mut self,
        address: &str,
        plan: &qa::Plan,
        cwd: PathBuf,
        diff: &str,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        let now = mark(diff);
        let review = self.reviews.entry(address.to_owned()).or_default();
        if diff.trim().is_empty() || review.tested == Some(now) {
            return Ok(false);
        }
        review.tested = Some(now);
        let old = review.tester.take();
        let Judge::Model { by, role } = self.judge_of(address, &plan.by, true)? else {
            anyhow::bail!("열린 세션에는 QA를 맡길 수 없음");
        };
        let settings = &self.works.settings;
        let place = qa::folder_key(&cwd, &settings.qa_guides);
        let guide = settings.qa_guides.get(&place).cloned();
        let refused = settings.qa_tips.get(&place).map(|t| t.refused.clone());
        let task = self.task_of(address);
        let target = qa::Target {
            task: &task,
            diff,
            guide: guide.as_deref().unwrap_or_default(),
            refused: &refused.unwrap_or_default(),
            role: &role,
        };
        let spec = Spec {
            provider: by.provider,
            model: Some(by.model.clone()),
            effort: by.effort,
            cwd,
            resume: None,
            prompt: qa::prompt(plan, &target),
            read_only: false,
            grant: plan.grant,
            wide: false,
        };
        // 끝난 앞의 QA 세션이 쌓이지 않게 한다. 사람이 말을 건 것은 남긴다.
        let old = old.filter(|key| self.works.by_key(*key).is_some_and(|w| w.asleep));
        if let Some(work) = old.and_then(|key| self.works.remove(key)) {
            self.end_reviews(&[work.record.address]);
        }
        let opened = self.open_session(spec, false, cx);
        let (key, tester) = opened.context("QA 세션을 띄우지 못함")?;
        self.set_hand(&tester, "");
        let review = self.reviews.entry(address.to_owned()).or_default();
        review.by = crate::progress::short_model(&by.model).to_owned();
        review.tester = Some(key);
        review.stage = Stage::Testing(key);
        self.refresh(cx);
        Ok(true)
    }

    /// QA 세션이 파일을 고쳤으면 알린다. 고친 것이 만든 세션의 일로 보이면 안 된다.
    fn compare_after_qa(&mut self, address: &str, cx: &mut Context<Self>) {
        let before = self.reviews.get(address).and_then(|r| r.tested);
        let base = self.qa_of(address).and_then(|p| p.base.clone());
        let (Some(before), Some(cwd)) = (before, self.folder_of(address)) else {
            return;
        };
        let address = address.to_owned();
        cx.spawn(async move |this, cx| {
            let diff = cx
                .background_spawn(async move { worktree::changes(&cwd, base.as_deref()) })
                .await;
            this.update(cx, |this, cx| {
                let busy = this
                    .works
                    .list
                    .iter()
                    .any(|w| w.record.address == address && w.record.state != State::Idle);
                if !busy && diff.is_ok_and(|diff| mark(&diff) != before) {
                    let why = "QA를 하는 동안 폴더의 파일이 바뀜. 변경을 확인하세요";
                    this.note(&address, why);
                    this.call_person(&address, why.into(), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn note(&mut self, address: &str, text: &str) {
        let mut own = self.works.list.iter_mut();
        if let Some(work) = own.find(|w| w.record.address == address) {
            work.record.push(Line::Tool(text.to_owned()));
        }
    }

    pub(crate) fn qa_of(&self, address: &str) -> Option<&qa::Plan> {
        self.works.settings.qas.get(address)
    }

    pub(crate) fn set_qa(&mut self, address: &str, plan: Option<qa::Plan>, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        let old = settings.qas.remove(address).and_then(|p| p.base);
        match plan {
            None => {
                if self.reviews.get(address).is_some_and(|r| r.qa) {
                    self.drop_review(address);
                }
            }
            Some(mut plan) => {
                plan.base = old.or_else(|| {
                    let cwd = self.folder_of(address)?;
                    worktree::Repo::find(&cwd).map(|r| r.base)
                });
                settings.qas.insert(address.to_owned(), plan);
            }
        }
        self.keep(settings, cx);
    }

    fn is_mine(&self, address: &str, stop: &Arc<AtomicBool>) -> bool {
        let stage = self.reviews.get(address).map(|r| &r.stage);
        matches!(stage, Some(Stage::Running(now)) if Arc::ptr_eq(now, stop))
    }

    #[allow(clippy::too_many_arguments)]
    fn judge(
        &mut self,
        address: &str,
        by: &Reviewer,
        cwd: PathBuf,
        diff: String,
        evidence: Option<String>,
        stop: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        let now = mark(&diff);
        let review = self.reviews.entry(address.to_owned()).or_default();
        // 묻고 답하기만 했으면 볼 것이 없다.
        if diff.trim().is_empty() || review.seen == Some(now) {
            review.stage = Stage::Rest;
            cx.notify();
            self.test_changes(address, cx);
            return;
        }
        review.seen = Some(now);
        let judge = match self.judge_of(address, by, false) {
            Ok(judge) => judge,
            Err(e) => return self.decided(address, Err(e), cx),
        };
        let task = self.task_of(address);
        match judge {
            Judge::Session(key) => {
                let mut prompt = review::session_prompt("", &task, &diff, evidence.as_deref());
                prompt = format!("폴더: {}\n\n{prompt}{}", cwd.display(), review::LAST_LINE);
                let review = self.reviews.entry(address.to_owned()).or_default();
                review.by = "열린 세션".into();
                review.stage = Stage::Queued { key, prompt };
                self.ask_sessions(cx);
            }
            Judge::Model { by, role } => {
                let prompt = review::session_prompt(&role, &task, &diff, evidence.as_deref());
                if let Some(review) = self.reviews.get_mut(address) {
                    review.by = crate::progress::short_model(&by.model).to_owned();
                }
                let run = self.works.review.clone();
                let address = address.to_owned();
                cx.spawn(async move |this, cx| {
                    let mine = stop.clone();
                    let verdict = cx
                        .background_spawn(async move { run(&by, cwd, &prompt, &stop) })
                        .await;
                    this.update(cx, |this, cx| {
                        if this.is_mine(&address, &mine) {
                            this.decided(&address, verdict, cx);
                        }
                    })
                    .ok();
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub(crate) fn task_of(&self, address: &str) -> String {
        let own = self.works.list.iter().find(|w| w.record.address == address);
        let Some(work) = own else {
            return self
                .node(address)
                .map(|n| n.label.clone())
                .unwrap_or_default();
        };
        let mut lines = work.record.lines.iter().rev();
        let last = lines.find_map(|line| match line {
            Line::You(text) if *text != work.task => Some(text.clone()),
            _ => None,
        });
        match last {
            Some(last) => format!("{}\n\n마지막으로 시킨 일\n{last}", work.task),
            None => work.task.clone(),
        }
    }

    /// `qa`면 서버와 브라우저를 띄울 수 있는 쪽을, 아니면 만든 쪽과 다른 구독을 먼저 본다.
    pub(crate) fn judge_of(&self, address: &str, by: &Reviewer, qa: bool) -> Result<Judge> {
        let maker = Provider::of(address);
        let auto = |role: String| -> Result<Judge> {
            let need = Need::from(Duty::T2Judge);
            let (rules, budgets) = (&self.works.rules, self.budget_states());
            // 먼저 볼 쪽에 하나도 없을 때만 나머지를 쓴다. codex는 샌드박스가 포트를 막는다.
            let later = |m: &Choice| match qa {
                true => m.provider != Provider::Claude,
                false => Some(m.provider) == maker,
            };
            let (same, other): (Vec<_>, Vec<_>) = self.usable_models().into_iter().partition(later);
            let choice = [other, same].into_iter().find_map(|models| {
                let route = rules.route(&need, &models, &budgets);
                let (at, effort) = match route {
                    Some(route) => (route.model, route.effort),
                    None => {
                        let fits = |m: &Choice| rules.allows(&need, m, &budgets);
                        let at = models.iter().position(fits)?;
                        (at, models[at].default_effort())
                    }
                };
                let mut choice = models.into_iter().nth(at)?;
                choice.efforts = choice.efforts.into_iter().skip(effort).take(1).collect();
                Some(choice)
            });
            let choice = choice.context("리뷰를 맡길 수 있는 모델이 없음")?;
            let by = Assigned {
                provider: choice.provider,
                effort: choice.efforts.first().cloned(),
                model: choice.model,
                reason: String::new(),
            };
            Ok(Judge::Model { by, role })
        };
        let named = |provider: Provider, model: &str, effort: Option<String>, role: String| {
            let usable = self.usable_models();
            let choice = usable
                .iter()
                .find(|m| m.provider == provider && m.model == model)
                .with_context(|| format!("{model} 모델을 지금 쓸 수 없음"))?;
            let effort = effort.or_else(|| choice.efforts.get(choice.default_effort()).cloned());
            let by = Assigned {
                provider,
                model: model.to_owned(),
                effort,
                reason: String::new(),
            };
            Ok(Judge::Model { by, role })
        };
        match by {
            Reviewer::Auto => auto(String::new()),
            Reviewer::Model { provider, model } => named(*provider, model, None, String::new()),
            Reviewer::Bot { id } => {
                let bot = self.worker(id).context("맡긴 봇이 지워짐")?;
                let role = keeper::role(&bot, &self.flows.memory(id));
                match (bot.provider, &bot.model) {
                    (Some(provider), Some(model)) => named(provider, model, bot.effort, role),
                    _ => auto(role),
                }
            }
            Reviewer::Session { address: to } => {
                let mut list = self.works.list.iter();
                let work = list.find(|w| w.record.address == *to && w.record.address != address);
                let work = work.filter(|w| w.record.state != State::Failed);
                Ok(Judge::Session(work.context("리뷰를 맡긴 세션이 닫힘")?.key))
            }
        }
    }

    /// 쉬고 있는 세션에 밀린 리뷰를 하나씩 맡긴다.
    pub(crate) fn ask_sessions(&mut self, cx: &mut Context<Self>) {
        let waiting: Vec<(String, usize)> = self
            .reviews
            .iter()
            .filter_map(|(address, r)| match r.stage {
                Stage::Queued { key, .. } => Some((address.clone(), key)),
                _ => None,
            })
            .collect();
        for (address, key) in waiting {
            let asked = |r: &Review| matches!(r.stage, Stage::Asked(k) if k == key);
            let taken = self.reviews.values().any(asked);
            let state = self.works.by_key(key).map(|w| w.record.state);
            match state {
                None | Some(State::Failed) => {
                    let gone = Err(anyhow!("리뷰를 맡긴 세션이 닫힘"));
                    self.decided(&address, gone, cx);
                }
                Some(State::Idle) if !taken => {
                    let Some(review) = self.reviews.get_mut(&address) else {
                        continue;
                    };
                    let stage = std::mem::replace(&mut review.stage, Stage::Asked(key));
                    if let (Stage::Queued { prompt, .. }, Some(work)) =
                        (stage, self.works.by_key_mut(key))
                    {
                        work.tell("다른 세션의 변경을 리뷰해 달라고 앱이 부탁함", &prompt);
                    }
                }
                _ => {}
            }
        }
    }

    /// 리뷰를 부탁받은 세션이 답했으면 판정을 읽는다. 그 답이었는지
    pub(crate) fn session_judged(&mut self, key: usize, cx: &mut Context<Self>) -> bool {
        let asked = |r: &Review| matches!(r.stage, Stage::Asked(k) | Stage::Testing(k) if k == key);
        let found = self.reviews.iter().find(|(_, r)| asked(r));
        let Some(address) = found.map(|(a, _)| a.clone()) else {
            return false;
        };
        let testing = self.reviews.get(&address).is_some_and(|r| r.qa);
        let mut tip = Vec::new();
        let verdict = match self.works.by_key(key) {
            Some(w) if w.record.state == State::Idle && !w.interrupted => {
                let mut lines = w.record.lines.iter().rev();
                let last = lines.find_map(|l| match l {
                    Line::Agent(text) if testing => {
                        let (text, found) = qa::take_tip(text);
                        tip = found;
                        Some(review::said(&text))
                    }
                    Line::Agent(text) => Some(review::said(text)),
                    _ => None,
                });
                last.unwrap_or_else(|| Err(anyhow!("답이 없음")))
            }
            _ => Err(anyhow!("맡긴 세션이 멈춤")),
        };
        if testing {
            // 답은 남기고 프로세스는 내려놓는다. 말을 걸면 이어서 한다.
            if let Some(work) = self.works.by_key_mut(key)
                && work.record.state == State::Idle
            {
                work.rest();
            }
            self.compare_after_qa(&address, cx);
            if verdict.as_ref().is_ok_and(|v| v.problems.is_empty()) {
                self.offer_tip(&address, tip);
            }
        }
        self.decided(&address, verdict, cx);
        true
    }

    /// 통과한 QA가 적은 확인 방법을 안내에 더할지 사람에게 묻는다.
    fn offer_tip(&mut self, address: &str, lines: Vec<String>) {
        let Some(folder) = self.folder_of(address).filter(|_| !lines.is_empty()) else {
            return;
        };
        let from = self.node(address).map(|n| crate::view::one_line(&n.label));
        let mut settings = self.works.settings.clone();
        let key = qa::folder_key(&folder, &settings.qa_guides);
        let guide = settings.qa_guides.get(&key).cloned().unwrap_or_default();
        let tip = settings.qa_tips.entry(key).or_default();
        if tip.offer(lines, &guide, &from.unwrap_or_default()) {
            self.store(settings);
        }
    }

    fn decided(&mut self, address: &str, verdict: Result<Verdict>, cx: &mut Context<Self>) {
        let review = self.reviews.entry(address.to_owned()).or_default();
        let by = std::mem::take(&mut review.by);
        let testing = review.qa;
        let what = if testing { "QA" } else { "리뷰" };
        let task = self.node(address).map(|n| n.label.clone());
        let task = task.unwrap_or_else(|| address.to_owned());
        let list = |items: &[String]| format!("- {}", items.join("\n- "));
        let (ok, mut said) = match &verdict {
            Ok(v) if v.problems.is_empty() => (true, format!("{by} {what}: 문제를 찾지 못함")),
            Ok(v) => (
                false,
                format!(
                    "{by} {what}: 문제 {}개\n{}",
                    v.problems.len(),
                    list(&v.problems)
                ),
            ),
            Err(e) => (false, format!("{what} 결과를 받지 못함. {e:#}")),
        };
        if let Ok(v) = &verdict
            && !v.notes.is_empty()
        {
            said += &format!("\n참고\n{}", list(&v.notes));
        }
        if let Err(e) = self
            .runs
            .prove(&Proof::now(&task, "", what, ok, said.clone()))
        {
            self.works.warning = Some(Alert::failed(format!("확인 기록을 남기지 못함. {e:#}")));
        }
        let mut own = self.works.list.iter_mut();
        if let Some(work) = own.find(|w| w.record.address == address) {
            work.record.push(Line::Tool(said));
        }
        let review = self.reviews.entry(address.to_owned()).or_default();
        match verdict {
            Err(e) => {
                // 다음에 같은 변경이라도 다시 볼 수 있게 한다.
                match testing {
                    true => review.tested = None,
                    false => review.seen = None,
                }
                review.stage = Stage::Broken(format!("{e:#}"));
                self.call_person(address, format!("{what} 결과를 받지 못함"), cx);
            }
            Ok(v) if v.problems.is_empty() => {
                review.stage = Stage::Clean;
                // 뒤에 할 QA가 있으면 끝난 것이 아니다.
                if testing || self.qa_of(address).is_none() {
                    let title = format!("{what}에서 문제를 찾지 못함");
                    self.tell_person(address, title, task, cx);
                }
                match testing {
                    true => self.look_after(address, cx),
                    false => self.test_changes(address, cx),
                }
            }
            Ok(v) => {
                let rounds = match testing {
                    true => &mut review.tries,
                    false => &mut review.rounds,
                };
                *rounds += 1;
                let last = *rounds >= MAX_REVIEWS;
                let count = match testing {
                    // QA는 글 하나로 답하므로 수를 알 수 없다.
                    true => String::new(),
                    false => format!(" {}개", v.problems.len()),
                };
                let text = match testing {
                    true => qa::send_back(&v.problems),
                    false => review::send_back(&v.problems),
                };
                review.stage = Stage::Problems(v.problems);
                let own = self.works.list.iter().any(|w| w.record.address == address);
                if last || !own {
                    let why = match last {
                        true => format!("다시 {what}해도 문제가{count} 남아 멈춤"),
                        false => format!("{what}에서 문제를{count} 찾음"),
                    };
                    self.call_person(address, why, cx);
                    self.call_keeper(address, cx);
                } else {
                    let shown = format!("{what}에서 나온 문제를 돌려보냄");
                    self.send_back(address, &shown, &text, cx);
                }
            }
        }
        cx.notify();
    }

    /// 되풀이해도 풀리지 않은 문제를 맡은 봇이 워크플로우로 처리할 수 있으면 보게 한다.
    fn call_keeper(&mut self, address: &str, cx: &mut Context<Self>) {
        let hand = self.works.settings.hands.contains_key(address);
        if !hand
            && self
                .keeper_of(address)
                .is_some_and(|b| !b.workflows.is_empty())
        {
            self.look_after(address, cx);
        }
    }

    pub(crate) fn send_back(
        &mut self,
        address: &str,
        shown: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let mut own = self.works.list.iter_mut();
        let Some(work) = own.find(|w| w.record.address == address) else {
            self.call_person(address, "밖에서 띄운 세션이라 돌려보내지 못함".into(), cx);
            return;
        };
        if work.record.state != State::Idle {
            return;
        }
        work.tell(&format!("{shown} (자동)\n{text}"), text);
        if let Some(review) = self.reviews.get_mut(address) {
            review.sent = true;
        }
        self.refresh(cx);
    }

    pub(crate) fn call_person(&mut self, address: &str, why: String, cx: &mut Context<Self>) {
        self.stick_errand(address, &why);
        let label = self.node(address).map(|n| crate::view::one_line(&n.label));
        let label = label.unwrap_or_else(|| address.to_owned());
        self.works.warning = Some(format!("{label}: {why}").into());
        self.tell_person(address, why, label, cx);
        cx.notify();
    }

    /// 남은 문제를 고쳐 달라는 글. 사람이 읽고 보낸다.
    pub(crate) fn fix_text(&self, address: &str) -> Option<String> {
        let review = self.reviews.get(address)?;
        match &review.stage {
            Stage::Problems(problems) if review.qa => Some(qa::send_back(problems)),
            Stage::Problems(problems) => Some(review::send_back(problems)),
            _ => None,
        }
    }

    /// 리뷰가 어디까지 왔는지와 사람이 봐야 하는지
    pub(crate) fn review_label(&self, address: &str) -> Option<(String, bool)> {
        let review = self.reviews.get(address)?;
        let what = if review.qa { "QA" } else { "리뷰" };
        Some(match &review.stage {
            Stage::Rest => return None,
            Stage::Running(_) | Stage::Asked(_) | Stage::Testing(_) => {
                (format!("{} {what} 중", review.by).trim().to_owned(), false)
            }
            Stage::Queued { .. } => ("리뷰할 세션을 기다림".into(), false),
            Stage::Clean => (format!("{what} 통과"), false),
            Stage::Problems(_) if review.qa => ("QA에서 문제를 찾음".into(), true),
            Stage::Problems(list) => (format!("리뷰에서 문제 {}개", list.len()), true),
            Stage::Broken(_) => (format!("{what} 결과를 받지 못함"), true),
        })
    }

    /// 지금 보이는 결과가 QA의 것인지
    pub(crate) fn shows_qa(&self, address: &str) -> bool {
        self.reviews.get(address).is_some_and(|r| r.qa)
    }

    /// 이 세션을 QA하는 세션
    pub(crate) fn tester_of(&self, address: &str) -> Option<String> {
        let key = self.reviews.get(address)?.tester?;
        Some(self.works.by_key(key)?.record.address.clone())
    }

    pub(crate) fn review_detail(&self, address: &str) -> Option<String> {
        match &self.reviews.get(address)?.stage {
            Stage::Problems(list) => Some(format!("- {}", list.join("\n- "))),
            Stage::Broken(why) => Some(why.clone()),
            _ => None,
        }
    }
}
