//! 새 작업을 어떤 방식으로 처리하고 세션에 어디까지 허락할지 고르는 목록.

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use jihwi_core::{plan::Pattern, session::Grant};

use crate::{
    command::{PickGrant, PickMethod, PickSite},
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

    pub(crate) fn pick_site_panel(
        &mut self,
        _: &PickSite,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_manner(DraftPanel::Sites, window, cx);
    }

    fn manner_count(&self, draft: &Draft) -> usize {
        match draft.panel {
            DraftPanel::Methods => METHODS.len(),
            DraftPanel::Sites => self.sites(draft).len(),
            _ => Grant::ALL.len(),
        }
    }

    fn open_manner(&mut self, panel: DraftPanel, window: &mut Window, cx: &mut Context<Self>) {
        let site = match &self.works.mode {
            Mode::Draft(draft) => {
                let now = self.site_of(draft).0;
                let mut sites = self.sites(draft).into_iter();
                sites.position(|s| Some(s) == now)
            }
            _ => None,
        };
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
            draft.asked = false;
            let at = match panel {
                DraftPanel::Methods => METHODS.iter().position(|m| *m == draft.method),
                DraftPanel::Sites => site,
                _ => Grant::ALL.iter().position(|g| *g == draft.grant),
            };
            draft.option_pick = at.unwrap_or(0);
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn step_manner(&mut self, down: isize) {
        let Mode::Draft(draft) = &self.works.mode else {
            return;
        };
        let last = self.manner_count(draft) - 1;
        if let Mode::Draft(draft) = &mut self.works.mode {
            draft.option_pick = draft.option_pick.saturating_add_signed(down).min(last);
        }
    }

    pub(crate) fn choose_manner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let site = match &self.works.mode {
            Mode::Draft(draft) => self.sites(draft).get(draft.option_pick).copied(),
            _ => None,
        };
        let mut go = false;
        if let Mode::Draft(draft) = &mut self.works.mode {
            match draft.panel {
                DraftPanel::Methods => draft.method = METHODS[draft.option_pick],
                DraftPanel::Sites => {
                    draft.site = site;
                    go = std::mem::take(&mut draft.asked);
                }
                _ => draft.grant = Grant::ALL[draft.option_pick],
            }
            draft.panel = DraftPanel::Folders;
        }
        self.clear_input(window, cx);
        // 시작하려다 물은 것이면 고른 대로 바로 시작한다.
        if go {
            self.start(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn manner_rows(
        &self,
        draft: &Draft,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let sites = self.sites(draft);
        let site = self.site_of(draft).0;
        (0..self.manner_count(draft))
            .map(|at| {
                let (name, about, now, full) = match draft.panel {
                    DraftPanel::Methods => {
                        let method = METHODS[at];
                        let now = method == draft.method;
                        (
                            method_name(method),
                            method_about(method).to_owned(),
                            now,
                            false,
                        )
                    }
                    DraftPanel::Sites => {
                        let about = self.site_about(draft, sites[at]);
                        (sites[at].name(), about, site == Some(sites[at]), false)
                    }
                    _ => {
                        let grant = Grant::ALL[at];
                        let full = grant == Grant::Full;
                        let now = grant == draft.grant;
                        (grant.name(), grant.about().to_owned(), now, full)
                    }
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
                            .w(px(112.0))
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
