//! 올린 PR을 지켜본다. CI 실패, 충돌, 리뷰를 세션에 다시 맡기고, 고친 것을 올리는 것은 사람이 정한다.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use gpui::{AnyElement, Context, div, prelude::*, px};
use jihwi_core::{
    github,
    pull::{self, Next, Seen, Watch},
    run::Run,
};

use crate::{
    alert::Alert,
    dialog::{Look, press_with},
    run::title,
    theme::{Theme, color},
    view::Jihwi,
    work::{EXIT_LIMIT, Work},
};

/// PR을 다시 읽는 간격
const EVERY: Duration = Duration::from_secs(60);

/// PR 하나를 읽는 일
#[derive(Default)]
pub(crate) struct Glance {
    at: Option<Instant>,
    busy: bool,
}

/// PR의 주소 끝에 있는 번호
pub(crate) fn number_of(url: &str) -> Option<u64> {
    url.trim_end_matches('/')
        .rsplit_once("/pull/")?
        .1
        .parse()
        .ok()
}

impl Jihwi {
    /// 사람이 켠 워크플로우의 PR이고 지금 세션을 더 띄워도 되는지
    fn may_rework(&self, run: &Run) -> bool {
        let id = run.origin.as_ref().map(|o| &o.workflow);
        let mut flows = self.flows.list.iter();
        let on = flows.any(|f| Some(&f.id) == id && f.enabled);
        let busy = id.is_some_and(|id| self.flow_busy(id));
        on && !busy && run.resting() && !self.works.settings.hold && !self.runs.busy
    }

    /// 고칠 차례를 기다리는 PR이 있으면 새 이슈를 맡지 않는다. 벌여 놓은 일부터 끝낸다.
    pub(crate) fn pull_waits(&self, flow: &str) -> bool {
        self.runs_of(flow)
            .any(|r| r.watch.as_ref().is_some_and(|w| w.waits))
    }

    /// 1초마다 부른다. 때가 된 PR을 뒤에서 읽는다.
    pub(crate) fn watch_pulls(&mut self, cx: &mut Context<Self>) {
        self.return_answers(cx);
        let now = cx.background_executor().now();
        let due = self.all_runs().filter_map(|run| {
            let watch = run.watch.as_ref().filter(|w| w.over.is_none())?;
            let glance = self.flows.glances.get(&run.id);
            let wait = glance.is_some_and(|g| {
                g.busy
                    || g.at
                        .is_some_and(|at| now.saturating_duration_since(at) < EVERY)
            });
            let base = run.repo.as_ref()?.branch.clone()?;
            let may = self.may_rework(run);
            // 기다리던 차례가 오면 1분을 채우지 않는다.
            let turn = may && watch.waits && glance.is_none_or(|g| !g.busy);
            (!wait || turn).then(|| (run.id.clone(), watch.clone(), base, may))
        });
        let due: Vec<_> = due.collect();
        for (id, watch, base, may) in due {
            let glance = self.flows.glances.entry(id.clone()).or_default();
            (glance.busy, glance.at) = (true, Some(now));
            let gh = self.flows.gh.clone();
            cx.spawn(async move |this, cx| {
                let asked = watch.clone();
                let read = cx
                    .background_spawn(async move { pull::look(&gh, &watch, &base, may) })
                    .await;
                this.update(cx, |this, cx| this.pull_read(&id, &asked, read, cx))
                    .ok();
            })
            .detach();
        }
    }

    fn pull_read(
        &mut self,
        id: &str,
        asked: &Watch,
        read: Result<(Seen, Next)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(glance) = self.flows.glances.get_mut(id) {
            glance.busy = false;
        }
        cx.notify();
        let Some(run) = self.runs.find_mut(id) else {
            return;
        };
        let Some(watch) = run.watch.as_mut() else {
            return;
        };
        // 읽는 사이 더 올렸거나 사람이 맡았으면 옛 답으로 정하지 않는다.
        if (&watch.head, watch.mine) != (&asked.head, asked.mine) {
            return;
        }
        let (seen, mut next) = match read {
            Ok(read) => read,
            Err(e) => {
                watch.missed(format!("{e:#}"));
                self.save_run(id);
                return;
            }
        };
        if !run.resting() && matches!(next, Next::Fix(..) | Next::Hold(_) | Next::Later(_)) {
            next = Next::Wait;
        }
        if let Some(watch) = run.watch.as_mut() {
            watch.note(&seen, &next, jiff::Timestamp::now().as_second());
        }
        self.save_run(id);
        match next {
            Next::Ended(merged) => self.pull_ended(id, merged, cx),
            Next::Fix(fixing, why) => self.rework(id, fixing, why, seen, cx),
            Next::Wait | Next::Later(_) | Next::Hold(_) => {}
        }
    }

    /// 원격의 최신 커밋을 받아 온 뒤 고치는 단계를 시작한다.
    fn rework(
        &mut self,
        id: &str,
        fixing: pull::Fixing,
        why: String,
        seen: Seen,
        cx: &mut Context<Self>,
    ) {
        let run = self.all_runs().find(|r| r.id == id);
        let Some(run) = run.filter(|r| self.may_rework(r)) else {
            return;
        };
        let (Some(repo), Some(watch)) = (run.repo.clone(), run.watch.clone()) else {
            return;
        };
        let (id, head) = (id.to_owned(), watch.head.clone());
        self.runs.busy = true;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { repo.fetch_offered(&watch.branch) })
                .await;
            this.update(cx, |this, cx| {
                this.runs.busy = false;
                let (models, budgets) = (this.usable_models(), this.budget_states());
                let Some(run) = this.runs.find_mut(&id) else {
                    return;
                };
                let base = match found {
                    // 다르면 다음에 읽을 때 사람에게 알린다.
                    Ok((now, _)) if now != head => return,
                    Ok((_, base)) => base,
                    Err(e) => {
                        if let Some(watch) = run.watch.as_mut() {
                            watch.missed(format!("{e:#}"));
                        }
                        this.save_run(&id);
                        return;
                    }
                };
                // 받아 오는 사이 사람이 맡았을 수 있다.
                if run.watch.as_ref().is_none_or(|w| w.mine)
                    || !run.rework(fixing, &why, base, &this.works.rules, &models, &budgets)
                {
                    return;
                }
                if let Some(watch) = run.watch.as_mut() {
                    watch.began(fixing, &seen);
                }
                let text = format!("{}: {}", fixing.title(), title(&run.plan.task));
                this.works.warning = Some(Alert::info(text));
                this.drive(&id, Vec::new(), cx);
            })
            .ok();
        })
        .detach();
    }

    /// 맡은 세션이 아무것도 고치지 않고 끝냈으면 그 답을 사람에게 보인다.
    fn return_answers(&mut self, cx: &mut Context<Self>) {
        if self.runs.busy {
            return;
        }
        let found = self.all_runs().find_map(|run| {
            let part = run.parts.last().filter(|p| run.reworked() && !p.changed)?;
            let clash = run.watch.as_ref()?.fixing == Some(pull::Fixing::Clash);
            (!clash).then(|| (run.id.clone(), part.result.clone()))
        });
        if let Some((id, answer)) = found {
            if let Some(watch) = self.runs.find_mut(&id).and_then(|r| r.watch.as_mut()) {
                watch.answered(answer);
            }
            self.put_away(&id, cx);
        }
    }

    /// 하던 고치기를 버리고 세션과 작업용 폴더를 치운다. PR은 계속 지켜본다.
    fn put_away(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(run) = self.runs.find_mut(id) else {
            return;
        };
        run.halt();
        let (repo, folder) = (run.repo.clone(), self.runs.folder(id));
        let closing = self.close_seats(id);
        self.runs.busy = true;
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            Self::wait_closed(&this, cx, &id, &closing).await;
            let removed = cx
                .background_spawn(async move { repo.map(|r| r.remove(&folder)).transpose() })
                .await;
            this.update(cx, |this, cx| {
                this.runs.busy = false;
                if let Some(run) = this.runs.find_mut(&id) {
                    run.drop_rework();
                }
                if let Err(e) = removed {
                    this.works.warning = Some(Alert::failed(format!("작업용 폴더가 남음. {e:#}")));
                }
                this.save_run(&id);
                this.start_waiting(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 쓰고 있는 폴더를 지우지 않도록 세션과 뒤에서 하던 일이 끝날 때까지 기다린다.
    pub(crate) async fn wait_closed(
        this: &gpui::WeakEntity<Self>,
        cx: &mut gpui::AsyncApp,
        id: &str,
        closing: &[Work],
    ) {
        let step = Duration::from_millis(100);
        let mut waited = Duration::ZERO;
        while waited < EXIT_LIMIT {
            let pending = this.read_with(cx, |this, _| this.runs.pending(id));
            if pending.unwrap_or(0) == 0 && closing.iter().all(|w| w.agent.closed()) {
                break;
            }
            cx.background_executor().timer(step).await;
            waited += step;
        }
    }

    /// 사람이 직접 맡는다. 고치던 세션은 끝낸다.
    pub(crate) fn take_pull(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.runs.busy {
            self.works.warning = Some("다른 작업을 시작하거나 끝맺는 중. 잠시 뒤에 다시".into());
            return;
        }
        let Some(run) = self.runs.find_mut(id) else {
            return;
        };
        let resting = run.resting();
        if let Some(watch) = run.watch.as_mut() {
            watch.take_over();
        }
        match resting {
            true => self.save_run(id),
            false => self.put_away(id, cx),
        }
        self.works.warning = Some(Alert::info("이 PR은 지켜보기만 함"));
        cx.notify();
    }

    /// 지금 커밋부터 다시 앱에 맡긴다.
    pub(crate) fn give_pull(&mut self, id: &str, cx: &mut Context<Self>) {
        let watch = self.runs.find_mut(id).and_then(|r| r.watch.as_mut());
        if let Some(watch) = watch {
            watch.hand_back();
            self.save_run(id);
            self.look_pull(id, cx);
        }
    }

    /// 기다리지 않고 지금 다시 읽는다.
    pub(crate) fn look_pull(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(glance) = self.flows.glances.get_mut(id) {
            glance.at = None;
        }
        self.watch_pulls(cx);
        cx.notify();
    }

    /// PR이 합쳐지거나 닫혔다. 남은 세션과 폴더를 치우고 기록만 남긴다.
    fn pull_ended(&mut self, id: &str, merged: bool, cx: &mut Context<Self>) {
        // 끝맺는 중이면 다음에 읽을 때 한다.
        if self.runs.busy {
            if let Some(watch) = self.runs.find_mut(id).and_then(|r| r.watch.as_mut()) {
                watch.over = None;
            }
            return;
        }
        let Some(run) = self.runs.find_mut(id) else {
            return;
        };
        if !run.done() {
            run.halt();
        }
        let run = run.clone();
        let (repo, folder) = (run.repo.clone(), self.runs.folder(id));
        let closing = self.close_seats(id);
        self.runs.busy = true;
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            Self::wait_closed(&this, cx, &id, &closing).await;
            let removed = cx
                .background_spawn(async move { repo.map(|r| r.remove(&folder)).transpose() })
                .await;
            this.update(cx, |this, cx| {
                this.runs.busy = false;
                this.log_flow(&run, Some(merged));
                let said = run.watch.as_ref().map(Watch::status).unwrap_or_default();
                let name = title(&run.plan.task);
                let closed = this.close_record(&id);
                this.works.warning = Some(match removed.map(drop).and(closed) {
                    Ok(()) => Alert::info(format!("{said}: {name}")),
                    Err(e) => Alert::failed(format!("{said}. 정리하지 못함. {e:#}")),
                });
                this.tell_person(&id, said, name, cx);
                this.refresh(cx);
                this.start_waiting(cx);
            })
            .ok();
        })
        .detach();
    }

    // 맡은 이슈가 취소됐을 때

    /// 라벨이 떨어졌거나 닫힌 이슈의 작업을 찾는다. `open`은 지금 라벨이 붙은 이슈 전부다.
    pub(crate) fn check_dropped(&mut self, flow: &str, open: &[u64], cx: &mut Context<Self>) {
        let lost = self.runs_of(flow).filter_map(|run| {
            let origin = run.origin.as_ref()?;
            let issue = run.issue()?;
            let held = origin.kept || origin.dropped.is_some() || run.done();
            (!held && !issue.label.is_empty() && !open.contains(&issue.number))
                .then(|| (run.id.clone(), issue.clone(), run.root.clone()))
        });
        let lost: Vec<_> = lost.collect();
        for (id, issue, root) in lost {
            let gh = self.flows.gh.clone();
            cx.spawn(async move |this, cx| {
                // 목록을 잘못 읽었을 수 있어 그 이슈만 다시 본다.
                let asked = issue.clone();
                let wanted = cx
                    .background_spawn(
                        async move { gh.still_wanted(&github::repo_of(&root)?, &asked) },
                    )
                    .await;
                if !matches!(wanted, Ok(false)) {
                    return;
                }
                this.update(cx, |this, cx| {
                    let why = format!(
                        "이슈 #{}이 닫혔거나 ‘{}’ 라벨이 떨어져 멈춤",
                        issue.number, issue.label
                    );
                    let run = this.runs.find_mut(&id).filter(|r| !r.done());
                    let Some(origin) = run.and_then(|r| r.origin.as_mut()) else {
                        return;
                    };
                    if origin.kept || origin.dropped.is_some() {
                        return;
                    }
                    origin.dropped = Some(why.clone());
                    this.halt(&id);
                    this.save_run(&id);
                    this.works.warning = Some(why.into());
                    this.start_waiting(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// 이슈가 취소됐어도 이어서 한다.
    pub(crate) fn keep_dropped(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(run) = self.runs.find_mut(id) else {
            return;
        };
        if let Some(origin) = run.origin.as_mut() {
            (origin.dropped, origin.kept) = (None, true);
        }
        run.resume();
        self.drive(id, Vec::new(), cx);
    }

    // 그리기

    /// 이 워크플로우가 지켜보는 PR
    pub(crate) fn render_pulls(
        &self,
        flow: &str,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let watched = self.runs_of(flow).filter(|r| r.watch.is_some());
        watched
            .filter_map(|run| self.render_pull(run, theme, cx))
            .collect()
    }

    /// PR 하나의 상태와 할 수 있는 일
    pub(crate) fn render_pull(
        &self,
        run: &Run,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let watch = run.watch.as_ref()?;
        let trouble = watch.trouble();
        let ink = match (&trouble, watch.ready) {
            (Some(_), _) => theme.attention,
            (None, true) => theme.active,
            (None, false) => theme.text,
        };
        let state = match watch.fixing.filter(|_| !run.resting()) {
            Some(fixing) => format!("PR #{} · {}", watch.number, fixing.title()),
            None => watch.status(),
        };
        let now = jiff::Timestamp::now().as_second();
        let read = match watch.read_at.map(|at| (now - at).max(0) / 60) {
            None => "아직 읽지 않음".to_owned(),
            Some(0) => "방금 읽음".to_owned(),
            Some(minutes) => format!("{minutes}분 전에 읽음"),
        };
        let quiet = |text: String| {
            div()
                .text_color(color(theme.muted))
                .line_height(px(19.0))
                .child(text)
        };
        let (url, id) = (watch.url.clone(), run.id.clone());
        let (take, mine) = (id.clone(), watch.mine);
        Some(
            div()
                .id(gpui::SharedString::from(format!("pull-{}", watch.number)))
                .debug_selector({
                    let number = watch.number;
                    move || format!("pull-{number}")
                })
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(quiet(run.issue().map_or_else(
                    || title(&run.plan.task),
                    |issue| format!("#{} {}", issue.number, title(&issue.title)),
                )))
                .child(
                    div()
                        .text_color(color(ink))
                        .line_height(px(19.0))
                        .child(state),
                )
                .children(trouble.map(quiet))
                .child(quiet(format!(
                    "{read} · 다시 맡길 수 있는 횟수: {}",
                    watch.left()
                )))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(press_with(
                            "PR 열기",
                            Look::Plain,
                            true,
                            theme,
                            move |_, _, cx| cx.open_url(&url),
                        ))
                        .child(press_with(
                            "PR 다시 읽기",
                            Look::Plain,
                            true,
                            theme,
                            cx.listener(move |this, _, _, cx| this.look_pull(&id, cx)),
                        ))
                        .child(press_with(
                            if mine {
                                "앱에 다시 맡기기"
                            } else {
                                "내가 맡기"
                            },
                            Look::Plain,
                            true,
                            theme,
                            cx.listener(move |this, _, _, cx| match mine {
                                true => this.give_pull(&take, cx),
                                false => this.take_pull(&take, cx),
                            }),
                        )),
                )
                .into_any_element(),
        )
    }

    /// 작업의 기록을 지운다. 실행 기록은 남는다.
    pub(crate) fn close_record(&mut self, id: &str) -> Result<()> {
        self.forget_run(id);
        self.flows.glances.remove(id);
        let closed = self.runs.journal.as_ref().map(|j| j.close(id));
        closed
            .transpose()
            .map(drop)
            .context("작업 기록을 지우지 못함")
    }
}
