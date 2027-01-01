//! 라벨이 붙은 GitHub 이슈를 찾아 워크플로우를 시작하고, 끝난 작업을 PR로 올린다.

use std::time::{Duration, Instant};

use anyhow::Result;
use gpui::{AnyElement, Context, div, prelude::*, px};
use jihwi_core::{
    github::{self, Found},
    workflow::{Fire, Trigger, Workflow},
};

use crate::{
    alert::Alert,
    dialog::{Look, press_with},
    flow_tune::{part, rich, row},
    flows::{OPEN_RUNS, Spot, Want},
    theme::{Theme, color},
    view::Jihwi,
};

/// 이슈를 다시 읽는 간격
const EVERY: Duration = Duration::from_secs(60);

/// 워크플로우 하나가 지켜보는 이슈
#[derive(Default)]
pub(crate) struct Lookout {
    at: Option<Instant>,
    busy: bool,
    /// 읽은 저장소와 열린 이슈의 수, 읽지 못했으면 그 까닭
    seen: Option<Result<(String, usize), String>>,
}

fn label_of(flow: &Workflow) -> Option<&str> {
    flow.triggers.iter().find_map(|t| match t {
        Trigger::Issue { label, on: true } => Some(label.as_str()),
        _ => None,
    })
}

impl Jihwi {
    /// 1초마다 부른다. 때가 된 워크플로우의 이슈를 뒤에서 읽는다.
    pub(crate) fn watch_issues(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let list = self.flows.list.iter();
        let due = list.filter(|f| f.enabled && !self.works.settings.hold);
        let due = due.filter_map(|flow| {
            let look = self.flows.lookouts.get(&flow.id);
            let wait = look.is_some_and(|l| {
                l.busy
                    || l.at
                        .is_some_and(|at| now.saturating_duration_since(at) < EVERY)
            });
            let label = label_of(flow).filter(|_| !wait)?;
            // 하나씩 한다. 쌓아 두면 밀린 이슈가 한꺼번에 돈다.
            let queued = self.flows.queue.iter().any(|(_, f)| f.workflow == flow.id);
            let full = self.open_runs_of(&flow.id) >= OPEN_RUNS;
            let busy = self.flow_busy(&flow.id);
            let free = !queued && !full && !busy && self.flow_quota(flow);
            // 도는 중에도 읽어야 그 이슈가 취소된 것을 안다.
            (free || busy).then(|| (flow.id.clone(), flow.folder.clone(), label.to_owned()))
        });
        let due: Vec<_> = due.collect();
        for (id, folder, label) in due {
            let look = self.flows.lookouts.entry(id.clone()).or_default();
            (look.busy, look.at) = (true, Some(now));
            let gh = self.flows.gh.clone();
            cx.spawn(async move |this, cx| {
                let wanted = label.clone();
                let read = cx
                    .background_spawn(async move {
                        let slug = github::repo_of(&folder)?;
                        let (found, whole) = gh.issues(&slug, &wanted)?;
                        anyhow::Ok((slug, found, whole))
                    })
                    .await;
                this.update(cx, |this, cx| this.issues_read(&id, &label, read, cx))
                    .ok();
            })
            .detach();
        }
    }

    fn issues_read(
        &mut self,
        id: &str,
        label: &str,
        read: Result<(String, Vec<Found>, bool)>,
        cx: &mut Context<Self>,
    ) {
        let look = self.flows.lookouts.entry(id.to_owned()).or_default();
        look.busy = false;
        cx.notify();
        let (slug, found, whole) = match read {
            Ok(read) => read,
            Err(e) => {
                let why = format!("{e:#}");
                // 같은 까닭을 1분마다 다시 알리지 않는다.
                let told = matches!(&look.seen, Some(Err(old)) if *old == why);
                look.seen = Some(Err(why.clone()));
                if !told {
                    self.note_flow(id, &format!("GitHub 이슈를 읽지 못함. {why}"));
                }
                return;
            }
        };
        look.seen = Some(Ok((slug, found.len())));
        // 읽는 사이 끄거나 라벨을 바꿨으면 옛 답으로 시작하지 않는다.
        let flow = self.flows.list.iter().find(|f| f.id == id);
        let same = flow.is_some_and(|f| f.enabled && label_of(f) == Some(label));
        if !same || self.works.settings.hold {
            return;
        }
        let Some(journal) = &self.runs.journal else {
            return;
        };
        let open: Vec<u64> = found.iter().map(|f| f.issue.number).collect();
        if whole {
            journal.forget_issues(id, &open).ok();
        }
        if whole {
            self.check_dropped(id, &open, cx);
        }
        let flow = self.flows.list.iter().find(|f| f.id == id);
        if self.flow_busy(id) || self.pull_waits(id) || !flow.is_some_and(|f| self.flow_quota(f)) {
            return;
        }
        let Some(journal) = &self.runs.journal else {
            return;
        };
        let mark = |number: u64| format!("issue:{id}:{number}");
        // 기록을 읽지 못하면 같은 이슈를 되풀이하지 않게 시작하지 않는다.
        let mut new = found.into_iter();
        let new = new.find(|f| matches!(journal.mark(&mark(f.issue.number)), Ok(None)));
        let Some(Found { issue, text }) = new else {
            return;
        };
        let second = jiff::Timestamp::now().as_second();
        if let Err(e) = journal.set_mark(&mark(issue.number), second) {
            self.works.warning = Some(Alert::failed(format!("맡은 이슈를 적지 못함. {e:#}")));
            return;
        }
        self.enqueue(Fire {
            workflow: id.to_owned(),
            trigger: format!("이슈 #{}", issue.number),
            input: text,
            external: true,
            issue: Some(issue),
            ..Fire::default()
        })
        .ok();
        self.start_flows(cx);
    }

    /// 기다리지 않고 지금 다시 읽는다.
    fn look_now(&mut self, cx: &mut Context<Self>) {
        if let Ok(id) = self.flows.flow_id()
            && let Some(look) = self.flows.lookouts.get_mut(&id)
        {
            look.at = None;
        }
        self.watch_issues(cx);
        cx.notify();
    }

    pub(crate) fn issue_here(&self) -> bool {
        let trigger = match self.spot() {
            Some(Spot::Trigger(at)) => self.flows.flow().and_then(|f| f.triggers.get(at)),
            _ => None,
        };
        matches!(trigger, Some(Trigger::Issue { .. }))
    }

    pub(crate) fn write_label(&mut self, text: &str) -> Result<()> {
        let Some(Spot::Trigger(at)) = self.spot() else {
            return Ok(());
        };
        github::check_label(text)?;
        self.change_flow(|f| {
            if let Trigger::Issue { label, .. } = &mut f.triggers[at] {
                text.trim().clone_into(label);
            }
        })?;
        if let Ok(id) = self.flows.flow_id() {
            self.flows.lookouts.remove(&id);
        }
        self.flows.want = Want::Edit;
        Ok(())
    }

    /// 목록과 설명에 붙이는 지금 상태. 문제가 있으면 둘째가 true
    pub(crate) fn issue_state(&self, flow: &Workflow) -> Option<(String, bool)> {
        match self.flows.lookouts.get(&flow.id)?.seen.as_ref()? {
            Ok((slug, 0)) => Some((format!("{slug}에 지금은 없음"), false)),
            Ok((slug, count)) => Some((format!("{slug}에 {count}개 열려 있음"), false)),
            Err(why) => Some((why.clone(), true)),
        }
    }

    pub(crate) fn render_issue(
        &self,
        label: &str,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        if self.flows.want == Want::Label {
            return vec![part(
                "찾을 라벨",
                theme,
                self.flow_field("저장", true, theme),
            )];
        }
        let line = |text: &str, ink: u32| {
            div()
                .text_color(color(ink))
                .line_height(px(19.0))
                .child(rich(text, theme))
        };
        let mut rows = vec![part(
            "찾을 라벨",
            theme,
            line(&format!("`{label}`"), theme.text),
        )];
        let state = self.flows.flow().and_then(|f| self.issue_state(f));
        if let Some((text, bad)) = state {
            let ink = if bad { theme.attention } else { theme.text };
            rows.push(part("GitHub", theme, line(&text, ink)));
        }
        let held = label.to_owned();
        let on = self.flows.flow().is_some_and(|f| f.enabled);
        let on = on && self.flows.proposal.is_none();
        let id = self.flows.flow().map(|f| f.id.clone());
        let pulls = self.render_pulls(&id.unwrap_or_default(), theme, cx);
        rows.extend(pulls.into_iter().map(|pull| part("올린 PR", theme, pull)));
        rows.push(
            row()
                .child(press_with(
                    "라벨 바꾸기",
                    Look::Plain,
                    true,
                    theme,
                    cx.listener(move |this, _, window, cx| {
                        if this.free_field(window, cx) {
                            this.flows.want = Want::Label;
                            this.type_text(&held, window, cx);
                        }
                        cx.notify();
                    }),
                ))
                .when(on, |el| {
                    let look = cx.listener(|this, _, _, cx| this.look_now(cx));
                    el.child(press_with("지금 읽기", Look::Plain, true, theme, look))
                })
                .into_any_element(),
        );
        rows
    }
}
