//! 쉬는 세션을 정한 시각까지 화면에서 미뤄 두는 일. 세션은 끝내지 않는다.

use gpui::{Context, FontWeight, Role, SharedString, Window, div, prelude::*};
use jiff::{ToSpan, Zoned, civil::Weekday};
use jihwi_core::model::Fact;

use crate::{
    command::Snooze,
    theme::{Theme, Tone, color, tone},
    view::{Jihwi, popup, row},
    work::Mode,
};

/// 미룰 수 있는 때와 그 시각. 이른 것부터다.
fn choices(now: &Zoned) -> Vec<(&'static str, Zoned)> {
    let nine = |day: Result<Zoned, jiff::Error>| {
        let day = day.ok()?;
        day.date()
            .at(9, 0, 0, 0)
            .to_zoned(now.time_zone().clone())
            .ok()
    };
    [
        ("1시간 뒤", now.checked_add(1.hour()).ok()),
        ("3시간 뒤", now.checked_add(3.hours()).ok()),
        ("내일 오전", nine(now.tomorrow())),
        ("다음 월요일", nine(now.nth_weekday(1, Weekday::Monday))),
    ]
    .into_iter()
    .filter_map(|(name, at)| Some((name, at?)))
    .collect()
}

/// 메뉴에 보일 이름과 시각
pub(crate) fn times() -> Vec<(&'static str, String)> {
    let list = choices(&Zoned::now()).into_iter();
    list.map(|(name, at)| (name, clock(&at))).collect()
}

fn clock(at: &Zoned) -> String {
    let days = ["월", "화", "수", "목", "금", "토", "일"];
    let day = days[at.weekday().to_monday_zero_offset() as usize];
    format!(
        "{}/{} ({day}) {}",
        at.month(),
        at.day(),
        at.strftime("%H:%M")
    )
}

impl Jihwi {
    pub(crate) fn can_snooze(&self) -> bool {
        self.browsing()
            && self.selected_node().is_some_and(|n| {
                let seated = self.selected_work().is_some_and(|w| w.seat.is_some());
                !seated
                    && n.agent != "bot"
                    && !matches!(tone(&n.state), Tone::Active | Tone::Attention)
            })
    }

    pub(crate) fn open_snooze(&mut self, _: &Snooze, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_snooze() {
            return;
        }
        if let Some(address) = self.selected_node().map(|n| n.address.clone()) {
            self.works.mode = Mode::Snooze { address, row: 0 };
            self.clear_input(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn step_snooze(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = choices(&Zoned::now()).len().saturating_sub(1);
        if let Mode::Snooze { row, .. } = &mut self.works.mode {
            *row = row.saturating_add_signed(by).min(last);
            cx.notify();
        }
    }

    pub(crate) fn finish_snooze(&mut self, cx: &mut Context<Self>) {
        let Mode::Snooze { address, row } = std::mem::take(&mut self.works.mode) else {
            return;
        };
        self.snooze(address, row, cx);
        cx.notify();
    }

    pub(crate) fn snooze(&mut self, address: String, row: usize, cx: &mut Context<Self>) {
        if let Some((_, at)) = choices(&Zoned::now()).get(row) {
            let mut settings = self.works.settings.clone();
            let at = at.timestamp().as_millisecond();
            settings.snoozed.insert(address, at);
            self.keep(settings, cx);
        }
        cx.notify();
    }

    /// 때가 됐거나, 다시 일하거나, 답을 기다리는 세션을 도로 보여준다.
    pub(crate) fn wake_snoozed(&mut self, own: &[Fact], cx: &mut Context<Self>) {
        if self.works.settings.snoozed.is_empty() {
            return;
        }
        let now = Zoned::now().timestamp().as_millisecond();
        let mut settings = self.works.settings.clone();
        let mut back = Vec::new();
        settings.snoozed.retain(|address, at| {
            let node = own
                .iter()
                .chain(&self.observed)
                .find_map(|fact| match fact {
                    Fact::Node {
                        address: a,
                        state,
                        label,
                        ..
                    } if a == address => Some((state, label)),
                    _ => None,
                });
            let due = *at <= now;
            if due && let Some((_, label)) = node {
                back.push((address.clone(), label.clone()));
            }
            let stirred = node
                .is_some_and(|(state, _)| matches!(tone(state), Tone::Active | Tone::Attention));
            !due && !stirred
        });
        if settings == self.works.settings {
            return;
        }
        self.store(settings);
        for (address, label) in back {
            let tag = format!("snooze-{address}");
            self.tell_person(&tag, "미뤄 둔 세션을 볼 때입니다".into(), label, cx);
        }
    }

    pub(crate) fn render_snooze(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let Mode::Snooze { address, row: at } = &self.works.mode else {
            return None;
        };
        let node = self
            .layout
            .nodes
            .iter()
            .find(|n| n.node.address == *address)?;
        let title = format!("미루기: {}", node.node.label);
        let muted = color(theme.muted);
        let rows = choices(&Zoned::now())
            .into_iter()
            .enumerate()
            .map(|(i, (name, when))| {
                let when = clock(&when);
                row(theme, i == *at)
                    .id(("snooze", i))
                    .debug_selector(move || format!("snooze-{i}"))
                    .role(Role::ListBoxOption)
                    .aria_label(SharedString::from(format!("{name}, {when}")))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Mode::Snooze { row, .. } = &mut this.works.mode {
                            *row = i;
                        }
                        this.finish_snooze(cx);
                    }))
                    .child(div().flex_1().child(name))
                    .child(div().flex_none().text_color(muted).child(when))
            });
        Some(
            popup("snooze-list", "미루기", 480.0, theme)
                .role(Role::ListBox)
                .child(
                    row(theme, false)
                        .font_weight(FontWeight::MEDIUM)
                        .child(div().truncate().child(title)),
                )
                .children(rows)
                .child(row(theme, false).text_color(muted).child(
                    "세션은 끝내지 않습니다. 그 전에 다시 일하거나 답을 기다리면 바로 나타납니다.",
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_come_later_and_in_order() {
        // 2026-12-30은 수요일, 2027-01-04는 월요일이다.
        for (now, monday) in [("2026-12-30T22:00", "1/4"), ("2027-01-04T08:00", "1/11")] {
            let now: Zoned = format!("{now}[Asia/Seoul]").parse().unwrap();
            let list = choices(&now);
            assert_eq!(list.len(), 4);
            assert!(list.iter().all(|(_, at)| *at > now));
            assert_eq!(clock(&list[3].1), format!("{monday} (월) 09:00"));
        }
        let now: Zoned = "2026-12-30T22:00[Asia/Seoul]".parse().unwrap();
        assert_eq!(clock(&choices(&now)[2].1), "12/31 (목) 09:00");
    }
}
