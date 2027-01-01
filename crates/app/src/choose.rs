//! 에이전트가 선택지와 함께 물은 것에 답하기. 승인 화면과 세션의 대화가 같은 것을 그린다.

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use jihwi_core::session::{Question, Wants};

use crate::{
    alert::Alert,
    dialog::{Look, press},
    inbox::Wait,
    theme::{Theme, color},
    view::Jihwi,
    work::{Purpose, ask_key},
};

/// 답하는 중인 물음
#[derive(Default)]
pub(crate) struct Choosing {
    key: String,
    picks: Vec<Vec<usize>>,
    /// 직접 적은 답. 하나만 고르는 물음에서는 이것이 답이 된다.
    typed: Vec<String>,
    /// 보고 있는 물음과 그 안의 줄. 마지막 줄은 직접 적는 칸이다.
    at: usize,
    row: usize,
}

impl Choosing {
    fn new(key: String, count: usize) -> Self {
        Self {
            key,
            picks: vec![Vec::new(); count],
            typed: vec![String::new(); count],
            ..Self::default()
        }
    }

    /// 물음마다의 답. 답하지 않은 것은 비어 있다.
    fn answers(&self, questions: &[Question]) -> Vec<Vec<String>> {
        let each = questions.iter().enumerate().map(|(q, question)| {
            let typed = Some(self.typed[q].trim().to_owned()).filter(|t| !t.is_empty());
            let picks = self.picks[q]
                .iter()
                .filter_map(|&o| question.options.get(o));
            let picks = picks.map(|o| o.label.clone());
            match typed {
                Some(typed) if !question.many => vec![typed],
                typed => picks.chain(typed).collect(),
            }
        });
        each.collect()
    }
}

/// 답할 물음과 그것을 물은 세션
struct Asked {
    session: usize,
    id: String,
    questions: Vec<Question>,
}

impl Jihwi {
    /// 지금 화면에서 키로 답할 수 있는 물음
    fn asked(&self) -> Option<Asked> {
        if self.palette.is_some() || self.menu.is_some() {
            return None;
        }
        let (work, id) = if self.in_inbox() {
            let Wait::Ask(address, id) = self.picked_wait()? else {
                return None;
            };
            let mut works = self.works.list.iter();
            (works.find(|w| w.record.address == address)?, id)
        } else if self.purpose() == Purpose::Answer {
            let work = self.selected_work()?;
            (work, work.record.asks.front()?.id.clone())
        } else {
            return None;
        };
        let ask = work.record.asks.iter().find(|a| a.id == id)?;
        let Wants::Choose(questions) = &ask.wants else {
            return None;
        };
        Some(Asked {
            session: work.key,
            id,
            questions: questions.clone(),
        })
    }

    pub(crate) fn choosing(&self) -> bool {
        self.asked().is_some()
    }

    /// 새 물음이 보이면 고르던 것을 비운다. 화면을 그릴 때마다 부른다.
    pub(crate) fn note_choice(&mut self) {
        let Some(asked) = self.asked() else {
            return;
        };
        let key = ask_key(&(asked.session, asked.id));
        if self.choice.key != key {
            self.choice = Choosing::new(key, asked.questions.len());
        }
    }

    /// 글을 적으면 지금 물음에 직접 적는 답이 된다.
    pub(crate) fn choice_typed(&mut self, text: &str) -> bool {
        let Some(asked) = self.asked() else {
            return false;
        };
        self.note_choice();
        let choice = &mut self.choice;
        let Some(typed) = choice.typed.get_mut(choice.at) else {
            return true;
        };
        if typed != text {
            text.clone_into(typed);
            if !text.is_empty() {
                choice.row = asked.questions[choice.at].options.len();
            }
        }
        true
    }

    fn look_at_choice(&mut self, at: usize, row: usize, window: &Window, cx: &mut Context<Self>) {
        let moved = self.choice.at != at;
        (self.choice.at, self.choice.row) = (at, row);
        if moved {
            let text = self.choice.typed[at].clone();
            self.input
                .update(cx, |input, cx| input.set_text(&text, window, cx));
        }
        cx.notify();
    }

    /// 위아래로 줄을 옮긴다. 물음의 끝을 넘으면 false를 돌려준다.
    pub(crate) fn step_choice(
        &mut self,
        down: isize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(asked) = self.asked() else {
            return false;
        };
        self.note_choice();
        let (at, row) = (self.choice.at, self.choice.row);
        let last = |q: usize| asked.questions[q].options.len();
        let next = match down > 0 {
            true if row < last(at) => (at, row + 1),
            true if at + 1 < asked.questions.len() => (at + 1, 0),
            false if row > 0 => (at, row - 1),
            false if at > 0 => (at - 1, last(at - 1)),
            _ => return false,
        };
        self.look_at_choice(next.0, next.1, window, cx);
        true
    }

    /// `↩`. 고른 줄을 정하고 다음 물음으로 간다. 직접 적은 글로 모두 답했으면 보낸다.
    pub(crate) fn enter_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asked) = self.asked() else {
            return;
        };
        self.note_choice();
        let (at, row) = (self.choice.at, self.choice.row);
        if row < asked.questions[at].options.len() {
            self.pick_option(at, row, window, cx);
            return;
        }
        if self.choice.typed[at].trim().is_empty() {
            return;
        }
        if at + 1 < asked.questions.len() {
            self.look_at_choice(at + 1, 0, window, cx);
        } else {
            self.approve(&crate::command::Approve, window, cx);
        }
    }

    fn pick_option(&mut self, at: usize, row: usize, window: &Window, cx: &mut Context<Self>) {
        let Some(asked) = self.asked() else {
            return;
        };
        self.note_choice();
        self.look_at_choice(at, row, window, cx);
        let question = &asked.questions[at];
        let picks = &mut self.choice.picks[at];
        let had = picks.iter().position(|&o| o == row);
        match had {
            Some(found) if question.many => {
                picks.remove(found);
            }
            Some(_) => {}
            None if question.many => {
                picks.push(row);
                picks.sort_unstable();
            }
            None => *picks = vec![row],
        }
        if question.many {
            return;
        }
        // 하나만 고르는 물음이라 적던 글 대신 고른 것이 답이 된다.
        if !self.choice.typed[at].is_empty() {
            self.choice.typed[at].clear();
            self.clear_input(window, cx);
        }
        if at + 1 < asked.questions.len() {
            self.look_at_choice(at + 1, 0, window, cx);
        }
    }

    /// 모두 답했으면 보낸다. 빠진 것이 있으면 그 물음으로 간다.
    pub(crate) fn send_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(asked) = self.asked() else {
            return false;
        };
        self.note_choice();
        let answers = self.choice.answers(&asked.questions);
        if let Some(missing) = answers.iter().position(Vec::is_empty) {
            self.look_at_choice(missing, 0, window, cx);
            let text = match answers.len() {
                1 => "답을 고르거나 직접 적으세요".to_owned(),
                _ => format!("{}번째 물음에 아직 답하지 않음", missing + 1),
            };
            self.works.warning = Some(Alert::info(text));
            return false;
        }
        let Some(work) = self.works.by_key_mut(asked.session) else {
            return false;
        };
        work.agent.reply(&asked.id, &answers);
        work.record.replied(&asked.id, &answers);
        self.choice = Choosing::default();
        self.clear_input(window, cx);
        true
    }

    /// 선택지나 직접 적는 칸을 누름
    fn press_choice(
        &mut self,
        wait: Option<&Wait>,
        q: usize,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(wait) = wait {
            self.pick_wait(wait, window, cx);
        }
        let Some(asked) = self.asked() else {
            return;
        };
        self.note_choice();
        match row {
            Some(row) => self.pick_option(q, row, window, cx),
            None => self.look_at_choice(q, asked.questions[q].options.len(), window, cx),
        }
    }

    /// 물음과 선택지. `wait`가 있으면 승인 화면의 카드라 누를 때 그 카드부터 고른다.
    pub(crate) fn render_choice(
        &self,
        questions: &[Question],
        on: bool,
        wait: Option<(usize, Wait)>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = color(theme.muted);
        let card = wait.as_ref().map_or(0, |(at, _)| *at);
        let wait = wait.map(|(_, wait)| wait);
        let view = cx.weak_entity();
        let pick = |q: usize, row: Option<usize>| {
            let (wait, view) = (wait.clone(), view.clone());
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                cx.stop_propagation();
                view.update(cx, |this, cx| {
                    this.press_choice(wait.as_ref(), q, row, window, cx);
                })
                .ok();
            }
        };
        // 다른 카드의 물음에는 아직 고른 것이 없다.
        let fresh = Choosing::new(String::new(), questions.len());
        let known = on && self.choice.picks.len() == questions.len();
        let choice = if known { &self.choice } else { &fresh };
        let blocks = questions.iter().enumerate().map(|(q, question)| {
            let typed = choice.typed[q].trim();
            let options = question.options.iter().enumerate().map(|(o, option)| {
                let picked = choice.picks[q].contains(&o) && (question.many || typed.is_empty());
                let focus = on && choice.at == q && choice.row == o;
                let role = match question.many {
                    true => Role::CheckBox,
                    false => Role::RadioButton,
                };
                div()
                    .id(SharedString::from(format!("pick-{card}-{q}-{o}")))
                    .debug_selector(move || format!("pick-{card}-{q}-{o}"))
                    .role(role)
                    .aria_label(SharedString::from(option.label.clone()))
                    .aria_selected(picked)
                    .px(px(12.0))
                    .py(px(8.0))
                    .flex()
                    .gap(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(match (focus, picked) {
                        (true, _) => theme.accent,
                        (_, true) => theme.line,
                        _ => theme.border,
                    }))
                    .when(picked, |el| el.bg(color(theme.selection)))
                    .cursor_pointer()
                    .hover(|el| el.bg(color(theme.selection)))
                    .on_click(pick(q, Some(o)))
                    .child(mark(question.many, picked, theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(px(19.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(option.label.clone()),
                            )
                            .when(!option.about.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(muted)
                                        .child(option.about.clone()),
                                )
                            }),
                    )
            });
            let options: Vec<_> = options.collect();
            let here = on && choice.at == q;
            let own = match (here, typed.is_empty()) {
                // 글을 적는 칸은 하나뿐이라 보고 있는 물음에만 둔다.
                (true, _) => {
                    let line = match choice.row == question.options.len() {
                        true => theme.accent,
                        false => theme.border,
                    };
                    self.field_box(line, theme).into_any_element()
                }
                (false, empty) => div()
                    .id(SharedString::from(format!("own-{card}-{q}")))
                    .debug_selector(move || format!("own-{card}-{q}"))
                    .role(Role::Button)
                    .aria_label("직접 적기")
                    .px(px(10.0))
                    .py(px(6.0))
                    .min_h(px(34.0))
                    .text_size(px(13.0))
                    .line_height(px(20.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(theme.border))
                    .cursor_pointer()
                    .hover(|el| el.bg(color(theme.selection)))
                    .on_click(pick(q, None))
                    .when(empty, |el| el.text_color(muted).child("직접 적기"))
                    .when(!empty, |el| el.child(typed.to_owned()))
                    .into_any_element(),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .text_size(px(14.0))
                        .line_height(px(21.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::MEDIUM)
                                .child(question.text.clone()),
                        )
                        .when(question.many, |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .text_size(px(12.0))
                                    .text_color(muted)
                                    .child("여러 개 고를 수 있음"),
                            )
                        }),
                )
                .children(options)
                .child(own)
        });
        let blocks: Vec<_> = blocks.collect();
        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .children(blocks)
            .into_any_element()
    }

    /// 대화 안의 카드에 두는 단추
    pub(crate) fn render_choice_buttons(&self, theme: Theme) -> gpui::Div {
        let ready = self
            .asked()
            .is_some_and(|asked| self.choice_ready(&asked.questions));
        div()
            .pt(px(6.0))
            .flex()
            .justify_end()
            .gap(px(8.0))
            .child(press(SKIP, Look::Plain, true, theme, || {
                Box::new(crate::command::Deny)
            }))
            .child(press(SEND, Look::Main, ready, theme, || {
                Box::new(crate::command::Approve)
            }))
    }

    /// 승인 화면의 `답 보내기`를 밝게 그릴지
    pub(crate) fn choice_ready(&self, questions: &[Question]) -> bool {
        self.choice.picks.len() == questions.len()
            && self.choice.answers(questions).iter().all(|a| !a.is_empty())
    }
}

pub(crate) const SKIP: &str = "알아서 정하게 하기";
pub(crate) const SEND: &str = "답 보내기";

/// 하나만 고르면 동그라미, 여러 개면 네모
fn mark(many: bool, on: bool, theme: Theme) -> gpui::Div {
    let ink = match on {
        true => theme.accent,
        false => theme.muted,
    };
    div()
        .flex_none()
        .mt(px(2.0))
        .size(px(15.0))
        .rounded(px(if many { 4.0 } else { 7.5 }))
        .border_1()
        .border_color(color(ink))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |el| {
            let dot = div().bg(color(theme.accent));
            el.child(match many {
                true => dot.size(px(9.0)).rounded(px(2.0)),
                false => dot.size(px(7.0)).rounded(px(3.5)),
            })
        })
}
