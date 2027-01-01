//! 가운데에 뜨는 확인창과 그 안의 단추, 입력칸.

use gpui::{
    Animation, AnimationExt, FontWeight, MouseButton, Role, SharedString, div, ease_out_quint,
    prelude::*, px,
};

use jihwi_core::control::Job;

use crate::{
    command::{Approve, Deny, Dismiss, NextAttention, Open},
    flow_edit::Act,
    run::End,
    theme::{Theme, color},
    view::{ActionOf, Jihwi, LEAVE, popup},
    work::{Confirm, Mode, Purpose, shorten},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    Plain,
    Main,
    /// 되돌릴 수 없는 일
    Danger,
}

impl Look {
    /// 바탕색과 글자색
    pub fn inks(self, theme: Theme) -> (u32, u32) {
        match self {
            Look::Plain => (theme.panel, theme.text),
            Look::Main => (theme.text, theme.panel),
            Look::Danger => (theme.danger, theme.panel),
        }
    }
}

/// 글자가 있는 단추. 준비가 안 됐으면 흐리지만 눌러서 이유를 볼 수 있다.
pub(crate) fn press(
    label: &'static str,
    look: Look,
    ready: bool,
    theme: Theme,
    act: ActionOf,
) -> impl IntoElement {
    press_with(label, look, ready, theme, move |_, window, cx| {
        window.dispatch_action(act(), cx);
    })
}

pub(crate) fn press_with(
    label: &'static str,
    look: Look,
    ready: bool,
    theme: Theme,
    act: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let (back, ink) = look.inks(theme);
    div()
        .id(label)
        .debug_selector(move || format!("press-{label}"))
        .role(Role::Button)
        .aria_label(SharedString::from(label))
        .flex_none()
        .h(px(30.0))
        .px(px(14.0))
        .flex()
        .items_center()
        .rounded(px(8.0))
        .border_1()
        .border_color(color(match look {
            Look::Plain => theme.line,
            _ => back,
        }))
        .bg(color(back))
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(ink))
        .cursor_pointer()
        .opacity(if ready { 1.0 } else { 0.45 })
        .when(ready, |el| {
            el.hover(|el| match look {
                Look::Plain => el.bg(color(theme.selection)),
                _ => el.opacity(0.88),
            })
        })
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            act(event, window, cx);
        })
        .child(label)
}

/// 키 안내에 있는 일을 단추로도 누르게 한다. `wanted`의 순서로 놓고 마지막에 있는 것을 진하게 그린다.
pub(crate) fn act_bar(
    hints: Vec<(String, &'static str, Option<ActionOf>)>,
    wanted: &[&str],
    main: &[&str],
    theme: Theme,
) -> gpui::Div {
    let buttons = wanted.iter().filter_map(|label| {
        let (_, label, act) = hints.iter().find(|(_, l, _)| l == label)?;
        let look = match main.contains(label) {
            true => Look::Main,
            false => Look::Plain,
        };
        Some(press(label, look, true, theme, (*act)?))
    });
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .gap(px(8.0))
        .children(buttons.collect::<Vec<_>>())
}

/// 확인창에서 진행하는 단추의 말
fn go(confirm: &Confirm) -> &'static str {
    if let Some(go) = confirm.go {
        return go;
    }
    if let Some((_, end)) = &confirm.end {
        return match end {
            End::Merge => "합치기",
            End::Pull => "PR 만들기",
            End::Discard => "버리기",
            End::Resolve => "충돌 풀기",
        };
    }
    match &confirm.act {
        Some(Act::Remove(_)) => return "지우기",
        Some(Act::Wire(wire)) => return if wire.on { "연결" } else { "연결 해제" },
        None => {}
    }
    let deletes = confirm
        .jobs
        .iter()
        .any(|job| matches!(job, Job::Delete { .. }));
    if confirm.forget || deletes {
        "지우기"
    } else if confirm.resume.is_some() {
        "이어받기"
    } else if confirm.scope.is_some() {
        "정리하기"
    } else {
        "끝내기"
    }
}

impl Jihwi {
    pub(crate) fn in_dialog(&self) -> bool {
        matches!(
            self.works.mode,
            Mode::Confirm(_) | Mode::Check { .. } | Mode::Guide(..) | Mode::Object(_)
        )
    }

    /// 승인 카드 안에 입력칸이 있는지
    pub(crate) fn field_in_ask(&self) -> bool {
        self.purpose() == Purpose::Answer && self.selected_ask().is_some()
    }

    /// 입력칸이 제자리가 아닌 창 안에 있는지. 한 화면에 한 번만 그려야 한다.
    pub(crate) fn field_lifted(&self) -> bool {
        self.palette.is_some()
            || self.in_dialog()
            || self.in_inbox()
            || self.field_in_ask()
            || self.field_in_flow()
    }

    /// 창 안의 입력칸
    pub(crate) fn lifted_field(&self, theme: Theme) -> gpui::Div {
        self.field_box(theme.accent, theme)
    }

    pub(crate) fn field_box(&self, line: u32, theme: Theme) -> gpui::Div {
        div()
            .w_full()
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(color(line))
            .bg(color(theme.background))
            .text_size(px(13.0))
            .line_height(px(20.0))
            .min_h(px(34.0))
            // 명령 창이 떠 있으면 입력칸은 그 안에 있다.
            .when(self.palette.is_none(), |el| el.child(self.input.clone()))
    }

    /// 허용과 거부. 되돌리기 어려운 명령이면 낱말을 적는 칸이 함께 나온다.
    pub(crate) fn render_answer(&self, theme: Theme) -> gpui::Div {
        let ask = self.selected_ask();
        let risk = ask.and_then(|ask| ask.risk.clone());
        let leak = self.selected().zip(ask);
        let leak = leak.and_then(|(node, ask)| self.leak_note(node, ask));
        let ready = risk
            .as_ref()
            .is_none_or(|word| self.query.trim().eq_ignore_ascii_case(word));
        div()
            .pt(px(6.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .when_some(leak, |el, leak| {
                let ink = color(theme.danger);
                el.child(div().text_size(px(13.0)).text_color(ink).child(leak))
            })
            .map(|el| match &risk {
                Some(word) => el
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            .child(format!(
                                "되돌리기 어려운 명령입니다. 허용하려면 아래에 ‘{word}’ 입력"
                            )),
                    )
                    .child(self.lifted_field(theme)),
                // 키를 받는 곳이라 보이지 않아도 그린다.
                None => el.child(div().h(px(0.0)).overflow_hidden().child(self.input.clone())),
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(press("거부", Look::Plain, true, theme, || Box::new(Deny)))
                    .child(press("허용", Look::Main, ready, theme, || {
                        Box::new(Approve)
                    })),
            )
    }

    pub(crate) fn render_dialog(
        &self,
        theme: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.palette.is_some() {
            return None;
        }
        let open: ActionOf = || Box::new(Open);
        let mut note = None;
        let mut diff = None;
        let (role, title, lines, field, buttons) = match &self.works.mode {
            Mode::Confirm(confirm) => {
                note.clone_from(&confirm.note);
                diff = confirm.diff.clone();
                let ready = confirm.word.is_none_or(|word| self.query.trim() == word);
                let look = match confirm.word {
                    Some(_) => Look::Danger,
                    None => Look::Main,
                };
                let mut buttons = Vec::new();
                if let Some(label) = self.other_scope() {
                    let switch: ActionOf = || Box::new(NextAttention);
                    buttons.push(press(label, Look::Plain, true, theme, switch));
                }
                if !self.empty_clean() {
                    buttons.push(press(go(confirm), look, ready, theme, open));
                }
                let field = confirm
                    .word
                    .map(|word| format!("진행하려면 ‘{word}’라고 적으세요."));
                let lines = confirm.detail.clone();
                (Role::AlertDialog, confirm.title.clone(), lines, field, buttons)
            }
            Mode::Check { cwd, .. } => (
                Role::Dialog,
                "이 명령이 성공하면 완료로 봅니다".to_owned(),
                vec![
                    "앱이 직접 실행합니다. 응답이 끝날 때마다 다시 확인하고, 비우면 확인을 없앱니다."
                        .into(),
                    shorten(&cwd.display().to_string()),
                ],
                Some("완료를 확인할 명령".to_owned()),
                vec![press("확인하기", Look::Main, true, theme, open)],
            ),
            Mode::Guide(folder, _) => (
                Role::Dialog,
                "QA하는 쪽에 알려 줄 것".to_owned(),
                vec![
                    "이 폴더의 QA마다 함께 보냅니다. 비밀번호는 적지 마세요.".into(),
                    folder.clone(),
                ],
                Some("실행 방법, 열 주소, 꼭 볼 화면".to_owned()),
                vec![press("저장", Look::Main, true, theme, open)],
            ),
            Mode::Object(_) => (
                Role::Dialog,
                "다시 고치게 할까요?".to_owned(),
                vec!["검토가 한 말을 붙여 고친 단계를 다시 하고, 끝나면 다시 검토합니다.".into()],
                Some("덧붙일 말 (없으면 비워 두세요)".to_owned()),
                vec![press("다시 고치기", Look::Main, true, theme, open)],
            ),
            _ => return None,
        };
        let muted = color(theme.muted);
        let width = if diff.is_some() { 680.0 } else { 520.0 };
        // 코드 diff 뷰어가 함께 보일 때는 note 끝에 붙은 중복 `변경 파일:` 요약은 숨긴다.
        let note = note.and_then(|text| {
            if diff.is_none() {
                return Some(text);
            }
            let trimmed = text
                .split("\n\n변경 파일:\n")
                .next()
                .unwrap_or(&text)
                .trim();
            if trimmed.is_empty() || trimmed.starts_with("변경 파일:\n") {
                None
            } else {
                Some(trimmed.to_owned())
            }
        });
        let panel = popup("dialog", "확인", width, theme)
            .debug_selector(|| "dialog".into())
            .role(role)
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(16.0))
                    .line_height(px(24.0))
                    .font_weight(FontWeight::MEDIUM)
                    .line_clamp(2)
                    .child(title),
            )
            .child(
                div()
                    .id("dialog-lines")
                    .max_h(px(240.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .line_height(px(20.0))
                    .text_color(muted)
                    .children(lines),
            )
            .children(note.map(|text| {
                let tall = text.lines().count() > 8;
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("dialog-note")
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(color(theme.border))
                            .bg(color(theme.background))
                            .max_h(px(180.0))
                            .overflow_y_scroll()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .child(div().pb(px(6.0)).child(text)),
                    )
                    .when(tall, |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(muted)
                                .text_right()
                                .child("스크롤해 전체 보기"),
                        )
                    })
            }))
            .children(diff.as_ref().map(|bundle| {
                crate::diff::render_bundle(
                    "dialog-diff",
                    bundle,
                    &self.diff.collapsed,
                    240.0,
                    theme,
                    cx,
                )
            }))
            .map(|el| match field {
                Some(name) => el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(div().text_size(px(12.0)).child(name))
                        .child(self.lifted_field(theme)),
                ),
                // 키를 받는 곳이라 보이지 않아도 그린다.
                None => el.child(
                    div()
                        .absolute()
                        .h(px(0.0))
                        .overflow_hidden()
                        .child(self.input.clone()),
                ),
            })
            .children(self.works.warning.clone().map(|text| {
                div()
                    .text_size(px(12.0))
                    .text_color(color(text.ink(theme)))
                    .child(text.to_string())
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(press("취소", Look::Plain, true, theme, || {
                        Box::new(Dismiss)
                    }))
                    .children(buttons),
            );
        Some(
            div()
                .id("dialog-behind")
                .absolute()
                .inset_0()
                .occlude()
                .bg(gpui::black().opacity(0.4))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.dismiss(&Dismiss, window, cx)),
                )
                .px(px(24.0))
                .pb(px(60.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(panel)
                .with_animation(
                    "dialog-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }
}
