//! 봇 화면 안쪽의 세 쪽. 맡은 일의 장부, 기억, 활동.

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use jihwi_core::{deed::Part, errand::Status, memory, workflow::Bot};

use crate::{
    alert::Alert,
    crew::{line, words},
    inbox::{ErrandAct, errand_acts},
    theme::{Theme, color},
    trace::{PARTS, clock, part_name},
    view::{Jihwi, one_line},
};

/// 활동에서 한 번에 보일 줄의 수
const DEEDS: usize = 100;

/// 봇 화면에서 보고 있는 쪽
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Leaf {
    #[default]
    Errands,
    Memory,
    Activity,
    Setup,
}

#[derive(Debug, Clone)]
enum Do {
    See(i64),
    Settle(i64, Status),
    Recheck(i64),
    Forget(i64),
    Keep(String, memory::Status),
    Erase(String),
    /// 활동의 상대 세션을 연다.
    Go(String),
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
            Leaf::Activity => self.deed_entries(),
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
            let acts = match e.status {
                Status::Ready | Status::Running => see
                    .into_iter()
                    .chain([to("그만두기", Status::Dropped)])
                    .collect(),
                Status::Person => errand_acts(owner.is_some())
                    .into_iter()
                    .map(|(name, act)| match act {
                        ErrandAct::See => (name, Do::See(e.id)),
                        ErrandAct::Recheck => (name, Do::Recheck(e.id)),
                        ErrandAct::Settle(status) => to(name, status),
                    })
                    .collect(),
                Status::Done => see
                    .into_iter()
                    .chain([("기록 지우기", Do::Forget(e.id))])
                    .collect(),
                Status::Dropped => vec![
                    ("기록 지우기", Do::Forget(e.id)),
                    to("처음부터 다시 시키기", Status::Ready),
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
                acts,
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
                    "승인을 기다림",
                    vec![keep("기억하지 않기", Archived), keep("기억하기", Active)],
                ),
                Active => (
                    if stale {
                        "오래된 기억. 지금도 맞나요?"
                    } else {
                        "기억하는 중"
                    },
                    match stale {
                        true => vec![
                            keep("그만 기억하기", Archived),
                            keep("네, 계속 기억", Active),
                        ],
                        false => vec![keep("그만 기억하기", Archived)],
                    },
                ),
                Archived => (
                    "기억하지 않음",
                    vec![
                        ("목록에서 지우기", Do::Erase(m.text.clone())),
                        keep("다시 기억하기", Active),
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

    fn deed_entries(&self) -> Vec<Entry> {
        let Some(bot) = self.crew_bot() else {
            return Vec::new();
        };
        let shown = self.deeds_of(&bot, self.crew.part).take(DEEDS).enumerate();
        let entry = |(i, deed): (usize, &jihwi_core::deed::Entry)| {
            let detail = deed.detail.trim();
            Entry {
                title: format!("{}: {}", deed.deed.name(), deed.about),
                // 고른 줄만 모두 펼친다.
                about: match i == self.crew.item {
                    true => detail.to_owned(),
                    false => one_line(detail),
                },
                state: clock(deed.at),
                waits: false,
                acts: match self.node(&deed.target) {
                    Some(_) if i == self.crew.item => {
                        vec![("세션 보기", Do::Go(deed.target.clone()))]
                    }
                    _ => Vec::new(),
                },
            }
        };
        shown.map(entry).collect()
    }

    /// 활동에서 추려 볼 것을 바꾼다.
    fn pick_part(&mut self, part: Option<Part>, cx: &mut Context<Self>) {
        self.crew.part = part;
        self.crew.item = 0;
        self.reset_desk_act();
        cx.notify();
    }

    /// 오늘의 수와 추려 보는 단추
    pub(crate) fn render_parts(
        &self,
        bot: &str,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let chips = PARTS.map(|part| {
            let on = self.crew.part == part;
            let name = part_name(part);
            let count = self.deeds_of(bot, part).count();
            div()
                .id(name)
                .debug_selector(move || format!("part-{name}"))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{name} {count}개")))
                .aria_selected(on)
                .flex_none()
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(color(if on { theme.line } else { theme.border }))
                .when(on, |el| {
                    el.bg(color(theme.selection))
                        .font_weight(FontWeight::MEDIUM)
                })
                .text_size(px(12.0))
                .cursor_pointer()
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_part(part, cx)))
                .child(format!("{name} {count}"))
        });
        div()
            .mt(px(14.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(self.deeds_today(bot))
            .child(div().flex().flex_wrap().gap(px(6.0)).children(chips))
    }

    fn safe_act(entry: &Entry) -> usize {
        entry
            .acts
            .iter()
            .position(|(_, act)| {
                !matches!(
                    act,
                    Do::Settle(_, Status::Dropped)
                        | Do::Forget(_)
                        | Do::Keep(_, memory::Status::Archived)
                        | Do::Erase(_)
                )
            })
            .unwrap_or(0)
    }

    pub(crate) fn reset_desk_act(&mut self) {
        let entries = self.desk_entries();
        self.crew.act = entries.get(self.crew.item).map_or(0, Self::safe_act);
    }

    pub(crate) fn open_desk(&mut self, leaf: Leaf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keep_field(window, cx) {
            return;
        }
        self.crew.leaf = leaf;
        self.crew.item = 0;
        self.reset_desk_act();
        self.crew.scroll = Default::default();
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn step_desk(&mut self, down: isize, right: isize) -> usize {
        if right != 0 && self.crew.leaf == Leaf::Activity {
            let at = PARTS.iter().position(|p| *p == self.crew.part).unwrap_or(0);
            let to = at.saturating_add_signed(right).min(PARTS.len() - 1);
            self.crew.part = PARTS[to];
            self.crew.item = 0;
            self.reset_desk_act();
            return 0;
        }
        let entries = self.desk_entries();
        let last = entries.len().saturating_sub(1);
        if down != 0 {
            self.crew.item = self.crew.item.saturating_add_signed(down).min(last);
            self.crew.act = entries.get(self.crew.item).map_or(0, Self::safe_act);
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
        // 활동은 지난 일이라 지우지 않는다.
        if self.crew.leaf == Leaf::Activity {
            return;
        }
        let entries = self.desk_entries();
        let Some(entry) = entries.get(self.crew.item) else {
            return;
        };
        let target = entry
            .acts
            .iter()
            .position(|(_, act)| {
                matches!(
                    act,
                    Do::Settle(_, Status::Dropped)
                        | Do::Forget(_)
                        | Do::Keep(_, memory::Status::Archived)
                        | Do::Erase(_)
                )
            })
            .unwrap_or_else(|| entry.acts.len().saturating_sub(1));
        self.do_desk(self.crew.item, target, window, cx);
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
            Do::Go(address) => return self.show_session(&address, window, cx),
            Do::See(id) => return self.see_errand(id, window, cx),
            Do::Recheck(id) => self.recheck_errand(id, cx),
            Do::Settle(id, to) => self.settle_errand(id, to, cx),
            Do::Forget(id) => self.forget_errand(id),
            Do::Keep(text, to) => memory(&|l| l.settle_memory(&bot, &text, to)),
            Do::Erase(text) => memory(&|l| l.erase_memory(&bot, &text)),
        }
        self.read_candidates();
        let last = self.desk_entries().len().saturating_sub(1);
        self.crew.item = item.min(last);
        self.reset_desk_act();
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
                "봇이 끝냈다고 해도 앱과 다른 모델이 확인해야 끝난 것으로 봅니다.\n{}",
                self.errand_tally(bot)
            ),
            Leaf::Activity => "지난 30일의 활동입니다. 이 기록은 이 컴퓨터에만 남습니다.".into(),
            Leaf::Memory => {
                "봇이 일할 때마다 함께 읽는 메모입니다. 봇이 제안한 것은 허락해야 씁니다.".into()
            }
        }
    }

    pub(crate) fn render_desk(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let entries = self.desk_entries();
        if entries.is_empty() {
            let text = match self.crew.leaf {
                Leaf::Memory => {
                    "아직 기억하는 것이 없습니다. 늘 알아야 할 것을 위에 적거나, 봇이 일하며 제안하면 허락하세요."
                }
                Leaf::Activity if self.crew.part.is_some() => "이 종류의 활동이 없습니다.",
                Leaf::Activity => {
                    "아직 활동이 없습니다. 봇이 세션의 답을 보거나, 지시하거나, 맡은 일을 하면 여기에 차례로 적힙니다."
                }
                _ => {
                    "아직 맡긴 일이 없습니다. 위에 시킬 일을 적으세요. 세션을 돌보게 하거나 정해진 때에 일하게 하려면 설정에서 고르세요."
                }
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
                let default_act = Self::safe_act(&entry);
                line(i, end, on, label, theme)
                    // 단추로 두면 화면 낭독기가 안의 단추를 읽지 못한다.
                    .role(Role::ListItem)
                    .items_start()
                    .debug_selector(move || format!("desk-{i}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.crew.item = i;
                        this.crew.act = default_act;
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
                            .when(!entry.acts.is_empty(), |el| {
                                el.child(div().flex().flex_wrap().gap(px(6.0)).children(acts))
                            }),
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

    /// 봇 하나의 머리. 목록으로 돌아가는 단추, 이름과 상태, 세 쪽의 탭
    pub(crate) fn render_desk_head(
        &self,
        bot: &Bot,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (state, waits) = self.bot_state(&bot.id);
        let tabs = [
            (Leaf::Errands, "일"),
            (Leaf::Memory, "기억"),
            (Leaf::Activity, "활동"),
            (Leaf::Setup, "설정"),
        ];
        let tabs = tabs.map(|(leaf, name)| {
            let on = self.crew.leaf == leaf;
            let marked = match leaf {
                Leaf::Errands => {
                    let mut list = self.errands.list.iter();
                    list.any(|e| e.bot == bot.id && e.status == Status::Person)
                }
                Leaf::Memory => self.approvals.memories.iter().any(|(b, _)| *b == bot.id),
                Leaf::Setup | Leaf::Activity => false,
            };
            div()
                .id(name)
                .debug_selector(move || format!("bot-tab-{name}"))
                .role(Role::Tab)
                .aria_label(name)
                .aria_selected(on)
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(14.0))
                .py(px(5.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .map(|el| match on {
                    true => el
                        .bg(color(theme.selection))
                        .font_weight(FontWeight::MEDIUM),
                    false => el.text_color(color(theme.muted)),
                })
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_desk(leaf, window, cx);
                }))
                .child(name)
                .when(marked, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .size(px(6.0))
                            .rounded_full()
                            .bg(color(theme.attention)),
                    )
                })
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(self.render_crew_back(theme, cx))
            .child(
                div()
                    .mt(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(self.render_avatar(&bot.id, 40.0, theme))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(18.0))
                            .line_height(px(26.0))
                            .font_weight(FontWeight::MEDIUM)
                            .child(bot.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(color(match waits {
                                true => theme.attention,
                                false => theme.muted,
                            }))
                            .child(state),
                    ),
            )
            .child(div().mt(px(12.0)).flex().gap(px(4.0)).children(tabs))
    }

    pub(crate) fn render_crew_back(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div().flex().child(
            div()
                .id("desk-back")
                .debug_selector(|| "desk-back".into())
                .role(Role::Button)
                .aria_label("봇 목록으로")
                .px(px(6.0))
                .ml(px(-6.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_color(color(theme.muted))
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(|this, _, window, cx| this.show_roster(window, cx)))
                .child("‹ 봇 목록"),
        )
    }
}
