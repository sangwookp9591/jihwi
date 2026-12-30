//! 새 작업을 어떤 방식으로 처리하고 세션에 어디까지 허락할지 고르는 목록.

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use jihwi_core::{plan::Pattern, session::Grant};

use crate::{
    command::{PickGrant, PickMethod},
    theme::{Theme, color},
    view::{Jihwi, row},
    work::{Draft, DraftPanel, Mode, Work},
};

/// 비어 있으면 단계를 나눈 뒤 맞는 것을 고른다.
pub(crate) const METHODS: [Option<Pattern>; 6] = [
    Some(Pattern::Alone),
    None,
    Some(Pattern::Sequence),
    Some(Pattern::Split),
    Some(Pattern::Board),
    Some(Pattern::Debate),
];

pub(crate) fn method_name(method: Option<Pattern>) -> &'static str {
    method.map_or("알아서 나누기", Pattern::name)
}

pub(crate) fn method_about(method: Option<Pattern>) -> &'static str {
    method.map_or("모델이 단계를 나누고 맞는 방식을 고릅니다", Pattern::about)
}

fn count(panel: DraftPanel) -> usize {
    match panel {
        DraftPanel::Methods => METHODS.len(),
        _ => Grant::ALL.len(),
    }
}

impl Jihwi {
    pub(crate) fn pick_method_panel(
        &mut self,
        _: &PickMethod,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_manner(DraftPanel::Methods, window, cx);
    }

    pub(crate) fn pick_grant_panel(
        &mut self,
        _: &PickGrant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_manner(DraftPanel::Grants, window, cx);
    }

    fn open_manner(&mut self, panel: DraftPanel, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Draft(draft) = &mut self.works.mode else {
            if panel == DraftPanel::Grants {
                self.open_tune(0, window, cx);
            }
            return;
        };
        if draft.panel == panel {
            draft.panel = DraftPanel::Folders;
        } else {
            draft.panel = panel;
            let at = match panel {
                DraftPanel::Methods => METHODS.iter().position(|m| *m == draft.method),
                _ => Grant::ALL.iter().position(|g| *g == draft.grant),
            };
            draft.option_pick = at.unwrap_or(0);
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn step_manner(&mut self, down: isize) {
        if let Mode::Draft(draft) = &mut self.works.mode {
            let last = count(draft.panel) - 1;
            draft.option_pick = draft.option_pick.saturating_add_signed(down).min(last);
        }
    }

    pub(crate) fn choose_manner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Mode::Draft(draft) = &mut self.works.mode {
            match draft.panel {
                DraftPanel::Methods => draft.method = METHODS[draft.option_pick],
                _ => draft.grant = Grant::ALL[draft.option_pick],
            }
            draft.panel = DraftPanel::Folders;
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn manner_rows(
        &self,
        draft: &Draft,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let methods = draft.panel == DraftPanel::Methods;
        (0..count(draft.panel))
            .map(|at| {
                let (name, about, now, full) = if methods {
                    let method = METHODS[at];
                    let now = method == draft.method;
                    (method_name(method), method_about(method), now, false)
                } else {
                    let grant = Grant::ALL[at];
                    let full = grant == Grant::Full;
                    (grant.name(), grant.about(), grant == draft.grant, full)
                };
                row(theme, at == draft.option_pick)
                    .id(("draft-manner", at))
                    .role(Role::ListBoxOption)
                    .aria_label(SharedString::from(format!("{name}. {about}")))
                    .flex_none()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Mode::Draft(draft) = &mut this.works.mode {
                            draft.option_pick = at;
                        }
                        this.choose_manner(window, cx);
                    }))
                    .child(
                        div()
                            .flex_none()
                            .w(px(96.0))
                            .when(now, |el| el.font_weight(FontWeight::MEDIUM))
                            .when(full, |el| el.text_color(color(theme.attention)))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(color(theme.muted))
                            .child(about),
                    )
                    .when(now, |el| {
                        el.child(div().flex_none().text_color(color(theme.active)).child("✓"))
                    })
                    .into_any_element()
            })
            .collect()
    }

    /// 도는 세션이 어떤 방식과 권한으로 일하는지
    pub(crate) fn manner_of(&self, work: &Work) -> String {
        let run = work.seat.as_ref().and_then(|seat| self.run_of(seat));
        let spec = &work.record.spec;
        let method = match run {
            Some(run) => match &run.origin {
                Some(origin) => format!("워크플로우 {}", origin.name),
                None => run.plan.pattern.name().to_owned(),
            },
            None => Pattern::Alone.name().to_owned(),
        };
        let grant = match run.and_then(|r| r.origin.as_ref()) {
            _ if spec.read_only => "읽기만",
            Some(origin) => origin.auto.label(),
            None => spec.grant.name(),
        };
        format!("처리 {method} · 권한 {grant}")
    }
}
