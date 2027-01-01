//! 누가 누구에게 몇 번 시키고 보고받았는지와 봇이 한 일을 화면에 보인다.

use std::collections::HashMap;

use gpui::{AnyElement, Context, FontWeight, Role, SharedString, div, prelude::*, px};
use jihwi_core::{
    deed::{self, Deed, Entry, Part},
    errand::{Errand, Status},
    graph::Node,
    model::ago,
    run::{Phase, Run},
    talk::{Talk, Talks},
};

use crate::{
    crew::last_said,
    crew_map::{bot_address, bot_id},
    theme::{Theme, color},
    view::{Jihwi, one_line},
};

/// 화면과 횟수에 쓰려고 읽어 두는 활동의 수
const KEPT: usize = 2_000;
/// 펼치지 않았을 때 보일 상대와, 펼쳤을 때 상대마다 보일 말의 수
const PAIRS: usize = 4;
const NOTES: usize = 6;

#[derive(Default)]
pub(crate) struct Traces {
    /// 새것부터
    pub deeds: Vec<Entry>,
    /// 봇의 주소마다, 그 봇이 세션과 주고받은 것
    talks: HashMap<String, Talks>,
    /// 소통의 내용까지 펼쳐 보는지
    pub open: bool,
}

/// 활동에서 추려 볼 것. 없으면 모두
pub(crate) const PARTS: [Option<Part>; 4] =
    [None, Some(Part::Talk), Some(Part::Work), Some(Part::Person)];

pub(crate) fn part_name(part: Option<Part>) -> &'static str {
    match part {
        None => "모두",
        Some(Part::Talk) => "주고받은 것",
        Some(Part::Work) => "한 일",
        Some(Part::Person) => "사람이 볼 것",
    }
}

pub(crate) fn counts(talk: &Talk) -> String {
    format!("명령 {} · 보고 {}", talk.orders, talk.reports)
}

/// 여러 상대와의 횟수를 더한다.
fn sum(talks: &[(String, Talk)]) -> Talk {
    let mut all = Talk::default();
    for (_, talk) in talks {
        all.orders += talk.orders;
        all.reports += talk.reports;
        all.counting |= talk.counting;
    }
    all
}

/// 오늘이면 시각만, 아니면 날짜까지
pub(crate) fn clock(second: i64) -> String {
    let zone = jiff::tz::TimeZone::system();
    let at = jiff::Timestamp::from_second(second).unwrap_or_default();
    let at = at.to_zoned(zone);
    let time = format!("{:02}:{:02}", at.hour(), at.minute());
    match at.date() == jiff::Zoned::now().date() {
        true => time,
        false => format!("{}월 {}일 {time}", at.month(), at.day()),
    }
}

/// 단계가 이 상태가 되면 그 봇이 한 일. 기다리거나 확인하는 중이면 없다.
fn step_deed(run: &Run, part: usize) -> Option<Deed> {
    match &run.parts[part].phase {
        Phase::Running => Some(Deed::Began),
        Phase::Passed | Phase::Unchecked | Phase::Accepted => Some(Deed::Finished),
        Phase::Doubtful(_) => Some(Deed::Asked),
        Phase::Failed(_) => Some(Deed::Failed),
        Phase::Stopped => Some(Deed::Stopped),
        _ => None,
    }
}

/// 단계마다 마지막으로 적은 일과 그때의 시도 횟수
pub(crate) type Steps = Vec<(Option<Deed>, u32)>;

pub(crate) fn steps_now(run: &Run) -> Steps {
    let parts = run.parts.iter().enumerate();
    parts
        .map(|(i, part)| (step_deed(run, i), part.attempts))
        .collect()
}

impl Jihwi {
    /// 봇이 한 일을 적는다.
    pub(crate) fn deed(&mut self, bot: &str, deed: Deed, target: &str, about: &str, detail: &str) {
        let Some(journal) = &self.runs.journal else {
            return;
        };
        let at = jiff::Timestamp::now().as_second();
        // 기록하지 못해도 하던 일은 이어 간다.
        let _ = journal.add_deed(at, bot, deed, target, &one_line(about), detail.trim());
        self.load_deeds();
    }

    pub(crate) fn load_deeds(&mut self) {
        let journal = self.runs.journal.as_ref();
        let read = journal.and_then(|j| j.deeds(KEPT).ok());
        self.traces.deeds = read.unwrap_or_default();
        self.traces.talks = HashMap::new();
        for entry in &self.traces.deeds {
            let home = bot_address(&entry.bot);
            if !self.traces.talks.contains_key(&home) {
                let talks = deed::talks(&entry.bot, &home, &self.traces.deeds);
                self.traces.talks.insert(home, talks);
            }
        }
    }

    pub(crate) fn move_deeds(&mut self, old: &str, new: &str) {
        if !self.traces.deeds.iter().any(|d| d.target == old) {
            return;
        }
        if let Some(journal) = &self.runs.journal {
            let _ = journal.move_deeds(old, new);
        }
        self.load_deeds();
    }

    pub(crate) fn forget_deeds(&mut self, bot: &str) {
        if let Some(journal) = &self.runs.journal {
            let _ = journal.forget_deeds(bot);
        }
        self.load_deeds();
    }

    /// 돌보는 세션의 답을 봇이 읽기 시작했다. 같은 답을 다시 보면 또 세지 않는다.
    pub(crate) fn heard_from(&mut self, bot: &str, address: &str) {
        let said = self.record(address).and_then(|r| last_said(&r.lines));
        let said = jihwi_core::run::clip(&said.unwrap_or_default(), 1_000);
        let mut before = self.traces.deeds.iter();
        let before = before.find(|d| d.bot == bot && d.target == address);
        if before.is_some_and(|d| d.deed == Deed::Heard) {
            return;
        }
        let mut heard = self.traces.deeds.iter();
        let heard = heard.find(|d| d.deed == Deed::Heard && d.bot == bot && d.target == address);
        if !said.is_empty() && heard.is_some_and(|d| d.detail == said.trim()) {
            return;
        }
        let about = self.session_name(address);
        self.deed(bot, Deed::Heard, address, &about, &said);
    }

    /// 장부가 바뀐 것을 보고 봇이 한 일을 적는다.
    pub(crate) fn errands_changed(&mut self, before: &[Errand]) {
        let newest = before.iter().map(|e| e.id).max().unwrap_or(0);
        let mut made = Vec::new();
        // 먼저 올린 일부터 적는다.
        for now in self.errands.list.iter().rev() {
            let old = before.iter().find(|e| e.id == now.id);
            if old.is_none() && now.id <= newest {
                continue;
            }
            let owner = |e: &Errand| {
                let owner = e.owner.clone().unwrap_or_default();
                Some(owner).filter(|o| !o.is_empty() && !o.starts_with(crate::errand::STARTING))
            };
            let at = owner(now).or_else(|| old.and_then(owner));
            let mut add = |deed, detail: &str| {
                let target = at.clone().unwrap_or_default();
                made.push((
                    now.bot.clone(),
                    deed,
                    target,
                    now.title().to_owned(),
                    detail.to_owned(),
                ));
            };
            if old.is_none() {
                add(Deed::Took, &now.goal);
            }
            let was = old.map(|e| e.status);
            let begun = old.filter(|e| e.status == Status::Running).and_then(owner);
            match now.status {
                Status::Running if owner(now).is_some() && begun.is_none() => {
                    add(Deed::Began, "");
                }
                Status::Running if old.is_some_and(|e| now.attempts > e.attempts) => {
                    if begun.is_some() {
                        add(Deed::Again, &now.note);
                    }
                }
                Status::Ready if was == Some(Status::Running) => add(Deed::Failed, &now.note),
                Status::Person if was != Some(Status::Person) => add(Deed::Asked, &now.note),
                Status::Done if was != Some(Status::Done) => add(Deed::Finished, &now.note),
                Status::Dropped if was != Some(Status::Dropped) => add(Deed::Stopped, &now.note),
                _ => {}
            }
        }
        for (bot, deed, target, about, detail) in made {
            self.deed(&bot, deed, &target, &about, &detail);
        }
    }

    /// 워크플로우의 단계를 맡은 봇이 한 일을 적는다.
    pub(crate) fn steps_changed(&mut self, run: &Run, seen: &mut Steps) {
        let name = run.origin.as_ref().map_or("", |o| o.name.as_str());
        for (i, part) in run.parts.iter().enumerate() {
            let (Some(step), Some(now)) = (run.plan.steps.get(i), step_deed(run, i)) else {
                continue;
            };
            let Some(last) = seen.get_mut(i) else {
                continue;
            };
            let again = now == Deed::Began && part.attempts > last.1 && last.1 > 0;
            if last.0 == Some(now) && !again {
                continue;
            }
            *last = (Some(now), part.attempts);
            let Some(bot) = step.flow.bot.clone() else {
                continue;
            };
            let mut works = self.works.list.iter();
            let held = works.find(|w| {
                let seat = w.seat.as_ref();
                seat.is_some_and(|s| s.run == run.id && Some(s.seat) == part.seat)
            });
            let target = held.map(|w| w.record.address.clone()).unwrap_or_default();
            let detail = match &part.phase {
                Phase::Doubtful(why) | Phase::Failed(why) => why.clone(),
                Phase::Passed | Phase::Unchecked | Phase::Accepted => {
                    jihwi_core::run::clip(&part.result, 1_000)
                }
                _ => String::new(),
            };
            let deed = if again { Deed::Again } else { now };
            let about = match name {
                "" => step.title.clone(),
                name => format!("{name}: {}", step.title),
            };
            self.deed(&bot, deed, &target, &about, &detail);
        }
    }

    /// 이 세션이나 봇이 시킨 상대와 그 소통. 요즘 주고받은 것부터
    pub(crate) fn talks_of(&self, address: &str) -> Vec<(String, Talk)> {
        let under = self.talks.iter().filter(|(_, t)| t.parent == address);
        let bot = self.traces.talks.get(address).into_iter().flatten();
        let mut list: Vec<_> = under
            .chain(bot)
            .map(|(a, t)| (a.clone(), t.clone()))
            .collect();
        list.sort_by(|a, b| b.1.last_at.cmp(&a.1.last_at).then(a.0.cmp(&b.0)));
        list
    }

    /// 이 세션에 시킨 쪽과 그 소통
    fn talk_above(&self, address: &str) -> Option<&Talk> {
        let bots = self.traces.talks.values().filter_map(|t| t.get(address));
        self.talks
            .get(address)
            .or_else(|| bots.max_by(|a, b| a.last_at.cmp(&b.last_at)))
    }

    /// 지도의 카드에 적을 짧은 글과 화면 낭독기가 읽을 글
    pub(crate) fn talk_badge(&self, address: &str) -> Option<(String, String)> {
        let under = self.talks_of(address);
        if !under.is_empty() {
            let all = sum(&under);
            return Some((
                format!("시킴 {} · 보고 {}", all.orders, all.reports),
                format!(
                    "하위 세션 {}개에 명령 {}번, 보고 {}번 받음",
                    under.len(),
                    all.orders,
                    all.reports
                ),
            ));
        }
        let talk = self.talk_above(address)?;
        Some((
            counts(talk),
            format!("명령 {}번 받음, 보고 {}번 함", talk.orders, talk.reports),
        ))
    }

    pub(crate) fn toggle_talk(&mut self, cx: &mut Context<Self>) {
        self.traces.open = !self.traces.open;
        cx.notify();
    }

    pub fn open_talk(&mut self, cx: &mut Context<Self>) {
        self.traces.open = true;
        cx.notify();
    }

    fn talk_name(&self, address: &str, talk: &Talk) -> String {
        let bot = bot_id(address)
            .and_then(|id| self.worker(id))
            .map(|b| b.name);
        let node = self.node(address).map(|n| one_line(&n.label));
        bot.or(node)
            .or_else(|| talk.name.as_deref().map(one_line))
            .unwrap_or_else(|| "하위 세션".into())
    }

    /// 세션 상세와 채팅 머리의 `소통`
    pub(crate) fn render_talks(
        &self,
        node: &Node,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let under = self.talks_of(&node.address);
        let above = self.talk_above(&node.address);
        if under.is_empty() && above.is_none() {
            return None;
        }
        let open = self.traces.open;
        let muted = color(theme.muted);
        let all = sum(&under);
        let head = match under.len() {
            0 => "시킨 쪽과 주고받은 것".to_owned(),
            count => format!(
                "하위 세션 {count}개 · 명령 {}번 · 보고 {}번",
                all.orders, all.reports
            ),
        };
        let hidden = match open {
            true => 0,
            false => under.len().saturating_sub(PAIRS),
        };
        let shown = under.len() - hidden;
        let up = above.map(|talk| (talk.parent.clone(), talk.clone(), true));
        let down = under.into_iter().take(shown).map(|(a, t)| (a, t, false));
        let rows = up
            .into_iter()
            .chain(down)
            .enumerate()
            .map(|(i, (address, talk, up))| {
                let name = self.talk_name(
                    &address,
                    &Talk {
                        // 시킨 쪽의 이름은 하위 세션의 이름이 아니다.
                        name: talk.name.clone().filter(|_| !up),
                        ..Talk::default()
                    },
                );
                let name = match up {
                    true => format!("시킨 쪽: {name}"),
                    false => name,
                };
                let owed = !up && talk.orders > talk.reports && self.node(&address).is_some();
                let note = match (talk.counting, owed) {
                    (true, _) => "세는 중".to_owned(),
                    (_, true) => "보고를 기다림".to_owned(),
                    _ => talk.last_at.as_deref().and_then(ago).unwrap_or_default(),
                };
                let spoken = format!(
                    "{name}, 명령 {}번, 보고 {}번. {note}",
                    talk.orders, talk.reports
                );
                let notes = talk.notes.iter().rev().take(if open { NOTES } else { 0 });
                let notes = notes.map(|said| {
                    let at = said.at.as_deref().and_then(ago).unwrap_or_default();
                    let text = match said.text.trim() {
                        "" => "내용은 기록에 없음".to_owned(),
                        text => one_line(text),
                    };
                    div()
                        .flex()
                        .gap(px(8.0))
                        .pl(px(12.0))
                        .text_color(muted)
                        .child(
                            div()
                                .w(px(28.0))
                                .flex_none()
                                .text_color(color(theme.text))
                                .child(if said.order { "명령" } else { "보고" }),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(text))
                        .child(div().flex_none().child(at))
                });
                div()
                    .id(("talk", i))
                    .debug_selector(move || format!("talk-{i}"))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(spoken))
                    .child(
                        div()
                            .flex()
                            .gap(px(10.0))
                            .child(div().flex_1().min_w_0().truncate().child(name))
                            .child(div().flex_none().child(counts(&talk)))
                            .child(div().flex_none().text_color(muted).child(note)),
                    )
                    .children(notes)
            });
        let rows: Vec<_> = rows.collect();
        let toggle = if open {
            "내용 접기"
        } else {
            "내용 보기"
        };
        Some(
            div()
                .mt(px(6.0))
                .text_size(px(12.0))
                .line_height(px(20.0))
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(head),
                        )
                        .child(
                            div()
                                .id("talk-open")
                                .debug_selector(|| "talk-open".into())
                                .role(Role::Button)
                                .aria_label(toggle)
                                .aria_expanded(open)
                                .flex_none()
                                .cursor_pointer()
                                .text_color(color(theme.accent))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_talk(cx)))
                                .child(toggle),
                        ),
                )
                .child(
                    div()
                        .id("talk-rows")
                        .max_h(px(260.0))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .when(hidden > 0, |el| {
                    el.child(div().text_color(muted).child(format!("그 밖에 {hidden}개")))
                })
                .into_any_element(),
        )
    }

    // 봇의 활동

    /// 활동의 이름과 상대. 오래된 것부터
    pub fn deed_lines(&self, bot: &str) -> Vec<(&'static str, String)> {
        let mine = self
            .deeds_of(bot, None)
            .map(|d| (d.deed.name(), d.target.clone()));
        let mut mine: Vec<_> = mine.collect();
        mine.reverse();
        mine
    }

    pub(crate) fn deeds_of(&self, bot: &str, part: Option<Part>) -> impl Iterator<Item = &Entry> {
        let mine = self.traces.deeds.iter().filter(move |d| d.bot == bot);
        mine.filter(move |d| part.is_none_or(|part| d.deed.part() == part))
    }

    /// 봇 카드에 적을 마지막 활동
    pub(crate) fn last_deed(&self, bot: &str) -> Option<String> {
        let last = self.traces.deeds.iter().find(|d| d.bot == bot)?;
        let when = jihwi_core::model::ago_at(last.at);
        Some(format!("{when} · {}: {}", last.deed.name(), last.about))
    }

    /// 오늘 한 일의 수
    pub(crate) fn deeds_today(&self, bot: &str) -> String {
        let today = jiff::Zoned::now().start_of_day();
        let today = today.map_or(0, |t| t.timestamp().as_second());
        let count = |deeds: &[Deed]| {
            let mine = self.deeds_of(bot, None).filter(|d| d.at >= today);
            mine.filter(|d| deeds.contains(&d.deed)).count()
        };
        format!(
            "오늘 지시 {}번 · 보고 {}번 · 끝낸 일 {}개 · 사람에게 물음 {}번",
            count(&[Deed::Ordered, Deed::Began, Deed::Again]),
            count(&[Deed::Heard, Deed::Finished]),
            count(&[Deed::Finished]),
            count(&[Deed::Asked, Deed::Offered]),
        )
    }
}
