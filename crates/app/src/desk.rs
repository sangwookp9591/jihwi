//! 봇 화면 안쪽의 두 쪽. 맡은 일의 장부와 기억.

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use jihwi_core::{errand::Status, memory};

use crate::{
    alert::Alert,
    crew::{line, words},
    theme::{Theme, color},
    view::{Jihwi, one_line},
};

/// 봇 화면에서 보고 있는 쪽
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Leaf {
    #[default]
    Setup,
    Errands,
    Memory,
}

#[derive(Debug, Clone)]
enum Do {
    See(i64),
    Settle(i64, Status),
    Recheck(i64),
    Forget(i64),
    Keep(String, memory::Status),
    Erase(String),
}

struct Entry {
    title: String,
    about: String,
    state: String,
    /// 사람이 봐야 하는지
    waits: bool,
    /// 앞의 것이 `↩`로 하는 일이다.
    acts: Vec<(&'static str, Do)>,
}

impl Jihwi {
    fn desk_entries(&self) -> Vec<Entry> {
        match self.crew.leaf {
            Leaf::Setup => Vec::new(),
            Leaf::Errands => self.errand_entries(),
            Leaf::Memory => self.memory_entries(),
        }
    }

    fn errand_entries(&self) -> Vec<Entry> {
        let bot = self.crew_bot();
        let list = self.errands.list.iter();
        let mut list: Vec<_> = list.filter(|e| Some(&e.bot) == bot.as_ref()).collect();
        // 사람을 기다리는 일이 위에 온다.
        list.sort_by_key(|e| (e.status != Status::Person, !e.status.open()));
        let entry = |e: &&jihwi_core::errand::Errand| {
            let (state, note) = self.errand_state(e);
            let owner = e.owner.as_deref().and_then(|a| self.node(a));
            let see = owner.map(|_| ("세션 보기", Do::See(e.id)));
            let to = |name, status| (name, Do::Settle(e.id, status));
            let rest = match e.status {
                Status::Ready | Status::Running => vec![to("그만두기", Status::Dropped)],
                Status::Person => vec![
                    ("다시 확인", Do::Recheck(e.id)),
                    to("다시 맡기기", Status::Ready),
                    to("끝난 것으로 하기", Status::Done),
                    to("그만두기", Status::Dropped),
                ],
                Status::Done => vec![("기록 지우기", Do::Forget(e.id))],
                Status::Dropped => vec![
                    to("다시 맡기기", Status::Ready),
                    ("기록 지우기", Do::Forget(e.id)),
                ],
            };
            let folder = e.folder.file_name().unwrap_or_default().to_string_lossy();
            let about = match note.trim() {
                "" => folder.into_owned(),
                note => format!("{folder}\n{note}"),
            };
            Entry {
                title: one_line(e.title()),
                about,
                state,
                waits: e.status == Status::Person,
                acts: see.into_iter().chain(rest).collect(),
            }
        };
        list.iter().map(entry).collect()
    }

    /// 이 봇의 기억. 확인할 것, 쓰는 것, 버린 것 차례
    pub(crate) fn memories_of(&self, bot: &str) -> Vec<memory::Memory> {
        let read = self.flows.library().and_then(|l| l.memories(bot));
        let mut list = read.unwrap_or_default();
        list.sort_by_key(|m| m.status);
        list
    }

    fn memory_entries(&self) -> Vec<Entry> {
        use memory::Status::{Active, Archived, Candidate};
        let Some(bot) = self.crew_bot() else {
            return Vec::new();
        };
        let now = jiff::Timestamp::now().as_second();
        let entry = |m: memory::Memory| {
            let keep = |name, status| (name, Do::Keep(m.text.clone(), status));
            let stale = m.status == Active && m.stale(now);
            let (state, acts) = match m.status {
                Candidate => (
                    "확인할 것",
                    vec![keep("쓰기", Active), keep("버리기", Archived)],
                ),
                Active => (
                    if stale {
                        "확인한 지 오래됨"
                    } else {
                        "쓰는 중"
                    },
                    vec![keep("아직 맞음", Active), keep("버리기", Archived)],
                ),
                Archived => (
                    "버림",
                    vec![
                        keep("다시 쓰기", Active),
                        ("지우기", Do::Erase(m.text.clone())),
                    ],
                ),
            };
            Entry {
                title: m.text.clone(),
                about: m.source,
                state: state.into(),
                waits: m.status == Candidate || stale,
                acts,
            }
        };
        self.memories_of(&bot).into_iter().map(entry).collect()
    }

    pub(crate) fn open_desk(&mut self, leaf: Leaf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keep_field(window, cx) {
            return;
        }
        self.crew.leaf = leaf;
        self.crew.item = 0;
        self.crew.act = 0;
        self.crew.scroll = Default::default();
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn step_desk(&mut self, down: isize, right: isize) -> usize {
        let entries = self.desk_entries();
        let last = entries.len().saturating_sub(1);
        if down != 0 {
            self.crew.item = self.crew.item.saturating_add_signed(down).min(last);
            self.crew.act = 0;
        }
        let acts = entries.get(self.crew.item).map_or(0, |e| e.acts.len());
        let act = self.crew.act.saturating_add_signed(right);
        self.crew.act = act.min(acts.saturating_sub(1));
        self.crew.item
    }

    pub(crate) fn press_desk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.do_desk(self.crew.item, self.crew.act, window, cx);
    }

    /// `⌘⌫`. 기억은 지우고, 도는 일은 그만두고, 끝난 일은 기록을 지운다.
    pub(crate) fn delete_desk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.desk_entries();
        let Some(entry) = entries.get(self.crew.item) else {
            return;
        };
        let last = entry.acts.len().saturating_sub(1);
        self.do_desk(self.crew.item, last, window, cx);
    }

    fn do_desk(&mut self, item: usize, act: usize, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.desk_entries();
        let act = entries.get(item).and_then(|e| e.acts.get(act));
        let (Some((_, act)), Some(bot)) = (act.cloned(), self.crew_bot()) else {
            return;
        };
        self.works.warning = None;
        let mut memory = |edit: &dyn Fn(&jihwi_core::workflow::Library) -> anyhow::Result<()>| {
            if let Err(e) = self.flows.library().and_then(edit) {
                self.works.warning = Some(Alert::failed(format!("{e:#}")));
            }
        };
        match act {
            Do::See(id) => return self.see_errand(id, window, cx),
            Do::Recheck(id) => self.recheck_errand(id, cx),
            Do::Settle(id, to) => self.settle_errand(id, to, cx),
            Do::Forget(id) => self.forget_errand(id),
            Do::Keep(text, to) => memory(&|l| l.settle_memory(&bot, &text, to)),
            Do::Erase(text) => memory(&|l| l.erase_memory(&bot, &text)),
        }
        self.crew.act = 0;
        self.crew.item = item;
        self.step_desk(0, 0);
        let last = self.desk_entries().len().saturating_sub(1);
        self.crew.item = item.min(last);
        cx.notify();
    }

    /// 사람이 직접 알려 주는 기억
    pub(crate) fn teach_bot(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bot) = self.crew_bot() else {
            return;
        };
        match self.flows.library().and_then(|l| l.teach(&bot, text)) {
            Ok(()) => {
                self.works.warning = None;
                self.clear_input(window, cx);
            }
            Err(e) => self.works.warning = Some(Alert::failed(format!("{e:#}"))),
        }
        cx.notify();
    }

    pub(crate) fn desk_about(&self, bot: &str) -> String {
        match self.crew.leaf {
            Leaf::Setup => String::new(),
            Leaf::Errands => format!(
                "앱이 확인 명령을 실행하고 다른 모델이 완료 기준을 확인해야 끝냅니다.\n{}",
                self.errand_tally(bot)
            ),
            Leaf::Memory => {
                "봇이 남긴 것은 쓰기를 눌러야 다음 일에 씁니다. 버린 것은 다시 제안하지 않습니다."
                    .into()
            }
        }
    }

    pub(crate) fn render_desk(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let entries = self.desk_entries();
        if entries.is_empty() {
            let text = match self.crew.leaf {
                Leaf::Memory => "아직 없습니다. 알려 줄 것이 있으면 위에 적으세요.",
                _ => "아직 없습니다. 시킬 일을 위에 적거나 일정을 켜세요.",
            };
            return vec![
                div()
                    .px(px(18.0))
                    .py(px(16.0))
                    .text_color(color(theme.muted))
                    .child(text)
                    .into_any_element(),
            ];
        }
        let end = entries.len();
        let entries = entries.into_iter().enumerate();
        entries
            .map(|(i, entry)| {
                let on = self.crew.item == i;
                let label = format!("{} {}", entry.title, entry.state);
                let acts = entry.acts.iter().enumerate().map(|(j, (name, _))| {
                    let name = *name;
                    div()
                        .id(SharedString::from(format!("desk-{i}-{j}")))
                        .debug_selector(move || format!("desk-{i}-{name}"))
                        .role(Role::Button)
                        .aria_label(name)
                        .px(px(9.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(color(match on && self.crew.act == j {
                            true => theme.accent,
                            false => theme.border,
                        }))
                        .text_size(px(12.0))
                        .cursor_pointer()
                        .hover(|el| el.bg(color(theme.selection)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.do_desk(i, j, window, cx);
                        }))
                        .child(name)
                });
                line(i, end, on, label, theme)
                    // 단추로 두면 화면 낭독기가 안의 단추를 읽지 못한다.
                    .role(Role::ListItem)
                    .items_start()
                    .debug_selector(move || format!("desk-{i}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.crew.item = i;
                        this.crew.act = 0;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(words(entry.title, entry.about, theme))
                            .child(div().flex().flex_wrap().gap(px(6.0)).children(acts)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(color(match entry.waits {
                                true => theme.attention,
                                false => theme.muted,
                            }))
                            .child(entry.state),
                    )
                    .into_any_element()
            })
            .collect()
    }

    pub(crate) fn render_desk_head(
        &self,
        name: &str,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let title = match self.crew.leaf {
            Leaf::Memory => "기억",
            _ => "맡은 일",
        };
        div()
            .mt(px(14.0))
            .flex()
            .gap(px(8.0))
            .child(
                div()
                    .id("desk-back")
                    .debug_selector(|| "desk-back".into())
                    .role(Role::Button)
                    .aria_label("봇 설정으로")
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_color(color(theme.muted))
                    .hover(|el| el.bg(color(theme.selection)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_desk(Leaf::Setup, window, cx);
                    }))
                    .child(format!("‹ {name}")),
            )
            .child(div().font_weight(FontWeight::MEDIUM).child(title))
    }
}
