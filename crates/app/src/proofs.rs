//! 앱이 직접 확인한 기록을 보고 지우는 화면

use gpui::{Context, FontWeight, Role, Window, div, prelude::*, px};
use jihwi_core::{
    model::ago_at,
    run::{PROOF_DAYS, Proof},
};

use crate::{
    alert::Alert,
    command::Proofs,
    theme::{Theme, color},
    view::{Jihwi, row, side_panel},
    work::{Confirm, Mode},
};

/// 한 번에 보여주는 기록의 수
const SHOWN: usize = 200;

impl Jihwi {
    pub(crate) fn can_open_proofs(&self) -> bool {
        (self.on_page() || matches!(self.works.mode, Mode::Browse | Mode::Run | Mode::Runs))
            && !self.runs.editing_check()
    }

    pub(crate) fn open_proofs(&mut self, _: &Proofs, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_proofs() || !self.leave_page(window, cx) {
            return;
        }
        match self.runs.proofs(SHOWN) {
            Ok(list) if list.is_empty() => {
                self.works.warning = Some(Alert::info("아직 확인한 기록이 없음"));
            }
            Ok(list) => {
                self.works.mode = Mode::Proofs { list, row: 0 };
                self.clear_input(window, cx);
            }
            Err(e) => {
                self.works.warning = Some(Alert::failed(format!("확인 기록을 읽지 못함. {e:#}")))
            }
        }
        cx.notify();
    }

    pub fn proofs(&self) -> &[Proof] {
        match &self.works.mode {
            Mode::Proofs { list, .. } => list,
            _ => &[],
        }
    }

    pub(crate) fn step_proofs(&mut self, by: isize) {
        if let Mode::Proofs { list, row } = &mut self.works.mode {
            *row = row.saturating_add_signed(by).min(list.len() - 1);
            self.runs.scroll.scroll_to_item(*row);
        }
    }

    pub(crate) fn ask_forget(&mut self, cx: &mut Context<Self>) {
        self.works.mode = Mode::Confirm(Confirm {
            title: "확인 기록 모두 지우기".into(),
            detail: vec![
                "완료 명령의 출력, 검토 결과, 받아들인 기록을 지웁니다. 되돌릴 수 없습니다.".into(),
                "진행 중인 작업과 파일은 그대로 둡니다.".into(),
            ],
            word: Some("삭제"),
            forget: true,
            ..Confirm::default()
        });
        cx.notify();
    }

    pub(crate) fn render_proofs(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let Mode::Proofs { list, row: at } = &self.works.mode else {
            return None;
        };
        let muted = color(theme.muted);
        let rows = list.iter().enumerate().map(|(i, proof)| {
            let selected = i == *at;
            let (sign, ink) = if proof.ok {
                ("✓", theme.active)
            } else {
                ("✕", theme.danger)
            };
            let name = if proof.step.is_empty() {
                &proof.task
            } else {
                &proof.step
            };
            div()
                .id(("proof", i))
                .role(Role::ListBoxOption)
                .flex_none()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .when(selected, |el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Mode::Proofs { row, .. } = &mut this.works.mode {
                        *row = i;
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .line_height(px(20.0))
                        .child(
                            div()
                                .flex_none()
                                .w(px(14.0))
                                .text_color(color(ink))
                                .child(sign),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(name.replace('\n', " ")),
                        )
                        .child(div().flex_none().child(proof.kind.clone()))
                        .child(div().flex_none().text_color(muted).child(ago_at(proof.at))),
                )
                .when(selected, |el| {
                    el.child(
                        div()
                            .id(("proof-more", i))
                            .pl(px(24.0))
                            .pt(px(4.0))
                            .max_h(px(200.0))
                            .overflow_y_scroll()
                            .line_height(px(19.0))
                            .text_color(muted)
                            .child(proof.detail.clone()),
                    )
                })
        });
        let rows: Vec<_> = rows.collect();
        Some(
            side_panel("proofs", "확인 기록")
                .role(Role::ListBox)
                .child(
                    row(theme, false)
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::MEDIUM)
                                .child("앱이 직접 확인한 기록"),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(muted)
                                .child(format!("{PROOF_DAYS}일 뒤 지움")),
                        ),
                )
                .child(
                    div()
                        .id("proof-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.runs.scroll)
                        .flex()
                        .flex_col()
                        .children(rows),
                ),
        )
    }
}
