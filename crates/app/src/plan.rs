//! 할 일을 단계로 나눈 계획을 보고 고치는 화면. 첫 줄은 패턴이고 나머지는 단계다.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui::{
    Animation, AnimationExt, Context, FontWeight, Role, ScrollHandle, Window, div, ease_out_quint,
    prelude::*, px,
};
use jihwi_core::{
    plan::{Assigned, Pattern, Plan},
    planner::Request,
    routing::Duty,
    session::{Choice, Grant, Spec},
    settings::Later,
    worktree,
};

use crate::{
    alert::Alert,
    command::{Delete, Dismiss, MoveRight, NextAttention, Open, PlanWork, Verify},
    dialog::{Look, act_bar, press_with},
    progress::short_model,
    theme::{Theme, color},
    view::{ActionOf, Jihwi, LEAVE, row, side_panel},
    work::{Draft, Mode, Purpose, shorten},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Task,
    Goal,
}

pub(crate) struct Planned {
    pub plan: Plan,
    /// 취소하면 돌아갈 새 작업 화면
    pub draft: Draft,
    pub cwd: PathBuf,
    /// 0은 패턴, 그 뒤는 단계
    row: usize,
    pub editing: Option<Field>,
    scroll: ScrollHandle,
}

impl Planned {
    fn step(&self) -> Option<usize> {
        self.row.checked_sub(1)
    }

    fn select(&mut self, row: usize) {
        self.row = row;
        self.scroll.scroll_to_item(row);
    }
}

/// 지금 모델에서 `by`만큼 옆에 있는 모델
pub(crate) fn turn_model(now: Option<&Assigned>, models: &[Choice], by: isize) -> Option<Assigned> {
    let at = now.and_then(|a| {
        let mut all = models.iter();
        all.position(|m| m.provider == a.provider && m.model == a.model)
    });
    let next = at.map_or(0, |at| {
        (at as isize + by).rem_euclid(models.len().max(1) as isize) as usize
    });
    let choice = models.get(next)?;
    Some(Assigned {
        provider: choice.provider,
        model: choice.model.clone(),
        effort: choice.efforts.get(choice.default_effort()).cloned(),
        reason: "직접 고름".into(),
    })
}

pub(crate) fn turn_effort(now: &mut Assigned, models: &[Choice]) {
    let found = models
        .iter()
        .find(|m| m.provider == now.provider && m.model == now.model);
    let Some(efforts) = found.map(|m| &m.efforts).filter(|e| !e.is_empty()) else {
        return;
    };
    let at = efforts.iter().position(|e| Some(e) == now.effort.as_ref());
    now.effort = Some(efforts[at.map_or(0, |at| (at + 1) % efforts.len())].clone());
    now.reason = "직접 고름".into();
}

impl Jihwi {
    /// 지금 보고 있는 계획
    pub fn plan(&self) -> Option<&Plan> {
        match &self.works.mode {
            Mode::Plan(planned) => Some(&planned.plan),
            _ => None,
        }
    }

    pub(crate) fn planning(&self) -> bool {
        matches!(self.works.mode, Mode::Planning { .. } | Mode::Plan(_))
    }

    pub(crate) fn can_plan(&self) -> bool {
        self.purpose() == Purpose::Folder
            || self.browsing() && (self.has_run() || self.works.saved_plan.is_some())
            // 승인이나 봇 화면의 아래 줄도 이 키로 작업을 보라고 안내한다.
            || self.on_page() && self.has_run()
    }

    pub(crate) fn plan_work(&mut self, _: &PlanWork, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_page() && self.has_run() && !self.leave_page(window, cx) {
            return;
        }
        if self.browsing() && self.has_run() {
            self.works.calm();
            self.show_run(window, cx);
            return;
        }
        if self.browsing()
            && let Some(saved) = self.works.saved_plan.take()
        {
            self.works.calm();
            self.works.mode = Mode::Plan(saved);
            self.clear_input(window, cx);
            cx.notify();
            return;
        }
        if self.purpose() != Purpose::Folder {
            return;
        }
        if let Mode::Draft(draft) = &self.works.mode
            && self.works.saved_plan.as_ref().is_some_and(|saved| {
                saved.draft.prompt == draft.prompt
                    && saved.draft.cwd() == draft.cwd()
                    && saved.draft.method == draft.method
            })
            && let Some(mut saved) = self.works.saved_plan.take()
        {
            // 그사이 바꾼 권한은 따른다.
            saved.draft = draft.clone();
            self.works.calm();
            self.works.mode = Mode::Plan(saved);
            self.clear_input(window, cx);
            cx.notify();
            return;
        }
        self.works.calm();
        cx.notify();
        let Mode::Draft(draft) = &self.works.mode else {
            return;
        };
        let Some(cwd) = draft.cwd().cloned() else {
            self.works.warning = Some("일할 폴더를 고르세요".into());
            return;
        };
        // 보안 작업처럼 특정 모델이 막히는 주제면 나누는 일도 다른 모델에 맡긴다.
        let mut need = self.works.rules.guess(&draft.prompt);
        let method = draft.method.filter(|m| *m != Pattern::Alone);
        if method == Some(Pattern::Debate) {
            match Plan::debate(&draft.prompt, &need) {
                Ok(plan) => {
                    let draft = draft.clone();
                    self.show_plan(plan, draft, cwd);
                    self.clear_input(window, cx);
                }
                Err(e) => self.works.warning = Some(Alert::failed(format!("{e:#}"))),
            }
            return;
        }
        need.duty = Duty::T1Judge;
        let task = draft.prompt.clone();
        let Some(choice) = self.choose_by_rule(&need) else {
            self.works.warning = Some("단계를 나눌 수 있는 모델이 없음".into());
            return;
        };
        let request = Request {
            task,
            cwd: cwd.clone(),
            provider: choice.provider,
            model: choice.model,
            effort: choice.efforts.into_iter().next(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let Mode::Draft(draft) = std::mem::take(&mut self.works.mode) else {
            return;
        };
        self.works.mode = Mode::Planning {
            draft,
            stop: stop.clone(),
        };
        self.clear_input(window, cx);
        let (split, rules, mine) = (
            self.works.split.clone(),
            self.works.rules.clone(),
            stop.clone(),
        );
        cx.spawn_in(window, async move |this, cx| {
            let plan = cx
                .background_spawn(async move {
                    let pieces = split(&request, &rules, &stop)?;
                    Plan::new(&request.task, pieces)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                // 그사이 취소하고 다른 일을 시작했으면 버린다.
                if !matches!(&this.works.mode, Mode::Planning { stop, .. } if Arc::ptr_eq(stop, &mine))
                {
                    return;
                }
                let Mode::Planning { draft, .. } = std::mem::take(&mut this.works.mode) else {
                    return;
                };
                match plan {
                    Ok(mut plan) => {
                        if let Some(method) = method
                            && !plan.prefer(method)
                        {
                            this.works.warning = Some(format!(
                                "나눈 단계가 {}에 맞지 않아 {}로 정함",
                                method.name(),
                                plan.pattern.name()
                            ).into());
                        }
                        this.show_plan(plan, draft, cwd);
                    }
                    Err(e) => {
                        this.works.mode = Mode::Draft(draft);
                        this.works.warning = Some(Alert::failed(format!("단계를 나누지 못함. {e:#}")));
                    }
                }
                this.clear_input(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_plan(&mut self, mut plan: Plan, draft: Draft, cwd: PathBuf) {
        plan.assign(
            &self.works.rules,
            &self.usable_models(),
            &self.budget_states(),
        );
        self.works.mode = Mode::Plan(Planned {
            plan,
            draft,
            cwd,
            row: 0,
            editing: None,
            scroll: ScrollHandle::new(),
        });
    }

    pub(crate) fn stop_planning(&mut self) {
        if let Mode::Planning { stop, .. } = &self.works.mode {
            stop.store(true, Ordering::Release);
        }
    }

    /// 고치던 글, 계획, 나누는 중인 일을 차례로 취소한다. 취소한 것이 있으면 true
    pub(crate) fn leave_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.planning() {
            return false;
        }
        self.stop_planning();
        self.works.mode = match std::mem::take(&mut self.works.mode) {
            Mode::Plan(mut planned) if planned.editing.is_some() => {
                planned.editing = None;
                Mode::Plan(planned)
            }
            Mode::Plan(planned) => {
                let draft = planned.draft.clone();
                self.works.saved_plan = Some(planned);
                self.works.warning = Some(Alert::info(
                    "계획을 임시 저장했습니다. ⌘P로 다시 열 수 있습니다",
                ));
                Mode::Draft(draft)
            }
            Mode::Planning { draft, .. } => Mode::Draft(draft),
            other => other,
        };
        self.clear_input(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn step_plan(&mut self, down: isize, right: isize) {
        let models = self.usable_models();
        let Mode::Plan(planned) = &mut self.works.mode else {
            return;
        };
        if down != 0 {
            let row = planned.row.saturating_add_signed(down);
            planned.select(row.min(planned.plan.steps.len()));
        }
        if right == 0 {
            return;
        }
        match planned.step() {
            None => planned.plan.turn_pattern(right),
            Some(at) => {
                let step = &mut planned.plan.steps[at];
                step.assigned = turn_model(step.assigned.as_ref(), &models, right);
            }
        }
    }

    /// 패턴 줄에서는 동시에 도는 세션 수를, 단계에서는 effort를 바꾼다.
    pub(crate) fn turn_plan(&mut self) {
        let models = self.usable_models();
        let Mode::Plan(planned) = &mut self.works.mode else {
            return;
        };
        match planned.step() {
            None => planned.plan.turn_together(),
            Some(at) => {
                if let Some(assigned) = &mut planned.plan.steps[at].assigned {
                    turn_effort(assigned, &models);
                }
            }
        }
    }

    pub(crate) fn enter_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Plan(planned) = &mut self.works.mode else {
            return;
        };
        match planned.step() {
            None => self.start_plan(window, cx),
            Some(at) => {
                planned.editing = Some(Field::Task);
                let text = planned.plan.steps[at].task.clone();
                self.type_text(&text, window, cx);
            }
        }
    }

    pub(crate) fn edit_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Plan(planned) = &mut self.works.mode else {
            return;
        };
        if let Some(at) = planned.step() {
            planned.editing = Some(Field::Goal);
            let text = planned.plan.steps[at].goal().unwrap_or_default();
            self.type_text(&text, window, cx);
            cx.notify();
        }
    }

    pub(crate) fn edit_placeholder(&self) -> &'static str {
        match &self.works.mode {
            Mode::Plan(planned) if planned.editing == Some(Field::Goal) => {
                "완료 조건. 명령은 $로 시작. 예: $ cargo test"
            }
            _ => "이 단계에서 할 일",
        }
    }

    pub(crate) fn finish_edit(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Plan(planned) = &mut self.works.mode else {
            return;
        };
        let Some(at) = planned.step() else {
            return;
        };
        let step = &mut planned.plan.steps[at];
        match planned.editing {
            Some(Field::Task) if text.is_empty() => {
                self.works.warning = Some("할 일을 비울 수 없음. 단계를 지우려면 esc, ⌘⌫".into());
                return;
            }
            Some(Field::Task) => step.task = text.to_owned(),
            Some(Field::Goal) => step.set_goal(text),
            None => {}
        }
        planned.editing = None;
        self.clear_input(window, cx);
    }

    pub(crate) fn remove_step(&mut self, cx: &mut Context<Self>) {
        self.works.calm();
        let Mode::Plan(planned) = &mut self.works.mode else {
            return;
        };
        if let Some(at) = planned.step() {
            if planned.plan.remove(at) {
                planned.select(planned.row.min(planned.plan.steps.len()));
            } else {
                self.works.warning = Some("마지막 단계는 지울 수 없음".into());
            }
        }
        cx.notify();
    }

    fn start_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Plan(planned) = &self.works.mode else {
            return;
        };
        let plan = &planned.plan;
        let busy = self.busy_in(&planned.cwd).map(|(_, name)| name);
        if plan.pattern != Pattern::Alone {
            // 저장소가 아니면 단계마다 나눌 폴더가 없어 원래 폴더에서 일한다.
            if let Some(name) = busy.filter(|_| worktree::root_of(&planned.cwd).is_none()) {
                let why = format!("‘{name}’ 세션이 이 폴더에서 일하는 중. 끝난 뒤에 시작하세요");
                self.works.warning = Some(why.into());
                return;
            }
            self.begin_run(window, cx);
            return;
        }
        let Some(assigned) = plan.hardest().assigned.clone() else {
            self.works.warning = Some("모델을 고르지 않은 단계가 있음".into());
            return;
        };
        let (cwd, check) = (planned.cwd.clone(), plan.check());
        let spec = Spec {
            provider: assigned.provider,
            model: Some(assigned.model),
            effort: assigned.effort,
            cwd: cwd.clone(),
            resume: None,
            prompt: plan.prompt(),
            read_only: false,
            grant: planned.draft.grant,
            wide: self.works.settings.wide,
        };
        let repo = worktree::Repo::find(&cwd);
        let apart = self.works.settings.apart || busy.is_some();
        let task = Later {
            id: jiff::Timestamp::now().as_nanosecond().to_string(),
            goal: planned.draft.prompt.clone(),
            spec,
            auto: false,
            review: None,
            qa: None,
            bot: None,
            // 계획에서 본 명령이므로 응답이 끝나면 바로 확인한다.
            check,
        };
        match repo {
            Some(repo) if apart && (busy.is_none() || !repo.dirty) => {
                self.run_apart(task, "HEAD".into(), window, cx);
            }
            // 바로 나누지 못하면 기다리게 두고, 승인 화면에서 바꿀 수 있게 한다.
            _ if busy.is_some() => self.put_off(task, window, cx),
            _ => {
                self.run_task(task, &cwd, Some(window), cx);
            }
        }
    }

    pub(crate) fn plan_hints(&self) -> Vec<(String, &'static str, Option<ActionOf>)> {
        let Mode::Plan(planned) = &self.works.mode else {
            return Vec::new();
        };
        let hint = |key: &str, label, action| (key.to_owned(), label, action);
        let mut hints = vec![hint("↑↓", "고르기", None)];
        if planned.step().is_some() {
            hints.extend([
                hint("←→", "모델", Some((|| Box::new(MoveRight)) as ActionOf)),
                hint("tab", "effort", Some(|| Box::new(NextAttention))),
                hint("↩", "할 일 고치기", Some(|| Box::new(Open))),
                hint("⌘T", "완료 조건", Some(|| Box::new(Verify))),
                hint("⌘⌫", "단계 지우기", Some(|| Box::new(Delete))),
            ]);
        } else {
            hints.push(hint("←→", "패턴", Some(|| Box::new(MoveRight))));
            if matches!(planned.plan.pattern, Pattern::Split | Pattern::Board) {
                hints.push(hint(
                    "tab",
                    "동시 세션 수",
                    Some(|| Box::new(NextAttention)),
                ));
            }
            hints.push(hint("↩", "시작", Some(|| Box::new(Open))));
        }
        hints.push(hint("esc", "취소", Some(|| Box::new(Dismiss))));
        hints
    }

    pub(crate) fn render_plan(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let muted = color(theme.muted);
        let shell = side_panel("plan", "실행 계획");
        let enter = |el: gpui::Stateful<gpui::Div>| {
            el.with_animation(
                "plan-enter",
                Animation::new(LEAVE).with_easing(ease_out_quint()),
                |el, t| el.opacity(t),
            )
        };
        let planned = match &self.works.mode {
            Mode::Plan(planned) => planned,
            Mode::Planning { draft, .. } => {
                return Some(enter(
                    shell
                        .role(Role::Status)
                        .child(
                            row(theme, false)
                                .font_weight(FontWeight::MEDIUM)
                                .child(div().truncate().child(draft.prompt.replace('\n', " "))),
                        )
                        .child(row(theme, false).text_color(muted).child(
                            "단계를 나누는 중. 폴더를 읽기만 하며 1분 넘게 걸릴 수 있습니다",
                        )),
                ));
            }
            _ => return None,
        };
        let plan = &planned.plan;
        let line = |text: String| div().line_height(px(19.0)).text_color(muted).child(text);
        let sessions = if plan.together > 1 {
            format!("세션 {}개, 동시에 {}개", plan.sessions(), plan.together)
        } else {
            format!("세션 {}개", plan.sessions())
        };
        let alone = plan.pattern == Pattern::Alone && plan.steps.len() > 1;
        let head = row(theme, planned.row == 0)
            .id(("plan", 0_usize))
            .role(Role::ListBoxOption)
            .flex_none()
            .on_click(cx.listener(|this, _, _, cx| this.select_plan(0, cx)))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(plan.pattern.name()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(plan.reason.clone()),
            )
            .child(div().flex_none().child(sessions));
        let steps = plan.steps.iter().enumerate().map(|(at, step)| {
            let selected = planned.row == at + 1;
            let assigned = step.assigned.as_ref();
            let model = assigned.map_or("모델을 고르세요".to_owned(), |a| {
                let effort = a.effort.clone().unwrap_or_default();
                format!("{} {effort}", short_model(&a.model))
            });
            let mut notes = Vec::new();
            if !step.after.is_empty() {
                let numbers: Vec<String> = step.after.iter().map(|i| (i + 1).to_string()).collect();
                notes.push(format!("{}단계 뒤에", numbers.join(", ")));
            }
            if step.compare {
                notes.push("의견 비교".into());
            }
            let goal = step.goal().unwrap_or_else(|| "완료 조건 없음".into());
            div()
                .id(("plan", at + 1))
                .role(Role::ListBoxOption)
                .flex_none()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .when(selected, |el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, _, cx| this.select_plan(at + 1, cx)))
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
                        .child(div().flex_none().text_color(muted).child(notes.join(", ")))
                        .child(
                            div()
                                .flex_none()
                                .text_color(color(if assigned.is_some() {
                                    theme.text
                                } else {
                                    theme.attention
                                }))
                                .child(model),
                        ),
                )
                // 앱이 실행할 명령이므로 잘라서 숨기지 않는다.
                .child(line(goal).pl(px(24.0)))
                .when(selected, |el| {
                    el.child(
                        div()
                            .pl(px(24.0))
                            .pt(px(4.0))
                            .line_height(px(19.0))
                            .child(step.task.clone()),
                    )
                    .children(
                        (!step.files.is_empty()).then(|| {
                            line(format!("고칠 곳: {}", step.files.join(", "))).pl(px(24.0))
                        }),
                    )
                    .children(assigned.map(|a| line(a.reason.clone()).pl(px(24.0))))
                })
        });
        Some(enter(
            shell
                .role(Role::ListBox)
                .child(
                    row(theme, false)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(plan.task.replace('\n', " ")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .max_w(px(240.0))
                                .truncate()
                                .text_color(muted)
                                .child(shorten(&planned.cwd.display().to_string())),
                        ),
                )
                .child(
                    row(theme, false)
                        .text_color(muted)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(plan.pattern.about()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .when(planned.draft.grant == Grant::Full, |el| {
                                    el.text_color(color(theme.attention))
                                })
                                .child(format!("권한: {}", planned.draft.grant.name())),
                        ),
                )
                .child(
                    div()
                        .id("plan-rows")
                        .flex_1()
.min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&planned.scroll)
                        .flex()
                        .flex_col()
                        .child(head)
                        .children(steps),
                )
                .child({
                    let begin = cx.listener(|this, _, window, cx| {
                        this.select_plan(0, cx);
                        this.enter_plan(window, cx);
                    });
                    act_bar(
                        self.plan_hints(),
                        &["단계 지우기", "완료 조건", "할 일 고치기", "동시 세션 수"],
                        &[],
                        theme,
                    )
                    .justify_end()
                    .p(px(10.0))
                    .child(press_with("이대로 시작", Look::Main, true, theme, begin))
                })
                .when(alone, |el| {
                    let hardest = plan.hardest();
                    let model = hardest.assigned.as_ref();
                    let model = model.map_or("고르지 않은 모델", |a| short_model(&a.model));
                    el.child(row(theme, false).text_color(muted).child(format!(
                        "한 세션이 모든 단계를 차례로 합니다. 모델은 가장 어려운 단계에 맞춰 {model}"
                    )))
                }),
        ))
    }

    fn select_plan(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Mode::Plan(planned) = &mut self.works.mode
            && planned.editing.is_none()
        {
            planned.select(row);
            cx.notify();
        }
    }
}
