//! 워크플로우 화면. 목록은 왼쪽 메뉴에 있고, 가운데는 위에서 아래로 흐르는 그래프, 오른쪽은 고른 것의 내용이다.

use std::time::Instant;

use gpui::{
    AnyElement, App, Context, FontWeight, Role, SharedString, Window, canvas, div, point,
    prelude::*, px,
};
use jiff::{Timestamp, tz::TimeZone};
use jihwi_core::{
    edit::Field,
    metrics::format_duration,
    plan::Kind,
    run::{Auto, MAX_ATTEMPTS, Merging, Phase, Run},
    workflow::{Trigger, Workflow},
};

use crate::{
    command::{
        Agents, Approve, Connect, Delete, Deny, Dismiss, NewWork, NextAttention, Open, PickFolder,
        Skill, Undo, Verify,
    },
    dialog::act_bar,
    dialog::{Look, press, press_with},
    flow_tune::rich,
    flows::{Item, Spot, Want},
    frame::{Icon, SIDE, icon},
    progress::{Progress, short_model},
    theme::{Theme, color},
    view::{ActionOf, Jihwi, MARGIN, Stroke, mark},
    work::shorten,
};

const DETAIL: f32 = 332.0;
const NODE: f32 = 226.0;
const NARROW: f32 = 112.0;
/// 이보다 좁으면 그림을 빼고 글에 자리를 준다.
const ROOMY: f32 = 170.0;
const HEIGHT: f32 = 76.0;
const GAP: f32 = 14.0;
/// 다음 줄까지의 거리. 사이에 조건을 적을 자리를 둔다.
const DROP: f32 = 126.0;
/// 시작과 끝을 적는 알약의 높이와 단계까지의 거리
const PILL: f32 = 30.0;
const LEAD: f32 = 38.0;
/// 첫 줄의 단계가 놓이는 높이
const FIRST: f32 = 12.0 + PILL + LEAD;

/// 다른 단계에 놓아 이을 단계
#[derive(Clone)]
struct Dragged {
    at: usize,
    title: SharedString,
    theme: Theme,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.0))
            .py(px(6.0))
            .max_w(px(NODE))
            .truncate()
            .rounded(px(7.0))
            .border_1()
            .border_color(color(self.theme.message))
            .bg(color(self.theme.panel))
            .text_size(px(13.0))
            .text_color(color(self.theme.text))
            .child(self.title.clone())
    }
}

/// 단계가 하는 일. 색, 그림, 낱말을 함께 바꿔 색을 못 봐도 구별된다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Find,
    Work,
    Choose,
    Command,
    Person,
}

impl Part {
    fn of(kind: Kind, read_only: bool, chooses: bool) -> Self {
        match kind {
            Kind::Approval => Self::Person,
            Kind::Command => Self::Command,
            Kind::Agent if chooses => Self::Choose,
            Kind::Agent if read_only => Self::Find,
            Kind::Agent => Self::Work,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Find => "조사",
            Self::Work => "작업",
            Self::Choose => "판단",
            Self::Command => "명령",
            Self::Person => "사람 승인",
        }
    }

    fn ink(self, theme: Theme) -> u32 {
        match self {
            Self::Find => theme.find,
            Self::Work => theme.message,
            Self::Choose => theme.choose,
            Self::Command => theme.command,
            Self::Person => theme.attention,
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Find => Icon::Search,
            Self::Work => Icon::Wrench,
            Self::Choose => Icon::Split,
            Self::Command => Icon::Terminal,
            Self::Person => Icon::Person,
        }
    }
}

/// 옅은 바탕에 놓은 그림
fn tile(shape: Icon, ink: u32, size: f32) -> gpui::Div {
    div()
        .flex_none()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size * 0.27))
        .bg(color(ink).opacity(0.16))
        .child(icon(shape, size * 0.55, ink))
}

/// 상태나 갈림길을 적는 작은 알약
fn badge(text: impl Into<SharedString>, ink: u32) -> gpui::Div {
    div()
        .flex_none()
        .px(px(8.0))
        .rounded_full()
        .bg(color(ink).opacity(0.14))
        .text_size(px(12.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(ink))
        .child(text.into())
}

/// 그래프에 그릴 단계 하나
struct Shape {
    part: Part,
    title: String,
    /// 봇이나 단계의 종류
    who: String,
    bot: Option<String>,
    /// 상태와 걸린 시간
    note: String,
    ink: u32,
    faded: bool,
    after: Vec<usize>,
    /// 조건을 건 앞 단계와 그 말
    when: Option<(usize, String)>,
    keep: bool,
}

/// 단계마다 줄과 그 줄에서의 순서. 앞 단계보다 항상 아래에 놓는다.
fn arrange(after: &[Vec<usize>]) -> Vec<(usize, usize)> {
    let mut rows = Vec::with_capacity(after.len());
    let mut used: Vec<usize> = Vec::new();
    for before in after {
        let before = before.iter().filter_map(|&b| rows.get(b));
        let row = before.map(|&(row, _)| row + 1).max().unwrap_or(0);
        if used.len() <= row {
            used.resize(row + 1, 0);
        }
        rows.push((row, used[row]));
        used[row] += 1;
    }
    rows
}

fn clock(second: i64) -> String {
    Timestamp::from_second(second).map_or_else(
        |_| String::new(),
        |t| {
            let at = t.to_zoned(TimeZone::system());
            at.strftime("%-m월 %-d일 %H:%M").to_string()
        },
    )
}

fn clip(text: &str) -> String {
    jihwi_core::run::clip(text, 4000)
}

pub(crate) fn auto_help(auto: Auto) -> &'static str {
    match auto {
        Auto::Ask => {
            "파일 수정과 명령을 할 때마다 사람에게 묻습니다. 읽기만 하는 단계는 폴더 안을 보는 명령만 묻지 않고 허락하고 나머지는 거부합니다."
        }
        Auto::Edits => {
            "격리한 worktree 안의 파일 수정과 `git log`처럼 읽기만 하는 명령을 앱이 대신 허락합니다. 다른 명령은 사람에게 묻습니다."
        }
        Auto::Commands => {
            "격리한 worktree 안의 수정과 명령을 앱이 대신 허락합니다. 위험한 낱말이 든 명령은 사람에게 묻고, 웹훅이나 스킬이 시작한 실행은 수정만 허락합니다."
        }
    }
}

/// 여러 줄을 건너는 선이 사이의 카드 뒤로 숨지 않게 지나갈 세로 길과 그 위아래 끝
fn detour(
    spots: &[(f32, f32)],
    node: f32,
    full: f32,
    start: (f32, f32),
    end: (f32, f32),
) -> Option<(f32, f32, f32)> {
    const AWAY: f32 = 12.0;
    let between: Vec<_> = spots
        .iter()
        .filter(|(_, y)| *y > start.1 && y + HEIGHT < end.1)
        .collect();
    let above = between.iter().map(|(_, y)| *y).reduce(f32::min)?;
    let below = between.iter().map(|(_, y)| *y).reduce(f32::max)? + HEIGHT;
    let free = |lane: &f32| {
        let hits = |(x, _): &&(f32, f32)| *lane > x - AWAY / 2.0 && *lane < x + node + AWAY / 2.0;
        (2.0..=full - 2.0).contains(lane) && !between.iter().any(hits)
    };
    let far = |lane: &f32| (lane - start.0).abs() + (lane - end.0).abs();
    let sides = between
        .iter()
        .flat_map(|(x, _)| [x - AWAY, x + node + AWAY]);
    let lanes = [start.0, end.0].into_iter().chain(sides).filter(free);
    let lane = lanes.min_by(|a, b| far(a).total_cmp(&far(b)))?;
    Some((lane, above, below))
}

/// 누르면 브라우저에서 여는 주소
fn link(url: String, theme: Theme) -> AnyElement {
    div()
        .id("flow-link")
        .role(Role::Link)
        .aria_label(SharedString::from(url.clone()))
        .line_height(px(20.0))
        .cursor_pointer()
        .text_color(color(theme.message))
        .hover(|el| el.underline())
        .child(url.clone())
        .on_click(move |_, _, cx| cx.open_url(&url))
        .into_any_element()
}

fn start_icon(trigger: &Trigger) -> Icon {
    match trigger {
        Trigger::Schedule { .. } => Icon::Clock,
        Trigger::After { .. } => Icon::Flow,
        Trigger::Webhook { .. } => Icon::Plug,
        Trigger::Issue { .. } => Icon::Flag,
    }
}

/// 이 칸에서 시작하는 묶음의 이름
fn group_head(field: Field) -> Option<&'static str> {
    Some(match field {
        Field::Title => "이 단계",
        Field::Task | Field::Command => "할 일",
        Field::Done => "끝났다고 볼 기준",
        Field::When => "언제, 어떻게",
        _ => return None,
    })
}

/// 묶음의 첫 칸이면 위에 이름과 선을 둔다.
fn under(head: Option<&'static str>, theme: Theme) -> gpui::Div {
    div().children(head.map(|head| {
        div()
            .mt(px(12.0))
            .pt(px(12.0))
            .pb(px(4.0))
            .border_t_1()
            .border_color(color(theme.border))
            .font_weight(FontWeight::SEMIBOLD)
            .child(head)
    }))
}

impl Jihwi {
    pub(crate) fn bot_name(&self, id: &str) -> String {
        let made = self.flows.proposal.iter().flat_map(|p| &p.bots);
        let mut bots = made.chain(&self.flows.bots);
        let found = bots.find(|b| b.id == id);
        found.map_or_else(|| id.to_owned(), |b| b.name.clone())
    }

    fn drawn(&self, flow: &Workflow, theme: Theme) -> Vec<Shape> {
        let steps = flow.steps.iter().zip(flow.after_places());
        let shapes = steps.map(|(node, after)| Shape {
            part: Part::of(
                node.kind,
                node.read_only,
                !node.choices.is_empty() || node.debate,
            ),
            title: node.title.clone(),
            who: match &node.bot {
                Some(bot) => self.bot_name(bot),
                None => String::new(),
            },
            bot: node.bot.clone(),
            note: match node.kind {
                _ if node.debate => "셋이 토론".into(),
                Kind::Agent if !node.choices.is_empty() => node.choices.join(" / "),
                Kind::Agent if !node.check.is_empty() => {
                    format!("확인: {}", node.check.replace('\n', " "))
                }
                Kind::Agent if flow.sends_back(node) => "문제를 찾으면 돌려보냄".into(),
                Kind::Agent if node.read_only => "파일을 고치지 않음".into(),
                Kind::Command => node.command.replace('\n', " "),
                _ => String::new(),
            },
            ink: theme.muted,
            faded: false,
            after,
            when: node
                .when
                .as_ref()
                .and_then(|w| Some((flow.place(&w.step)?, w.is.clone()))),
            keep: node.keep,
        });
        shapes.collect()
    }

    fn replayed(&self, run: &Run, theme: Theme) -> Vec<Shape> {
        let now = Timestamp::now().as_second();
        let steps = run.plan.steps.iter().zip(&run.parts).enumerate();
        let shapes = steps.map(|(index, (step, part))| {
            let ink = match &part.phase {
                Phase::Failed(_) => theme.danger,
                Phase::Doubtful(_) => theme.attention,
                Phase::Passed => theme.active,
                phase if phase.active() => theme.active,
                _ => theme.muted,
            };
            // 다시 기다리는 단계에 지난번에 걸린 시간을 적지 않는다.
            let idle = matches!(part.phase, Phase::Skipped | Phase::Waiting);
            let mut note = vec![run.state(index).to_owned()];
            if let Some(choice) = &part.choice
                && !note[0].ends_with(choice)
            {
                note.push(choice.clone());
            }
            if part.attempts > 0 && !part.phase.done() {
                note.push(format!("{}/{MAX_ATTEMPTS}번 실패", part.attempts));
            }
            if let Some(took) = part.seconds(now).filter(|_| !idle) {
                note.push(format_duration(took.unsigned_abs()));
            }
            let chooses = !step.flow.choices.is_empty();
            Shape {
                part: Part::of(step.flow.kind, step.flow.read_only, chooses),
                title: step.title.clone(),
                who: match &step.flow.bot {
                    Some(bot) => self.bot_name(bot),
                    None => String::new(),
                },
                bot: step.flow.bot.clone(),
                note: note.join(" · "),
                ink,
                faded: idle,
                after: step.after.iter().copied().collect(),
                when: step.flow.when.as_ref().map(|w| (w.step, w.is.clone())),
                keep: step.flow.keep,
            }
        });
        shapes.collect()
    }

    /// 고른 것이 가려졌으면 보이는 데까지 움직인다.
    pub(crate) fn reveal_spot(&self) {
        let Some(at) = self.flows.spot else {
            self.flows.scroll.set_offset(point(px(0.0), px(0.0)));
            return;
        };
        let after: Vec<Vec<usize>> = match (self.flows.history, self.shown_flow_run()) {
            (true, Some(run)) => {
                let steps = run.plan.steps.iter();
                steps.map(|s| s.after.iter().copied().collect()).collect()
            }
            _ => {
                let Some(flow) = self.flows.flow() else {
                    return;
                };
                flow.after_places()
            }
        };
        let spots = self.spots();
        let Some(Spot::Node(node)) = spots.get(at) else {
            self.flows.scroll.set_offset(point(px(0.0), px(0.0)));
            return;
        };
        // 머리, 시작, 규칙 다음에 그래프가 있다.
        let settings = if self.flows.history { 1 } else { 3 };
        let (Some(graph), Some((line, _))) = (
            self.flows.scroll.bounds_for_item(settings),
            arrange(&after).get(*node).copied(),
        ) else {
            return;
        };
        let view = self.flows.scroll.bounds();
        let top = f32::from(graph.top() - view.top()) + FIRST + line as f32 * DROP;
        let height = f32::from(view.size.height);
        let now = -f32::from(self.flows.scroll.offset().y);
        let next = now
            .min(top - MARGIN)
            .max(top + HEIGHT + MARGIN - height)
            .clamp(0.0, f32::from(self.flows.scroll.max_offset().y).max(0.0));
        self.flows.scroll.set_offset(point(px(0.0), px(-next)));
    }

    pub(crate) fn render_flows(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.in_flows() {
            return None;
        }
        let width = f32::from(window.viewport_size().width) - SIDE - DETAIL;
        let new = self.flows.making() || self.flows.thinking.as_ref().is_some_and(|t| t.new);
        Some(
            div()
                .flex_1()
                .w_full()
                .min_w_0()
                .min_h_0()
                .flex()
                .text_size(px(13.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .children(self.render_thinking(theme, cx))
                        .children(self.render_choices(theme, cx))
                        .when(!new, |el| el.child(self.render_middle(theme, width, cx))),
                )
                .child(self.render_spot(theme, cx))
                .into_any_element(),
        )
    }

    /// 모델이 그리는 동안 누가, 얼마나, 무엇을 하는지 보인다.
    fn render_thinking(&self, theme: Theme, cx: &App) -> Option<AnyElement> {
        let thinking = self.flows.thinking.as_ref()?;
        let now = cx.background_executor().now();
        let since = |at: Instant| format_duration(now.saturating_duration_since(at).as_secs());
        let muted = color(theme.muted);
        let verb = if thinking.new {
            "그리는"
        } else {
            "고치는"
        };
        let title = format!("워크플로우를 {verb} 중 · {}", since(thinking.began));
        let small = || div().text_size(px(12.0)).text_color(muted);
        let last = thinking.news.len().saturating_sub(1);
        let shown = last.saturating_sub(if thinking.new { 11 } else { 2 });
        let lines = thinking
            .news
            .iter()
            .enumerate()
            .skip(shown)
            .map(|(i, news)| {
                let ink = if i == last { theme.text } else { theme.muted };
                div()
                    .flex()
                    .gap(px(10.0))
                    .text_color(color(ink))
                    .child(small().flex_none().w(px(64.0)).child({
                        let at = news.0.saturating_duration_since(thinking.began);
                        format_duration(at.as_secs())
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(news.1.clone()))
            });
        let quiet = thinking.news.last().map(|(at, _)| *at);
        let note = match quiet {
            Some(at) => format!("{} · 마지막 소식 {} 전", thinking.model, since(at)),
            None => format!("{} · 답을 기다리는 중", thinking.model),
        };
        Some(
            div()
                .id("flow-thinking")
                .role(Role::Status)
                .aria_label(SharedString::from(title.clone()))
                .flex_none()
                .px(px(MARGIN))
                .pt(px(10.0))
                .pb(px(12.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .when(!thinking.new, |el| {
                    el.border_b_1().border_color(color(theme.line))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(px(16.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(mark(Progress::Working, "busy", self.glow, theme))
                        .child(title),
                )
                .child(small().child(note))
                .child(div().py(px(6.0)).line_clamp(3).child(thinking.task.clone()))
                .children(lines)
                .child(
                    small().pt(px(6.0)).child(
                        "다른 앱을 쓰고 있어도 됩니다. 끝나면 macOS 알림으로 알려 드립니다.",
                    ),
                )
                .into_any_element(),
        )
    }

    /// 왼쪽 메뉴에서 세션 목록 자리에 들어가는 워크플로우와 실행 기록
    pub(crate) fn render_flow_list(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = color(theme.muted);
        let label = |text: &'static str| {
            div()
                .px(px(10.0))
                .pt(px(10.0))
                .pb(px(2.0))
                .text_size(px(12.0))
                .text_color(muted)
                .child(text)
        };
        let line = |at: usize, on: bool, title: String, note: String, ink: u32| {
            div()
                .id(("flow-item", at))
                .role(Role::ListBoxOption)
                .aria_label(SharedString::from(format!("{title}, {note}")))
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .when(on, |el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, window, cx| this.pick_item(at, window, cx)))
                .flex()
                .gap(px(9.0))
                .child(
                    div()
                        .flex_none()
                        .mt(px(7.0))
                        .size(px(7.0))
                        .rounded_full()
                        .bg(color(ink)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .when(on, |el| el.font_weight(FontWeight::MEDIUM))
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(color(ink))
                                .child(note),
                        ),
                )
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        if self.flows.history {
            let name = self.flows.flow().map(|f| f.name.clone());
            rows.push(label("실행 기록").into_any_element());
            rows.push(
                div()
                    .px(px(10.0))
                    .pb(px(6.0))
                    .truncate()
                    .child(name.unwrap_or_default())
                    .into_any_element(),
            );
            for (at, entry) in self.flows.entries.iter().enumerate() {
                let title = format!("#{} {}", entry.number, clock(entry.at));
                let ink = if entry.failed() {
                    theme.danger
                } else if entry.attention {
                    theme.attention
                } else {
                    theme.muted
                };
                let on = at == self.flows.entry;
                rows.push(line(at, on, title, entry.state.clone(), ink).into_any_element());
            }
            if self.flows.entries.is_empty() {
                rows.push(label("아직 실행한 적이 없음").into_any_element());
            }
        } else {
            rows.push(label("워크플로우").into_any_element());
            if let Some(thinking) = self.flows.thinking.as_ref().filter(|t| t.new) {
                let now = cx.background_executor().now();
                let took = now.saturating_duration_since(thinking.began).as_secs();
                rows.push(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .bg(color(theme.selection))
                        .child(div().truncate().child(thinking.task.clone()))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(color(theme.active))
                                .child(format!("그리는 중 · {}", format_duration(took))),
                        )
                        .into_any_element(),
                );
            }
            for (at, item) in self.flows.items().into_iter().enumerate() {
                let on =
                    at == self.flows.side && self.flows.proposal.is_none() && !self.flows.making();
                let element = match item {
                    Item::Offer(i) => {
                        let name = self.flows.offers[i].1.flow.name.clone();
                        let on = at == self.flows.side;
                        let note = "밖에서 온 제안".to_owned();
                        line(at, on, name, note, theme.attention).into_any_element()
                    }
                    Item::Flow(i) => {
                        let flow = &self.flows.list[i];
                        let waits = self.runs_of(&flow.id).any(|r| {
                            r.parts
                                .iter()
                                .any(|p| matches!(p.phase, Phase::Doubtful(_) | Phase::Failed(_)))
                        });
                        let doing = self.runs_of(&flow.id).find_map(|r| {
                            let at = r.parts.iter().position(|p| p.phase.active())?;
                            Some(r.plan.steps[at].title.clone())
                        });
                        let (note, ink) = if waits {
                            ("사람을 기다림".to_owned(), theme.attention)
                        } else if let Some(step) = doing {
                            (format!("실행 중: {step}"), theme.active)
                        } else if !flow.enabled {
                            ("꺼짐".into(), theme.muted)
                        } else if self.works.settings.hold && !flow.triggers.is_empty() {
                            ("설정에서 멈춰 둠".into(), theme.attention)
                        } else if let Some(next) = self.next_time(flow) {
                            (
                                format!("다음 {}", clock(next.timestamp().as_second())),
                                theme.active,
                            )
                        } else {
                            ("켜짐".into(), theme.active)
                        };
                        line(at, on, flow.name.clone(), note, ink).into_any_element()
                    }
                };
                rows.push(element);
            }
            if self.flows.list.is_empty() {
                rows.insert(1, label("아직 없음").into_any_element());
            }
            if self.flows.proposal.is_none() && self.flows.thinking.is_none() {
                rows.push(
                    div()
                        .id("flow-add")
                        .debug_selector(|| "flow-add".into())
                        .role(Role::Button)
                        .aria_label("새 워크플로우")
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .text_color(muted)
                        .hover(|el| el.bg(color(theme.selection)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.keep_flow_field(window, cx) {
                                this.flows.spot = None;
                                this.new_flow(window, cx);
                            }
                        }))
                        .child("+ 새 워크플로우")
                        .into_any_element(),
                );
            }
        }
        div()
            .id("flow-side")
            .role(Role::ListBox)
            .aria_label("워크플로우")
            .flex_1()
            .min_h_0()
            .mt(px(4.0))
            .px(px(8.0))
            .overflow_y_scroll()
            .children(rows)
    }

    fn render_middle(
        &self,
        theme: Theme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = color(theme.muted);
        let spot = self.spot();
        let mut rows: Vec<AnyElement> = Vec::new();
        let chip = |key: String,
                    here: Spot,
                    shape: Icon,
                    hue: u32,
                    name: &str,
                    value: String,
                    ink: u32| {
            let on = spot == Some(here);
            let label = format!("{name}: {value}");
            div()
                .id(SharedString::from(key.clone()))
                .debug_selector(move || key)
                .role(Role::ListBoxOption)
                .aria_label(SharedString::from(label))
                .flex()
                .items_center()
                .gap(px(7.0))
                .max_w(px(440.0))
                .min_w_0()
                .px(px(9.0))
                .py(px(4.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(color(if on { theme.text } else { theme.border }))
                .bg(color(if on { theme.selection } else { theme.panel }))
                .cursor_pointer()
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, window, cx| this.pick_spot(here, window, cx)))
                .child(icon(shape, 14.0, hue))
                .when(!name.is_empty(), |el| {
                    el.child(div().flex_none().text_color(muted).child(name.to_owned()))
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(color(ink))
                        .child(value),
                )
                .into_any_element()
        };
        let group = |name: &'static str, chips: Vec<AnyElement>| {
            div()
                .flex_none()
                .px(px(MARGIN))
                .pb(px(8.0))
                .flex()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_none()
                        .w(px(36.0))
                        .pt(px(5.0))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .children(chips),
                )
                .into_any_element()
        };
        let head = |title: String, note: String, ink: u32| {
            div()
                .flex_none()
                .px(px(MARGIN))
                .pt(px(10.0))
                .pb(px(8.0))
                .child(
                    div()
                        .text_size(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(title),
                )
                .child(div().text_size(px(12.0)).text_color(color(ink)).child(note))
                .into_any_element()
        };
        let mut shapes = Vec::new();
        let mut ends = None;
        if self.flows.history {
            let run = self.shown_flow_run();
            if let Some((run, origin)) = run.and_then(|r| Some((r, r.origin.as_ref()?))) {
                let done = run.parts.iter().filter(|p| p.phase.done()).count();
                let entry = self.flows.entries.get(self.flows.entry);
                let attention = entry.is_some_and(|e| e.attention);
                let state = entry.map(|e| e.state.clone()).unwrap_or_default();
                rows.push(head(
                    format!("#{} {}", origin.number, origin.name),
                    format!(
                        "{} · v{} · {}단계 중 {done}단계 끝남 · {state}",
                        origin.trigger,
                        origin.version,
                        run.parts.len(),
                    ),
                    if entry.is_some_and(|e| e.failed()) {
                        theme.danger
                    } else if attention {
                        theme.attention
                    } else {
                        theme.muted
                    },
                ));
                rows.push(
                    act_bar(
                        self.flows_hints(),
                        &[
                            "흐름으로 돌아가기",
                            "기록 지우기",
                            "작업 열기",
                            "이 단계부터 다시",
                            "거절",
                            "승인",
                        ],
                        &["승인", "이 단계부터 다시"],
                        theme,
                    )
                    .px(px(MARGIN))
                    .pb(px(8.0))
                    .into_any_element(),
                );
                shapes = self.replayed(run, theme);
                ends = Some((
                    format!("시작 · {}", origin.trigger),
                    format!("끝 · {state}"),
                ));
            } else {
                rows.push(head(
                    "실행 기록이 없음".into(),
                    "한 번 시작하면 단계마다 무엇을 했는지 여기에 남습니다.".into(),
                    theme.muted,
                ));
                rows.push(
                    act_bar(self.flows_hints(), &["흐름으로 돌아가기"], &[], theme)
                        .px(px(MARGIN))
                        .into_any_element(),
                );
            }
        } else if let (Some(Item::Offer(i)), None) = (self.flows.item(), &self.flows.proposal) {
            let made = &self.flows.offers[i].1;
            rows.push(head(
                format!("제안: {}", made.flow.name),
                "연결한 CLI가 보냈습니다. 열어서 저장하기 전에는 적용되지 않습니다.".into(),
                theme.attention,
            ));
            let steps = made.flow.steps.iter().enumerate();
            let steps = steps.map(|(at, s)| div().child(format!("{}. {}", at + 1, s.title)));
            rows.push(
                div()
                    .flex_none()
                    .px(px(MARGIN))
                    .pb(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(div().pb(px(6.0)).child(made.flow.about.clone()))
                    .children(steps)
                    .into_any_element(),
            );
            rows.push(
                act_bar(
                    self.flows_hints(),
                    &["제안 지우기", "제안 보기"],
                    &["제안 보기"],
                    theme,
                )
                .px(px(MARGIN))
                .into_any_element(),
            );
        } else if let Some(flow) = self.flows.flow() {
            let proposal = self.flows.proposal.is_some();
            let (state, ink) = match (proposal, flow.enabled) {
                _ if self.flows.bare() => ("첫 단계를 더하면 저장됨", theme.attention),
                (true, _) => ("저장하지 않은 제안", theme.attention),
                (_, true) => ("켜짐", theme.active),
                _ => ("꺼짐", theme.muted),
            };
            let folder = shorten(&flow.folder.display().to_string());
            let note = format!("v{} · {folder}", flow.version);
            rows.push(self.render_flow_head(flow, state, ink, note, theme, cx));
            let mut starts = Vec::new();
            for (i, trigger) in flow.triggers.iter().enumerate() {
                let mut value = self.flows.when(trigger);
                let waits = matches!(trigger, Trigger::Webhook { .. })
                    && !proposal
                    && !self.flows.has_secret(&flow.id);
                let ink = if !trigger.on() {
                    value.push_str(" · 꺼짐");
                    theme.muted
                } else if flow.enabled
                    && matches!(trigger, Trigger::Issue { .. })
                    && let Some((state, bad)) = self.issue_state(flow)
                {
                    value.push_str(" · ");
                    value.push_str(&state);
                    match bad {
                        true => theme.attention,
                        false => theme.text,
                    }
                } else if waits && flow.enabled {
                    value.push_str(" · 비밀값을 정해야 받음");
                    theme.attention
                } else {
                    theme.text
                };
                let hue = if trigger.on() {
                    theme.active
                } else {
                    theme.muted
                };
                let (key, here) = (format!("flow-start-{i}"), Spot::Trigger(i));
                starts.push(chip(
                    key,
                    here,
                    start_icon(trigger),
                    hue,
                    trigger.name(),
                    value,
                    ink,
                ));
            }
            let add = match flow.triggers.is_empty() {
                true => "직접 시작할 때만. 때 더하기",
                false => "시작하는 때 더하기",
            };
            let key = "flow-start-add".to_owned();
            starts.push(chip(
                key,
                Spot::Add,
                Icon::Plus,
                theme.muted,
                "",
                add.into(),
                theme.muted,
            ));
            rows.push(group("시작", starts));
            // 이슈로 시작하면 앱이 스스로 합치지 않는다.
            let issue =
                (flow.triggers.iter()).any(|t| matches!(t, Trigger::Issue { on: true, .. }));
            let merge = match flow.merge {
                Merging::Person if issue => "사람이 PR로",
                Merging::Person => "사람이",
                Merging::Trial => "사람이 · 시험 운영",
                Merging::App => "모두 확인되면 앱이",
            };
            let bots = self
                .flows
                .bots
                .iter()
                .filter(|b| b.workflows.contains(&flow.id));
            let bots: Vec<_> = bots.map(|b| b.name.clone()).collect();
            let (bots, linked) = match bots.is_empty() {
                true => ("연결하지 않음".to_owned(), theme.muted),
                false => (bots.join(", "), theme.text),
            };
            let auto = flow.auto.label().to_owned();
            let hue = theme.message;
            let mut rules = vec![
                chip(
                    "flow-auto".into(),
                    Spot::Auto,
                    Icon::Shield,
                    hue,
                    "자동 허용",
                    auto,
                    theme.text,
                ),
                chip(
                    "flow-merge".into(),
                    Spot::Merge,
                    Icon::Merge,
                    hue,
                    "합치기",
                    merge.into(),
                    theme.text,
                ),
            ];
            if !proposal {
                rules.push(chip(
                    "flow-bots".into(),
                    Spot::Bots,
                    Icon::Bot,
                    hue,
                    "문제를 찾으면 시작할 봇",
                    bots,
                    linked,
                ));
            }
            rows.push(group("규칙", rules));
            ends = Some((
                match flow.triggers.iter().filter(|t| t.on()).count() {
                    0 => "시작 · 직접".to_owned(),
                    _ => {
                        let on = flow.triggers.iter().filter(|t| t.on());
                        format!(
                            "시작 · {}",
                            on.map(Trigger::name).collect::<Vec<_>>().join(", ")
                        )
                    }
                },
                match flow.merge {
                    _ if issue => "끝 · 사람이 PR로 올림".to_owned(),
                    Merging::App => "끝 · 확인되면 앱이 합침".to_owned(),
                    _ => "끝 · 사람이 합침".to_owned(),
                },
            ));
            shapes = self.drawn(flow, theme);
        }
        if !shapes.is_empty() {
            rows.push(self.render_shapes(&shapes, ends.unwrap_or_default(), theme, width, cx));
        }
        div()
            .id("flow-middle")
            .role(Role::List)
            .aria_label("흐름으로 돌아가기")
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .border_b_1()
            .border_color(color(theme.border))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.flows.scroll)
            .children(rows)
    }

    fn render_shapes(
        &self,
        shapes: &[Shape],
        (begin, end): (String, String),
        theme: Theme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let after: Vec<Vec<usize>> = shapes.iter().map(|s| s.after.clone()).collect();
        let places = arrange(&after);
        let lines = places.iter().map(|p| p.0 + 1).max().unwrap_or(0);
        let mut counts = vec![0_usize; lines];
        for (line, _) in &places {
            counts[*line] += 1;
        }
        let most = counts.iter().copied().max().unwrap_or(1).max(1) as f32;
        let node = ((width - MARGIN * 2.0 - GAP * (most - 1.0)) / most).clamp(NARROW, NODE);
        let full = (most * node + (most - 1.0) * GAP + MARGIN * 2.0).max(width);
        let spots: Vec<(f32, f32)> = places
            .iter()
            .map(|&(line, at)| {
                let count = counts[line] as f32;
                let row = count * node + (count - 1.0) * GAP;
                let x = (full - row) / 2.0 + at as f32 * (node + GAP);
                (x, FIRST + line as f32 * DROP)
            })
            .collect();
        let p = |x: f32, y: f32| point(px(x), px(y));
        let mut strokes = Vec::new();
        let mut words: Vec<AnyElement> = Vec::new();
        let bottom = FIRST + (lines as f32 - 1.0) * DROP + HEIGHT + LEAD;
        let mut join = |start: (f32, f32), end: (f32, f32), ink: u32, faded: bool, dashed: bool| {
            let opacity = if faded { 0.4 } else { 0.9 };
            let mut stroke = Stroke::new(ink, opacity, 1.5, dashed || faded);
            let mut bend = |a: (f32, f32), b: (f32, f32)| {
                let half = (b.1 - a.1) / 2.0;
                stroke.curves.push([
                    p(a.0, a.1),
                    p(a.0, a.1 + half),
                    p(b.0, b.1 - half),
                    p(b.0, b.1),
                ]);
            };
            let tip = (end.0, end.1 - 2.0);
            match detour(&spots, node, full, start, end) {
                Some((lane, above, below)) => {
                    bend(start, (lane, above));
                    bend((lane, above), (lane, below));
                    bend((lane, below), tip);
                }
                None => bend(start, tip),
            }
            strokes.push(stroke);
            // 어느 쪽으로 가는지 보이는 화살촉
            let mut head = Stroke::new(ink, opacity, 1.5, false);
            for side in [-4.5, 4.5] {
                let (from, to) = (p(end.0 + side, end.1 - 7.0), p(end.0, end.1 - 2.0));
                head.curves.push([from, from, to, to]);
            }
            strokes.push(head);
        };
        let middle = full / 2.0;
        for (at, shape) in shapes.iter().enumerate() {
            let (x, y) = spots[at];
            let top = (x + node / 2.0, y);
            if shape.after.is_empty() {
                join((middle, 12.0 + PILL), top, theme.muted, shape.faded, false);
            }
            if !shapes.iter().any(|s| s.after.contains(&at)) {
                join(
                    (top.0, y + HEIGHT),
                    (middle, bottom),
                    theme.muted,
                    shape.faded,
                    false,
                );
            }
            for &from in &shape.after {
                let (a, b) = spots[from];
                let conditional = shape.when.as_ref().is_some_and(|(w, _)| *w == from);
                let ink = match (conditional, shape.keep) {
                    (true, _) => theme.choose,
                    (_, true) => theme.message,
                    _ => theme.muted,
                };
                let faded = shape.faded || shapes[from].faded;
                join((a + node / 2.0, b + HEIGHT), top, ink, faded, conditional);
            }
            let word = match (&shape.when, shape.keep) {
                (Some((_, is)), _) => Some((format!("{is}이면"), theme.choose)),
                (None, true) => Some(("같은 대화로 이어서".into(), theme.message)),
                _ => None,
            };
            if let Some((word, ink)) = word {
                words.push(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y - 32.0))
                        .w(px(node))
                        .flex()
                        .justify_center()
                        .child(
                            // 선이 글 뒤로 비치지 않게 바탕을 한 겹 깐다.
                            div()
                                .rounded_full()
                                .bg(color(theme.background))
                                .child(badge(word, ink)),
                        )
                        .into_any_element(),
                );
            }
        }
        let selected = self.spot();
        let from = self.flows.linking.as_ref();
        let from = from.and_then(|key| self.flows.flow()?.place(key));
        let nodes: Vec<AnyElement> = shapes
            .iter()
            .zip(&spots)
            .enumerate()
            .map(|(at, (shape, &(x, y)))| {
                let on = selected == Some(Spot::Node(at));
                let label = format!("{}. {}. {}", shape.title, shape.who, shape.note);
                let edge = if from == Some(at) {
                    theme.message
                } else if on {
                    theme.text
                } else if shape.ink == theme.muted {
                    theme.border
                } else {
                    shape.ink
                };
                let hue = shape.part.ink(theme);
                let what = match shape.who.is_empty() {
                    true => String::new(),
                    false => format!("· {}", shape.who),
                };
                let roomy = node >= ROOMY;
                div()
                    .id(("flow-node", at))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(label))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(node))
                    .h(px(HEIGHT))
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .gap(px(11.0))
                    .rounded(px(11.0))
                    .shadow_sm()
                    .border_1()
                    .when(shape.faded, |el| el.border_dashed())
                    .border_color(color(edge))
                    .bg(color(if on { theme.selection } else { theme.panel }))
                    .cursor_pointer()
                    .debug_selector(move || format!("flow-node-{at}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.pick_spot(Spot::Node(at), window, cx);
                    }))
                    .when(!self.flows.history, |el| {
                        let line = theme.message;
                        el.on_drag(
                            Dragged {
                                at,
                                title: shape.title.clone().into(),
                                theme,
                            },
                            |step, _, _, cx| cx.new(|_| step.clone()),
                        )
                        .drag_over::<Dragged>(move |el, step, _, _| {
                            if step.at == at {
                                el
                            } else {
                                el.border_color(color(line)).border_2()
                            }
                        })
                        .on_drop(cx.listener(
                            move |this, step: &Dragged, window, cx| {
                                this.drop_step(step.at, at, window, cx)
                            },
                        ))
                    })
                    .when(roomy, |el| {
                        let face = match &shape.bot {
                            Some(bot) => self.render_avatar(bot, 34.0, theme),
                            None => tile(shape.part.icon(), hue, 34.0).into_any_element(),
                        };
                        let dim = if shape.faded { 0.5 } else { 1.0 };
                        el.child(div().flex_none().opacity(dim).child(face))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .line_height(px(18.0))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color(if shape.faded {
                                        theme.muted
                                    } else {
                                        theme.text
                                    }))
                                    .child(shape.title.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(4.0))
                                    .text_size(px(12.0))
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(color(hue))
                                            .child(shape.part.name()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(color(theme.muted))
                                            .child(what),
                                    ),
                            )
                            .when(!shape.note.is_empty(), |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(color(shape.ink))
                                        .child(shape.note.clone()),
                                )
                            }),
                    )
                    .into_any_element()
            })
            .collect();
        let history = self.flows.history;
        let pill = |id: &'static str, top: f32, shape: Icon, text: String, spot: Spot| {
            div()
                .absolute()
                .left_0()
                .w_full()
                .top(px(top))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .h(px(PILL))
                        .px(px(13.0))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .rounded_full()
                        .bg(color(theme.selection))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .when(!history, |el| {
                            el.role(Role::Button)
                                .aria_label(SharedString::from(text.clone()))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.pick_spot(spot, window, cx);
                                }))
                        })
                        .child(icon(shape, 13.0, theme.text))
                        .child(text),
                )
                .into_any_element()
        };
        let first = match self.flows.flow().is_some_and(|f| !f.triggers.is_empty()) {
            true => Spot::Trigger(0),
            false => Spot::Add,
        };
        let pills = [
            pill("flow-begin", 12.0, Icon::Play, begin, first),
            pill("flow-end", bottom, Icon::Flag, end, Spot::Merge),
        ];
        div()
            .id("flow-graph")
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.start_step(true, window, cx);
                }
            }))
            .relative()
            .flex_none()
            .w(px(full))
            .h(px(bottom + PILL + 56.0))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        for stroke in strokes {
                            stroke.paint(bounds.origin, window);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(pills)
            .children(words)
            .children(nodes)
            .into_any_element()
    }

    /// 고른 것의 제목과 내용. 내용은 이름과 글의 짝이다.
    pub(crate) fn spot_text(&self) -> (String, Vec<(&'static str, String)>) {
        let mut more: Vec<(&'static str, String)> = Vec::new();
        if self.flows.making() {
            let way = self.flows.way;
            more.push(("순서", way.guide().into()));
            return (way.name().into(), more);
        }
        if self.flows.history {
            let Some(run) = self.shown_flow_run() else {
                return (String::new(), more);
            };
            return self.replay_text(run);
        }
        let Some(flow) = self.flows.flow() else {
            return (String::new(), more);
        };
        let title = |key: &String| {
            let at = flow.place(key);
            at.map_or_else(|| key.clone(), |i| flow.steps[i].title.clone())
        };
        match self.spot() {
            Some(Spot::Bots) => {
                more.push((
                    "하는 일",
                    "고른 봇이 맡은 세션에서 이 워크플로우의 쓰임에 맞는 문제를 찾으면 시작합니다. 끝나면 봇이 결과를 보고 다음 일을 정합니다. 같은 저장소의 세션에만 씁니다.".into(),
                ));
                return ("문제를 찾으면 시작할 봇".into(), more);
            }
            Some(Spot::Auto) => return ("자동 허용".into(), more),
            Some(Spot::Merge) => return ("합치기".into(), more),
            Some(Spot::Add) => return ("시작하는 때 더하기".into(), more),
            Some(Spot::Trigger(i)) => {
                let trigger = &flow.triggers[i];
                more.push(("언제", self.flows.when(trigger)));
                if let Trigger::Webhook { only, .. } = trigger {
                    more.push(("주소", self.flows.url(&flow.id)));
                    if !only.is_empty() {
                        let only = only
                            .iter()
                            .map(|f| format!("{} = {}", f.path, f.is.join(", ")));
                        more.push(("조건", only.collect::<Vec<_>>().join("\n")));
                    }
                    if let Some(error) = &self.flows.hook_error {
                        more.push(("오류", error.clone()));
                    }
                    more.push((
                        "받는 법",
                        "이 컴퓨터 안에서만 받습니다. 밖의 서비스가 부르게 하려면 이 주소로 터널을 여세요.".into(),
                    ));
                }
                if matches!(trigger, Trigger::Issue { .. }) {
                    more.push((
                        "하는 일",
                        "1분마다 이 폴더의 origin 저장소를 읽어, 아직 맡지 않은 이슈를 번호가 작은 것부터 하나씩 시작합니다. 라벨을 떼었다 다시 붙이면 또 맡습니다.".into(),
                    ));
                    more.push((
                        "끝나면",
                        "승인 화면에서 묻고, 사람이 누르면 새 브랜치를 올려 PR을 만듭니다. 올린 뒤에도 1분마다 읽어 CI 실패, 충돌, 리뷰를 세션에 다시 맡깁니다.".into(),
                    ));
                }
                return (trigger.name().into(), more);
            }
            Some(Spot::Node(i)) => {
                let node = &flow.steps[i];
                let after: Vec<_> = node.after.iter().map(title).collect();
                more.push((
                    "시작",
                    if after.is_empty() {
                        "바로".into()
                    } else {
                        format!("{} 뒤", after.join(", "))
                    },
                ));
                if !node.reviews.is_empty() {
                    let reviews: Vec<_> = node.reviews.iter().map(title).collect();
                    more.push(("검토할 단계", reviews.join(", ")));
                }
                return (node.title.clone(), more);
            }
            _ => {}
        }
        if !flow.about.is_empty() {
            more.push(("하는 일", flow.about.clone()));
        }
        if !flow.input.is_empty() {
            more.push(("넘길 글", flow.input.clone()));
        }
        if let Some(next) = self.next_time(flow) {
            more.push(match self.works.settings.hold {
                true => ("다음 예정", "설정에서 멈춰 두어 시작하지 않음".into()),
                false => ("다음 예정", clock(next.timestamp().as_second())),
            });
        }
        more.push((
            "상한",
            format!("저절로 시작하는 것은 하루 {}번까지", flow.per_day),
        ));
        if let Some(made) = &self.flows.proposal {
            // 명령은 묻지 않고 실행되므로 저장하기 전에 모두 보여 준다.
            let commands: Vec<_> = flow
                .steps
                .iter()
                .flat_map(|n| [&n.command, &n.check])
                .filter(|c| !c.is_empty())
                .map(String::as_str)
                .collect();
            if !commands.is_empty() {
                more.push(("앱이 실행할 명령", commands.join("\n")));
            }
            let bots: Vec<_> = made
                .bots
                .iter()
                .map(|b| format!("{}: {}", b.name, b.role))
                .collect();
            if !bots.is_empty() {
                more.push(("함께 만들 봇", bots.join("\n\n")));
            }
        }
        more.push(("ID", flow.id.clone()));
        (flow.name.clone(), more)
    }

    /// 이름과 자주 쓰는 단추. 이름을 누르면 그 자리에서 고친다.
    fn render_flow_head(
        &self,
        flow: &Workflow,
        state: &'static str,
        ink: u32,
        note: String,
        theme: Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let naming = self.flows.want == Want::Name && self.field_in_flow();
        let on = self.spot() == Some(Spot::Name);
        let name = match naming {
            true => self.flow_field("저장", true, theme).into_any_element(),
            false => div()
                .id("flow-name")
                .debug_selector(|| "flow-name".into())
                .role(Role::Button)
                .aria_label(SharedString::from(format!("이름 고치기: {}", flow.name)))
                .mx(px(-6.0))
                .px(px(6.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .when(on, |el| el.bg(color(theme.selection)))
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.flows.thinking.is_some() || !this.free_field(window, cx) {
                        return;
                    }
                    this.pick_spot(Spot::Name, window, cx);
                    if this.spot() == Some(Spot::Name) {
                        this.flows.want = Want::Name;
                        this.fill_field(window, cx);
                    }
                }))
                .text_size(px(18.0))
                .line_height(px(26.0))
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(flow.name.clone())
                .into_any_element(),
        };
        let saved = self.flows.proposal.is_none() && self.flows.thinking.is_none();
        let turn = if flow.enabled { "끄기" } else { "켜기" };
        div()
            .flex_none()
            .px(px(MARGIN))
            .pt(px(12.0))
            .pb(px(10.0))
            .flex()
            .gap(px(12.0))
            .child(
                div().flex_1().min_w_0().child(name).child(
                    div()
                        .pt(px(5.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(badge(state, ink))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(color(theme.muted))
                                .child(note),
                        ),
                ),
            )
            .when(saved && !naming, |el| {
                el.child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(6.0))
                        .child(press("실행 기록", Look::Plain, true, theme, || {
                            Box::new(NextAttention)
                        }))
                        .child(press_with(
                            turn,
                            Look::Plain,
                            true,
                            theme,
                            cx.listener(|this, _, _, cx| this.turn_whole_flow(cx)),
                        ))
                        .child(press_with(
                            "시작",
                            Look::Main,
                            true,
                            theme,
                            cx.listener(|this, _, window, cx| this.start_from_top(window, cx)),
                        )),
                )
            })
            .into_any_element()
    }

    fn replay_text(&self, run: &Run) -> (String, Vec<(&'static str, String)>) {
        let mut more: Vec<(&'static str, String)> = Vec::new();
        let Some(Spot::Node(at)) = self.spot() else {
            if let Some(origin) = &run.origin {
                more.push(("발동", format!("{}, {}", origin.trigger, clock(origin.at))));
                if !origin.input.is_empty() {
                    more.push(("받은 글", clip(&origin.input)));
                }
                if let Some(url) = &origin.pull {
                    more.push(("PR", url.clone()));
                }
                more.push(("자동 허용", origin.auto.label().into()));
            }
            if let Some(note) = &run.note {
                more.push(("알림", note.clone()));
            }
            return ("이번 실행".into(), more);
        };
        let (step, part) = (&run.plan.steps[at], &run.parts[at]);
        match &part.phase {
            Phase::Failed(reason) => more.push(("실패한 이유", clip(reason))),
            Phase::Doubtful(reason) => more.push(("사람이 정할 것", clip(reason))),
            _ => more.push(("상태", run.state(at).into())),
        }
        for from in run.sources(at) {
            let before = &run.parts[from].result;
            if !before.is_empty() {
                let text = format!("{}\n{}", run.plan.steps[from].title, clip(before));
                more.push(("들어온 값", text));
            }
        }
        if !part.result.is_empty() {
            more.push(("남긴 결과", clip(&part.result)));
        }
        if let Some(review) = &part.review {
            more.push(("검토", clip(review)));
        }
        if let Some(check) = &step.check {
            more.push(("명령", check.clone()));
        }
        let mut facts = Vec::new();
        if let Some(bot) = &step.flow.bot {
            facts.push(format!("담당 {}", self.bot_name(bot)));
        }
        if let Some(model) = step
            .assigned
            .as_ref()
            .filter(|_| step.flow.kind == Kind::Agent)
        {
            let effort = model.effort.as_deref().unwrap_or_default();
            facts.push(format!("모델 {} {effort}", short_model(&model.model)));
        }
        if let Some(answered) = &part.answered_by {
            facts.push(format!("요청과 다른 모델이 답함: {answered}"));
        }
        if let Some(began) = part.began {
            facts.push(format!("시작 {}", clock(began)));
        }
        if let Some(ended) = part.ended {
            facts.push(format!("끝 {}", clock(ended)));
        }
        if !facts.is_empty() {
            more.push(("실행 정보", facts.join("\n")));
        }
        (step.title.clone(), more)
    }

    /// 고른 단계의 칸. 눌러 고르고, 고른 칸을 다시 누르면 고친다.
    fn render_fields(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (Some(at), Some(flow)) = (self.picked_step(), self.flows.flow()) else {
            return Vec::new();
        };
        let bots = self.flows.all_bots();
        let kind = flow.steps[at].kind;
        let fields = flow.fields(at).into_iter().enumerate();
        let rows = fields.map(|(i, field)| {
            let head = group_head(field);
            let on = self.flows.field == Some(i);
            let (name, value) = (field.name(kind), flow.shown(at, field, &bots));
            let empty = matches!(value.as_str(), "없음" | "꺼짐" | "자동" | "항상");
            let writes = self.flows.want == Want::Field(field) && on && self.field_in_flow();
            let small = div()
                .text_size(px(12.0))
                .text_color(color(theme.muted))
                .child(name);
            let cell = div()
                .id(("flow-field", i))
                .debug_selector(move || format!("flow-field-{name}"))
                .role(Role::ListBoxOption)
                .aria_label(SharedString::from(format!("{name}: {value}")))
                .mx(px(-8.0))
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(5.0));
            if writes {
                return under(head, theme)
                    .child(
                        cell.bg(color(theme.selection))
                            .child(small)
                            .child(self.flow_field("저장", true, theme)),
                    )
                    .into_any_element();
            }
            let options = (on && !field.typed()).then(|| self.render_options(at, field, theme, cx));
            let options = options.flatten();
            let short = !field.typed() || field == Field::Title;
            let beside = short && options.is_none();
            let cue = if field.typed() { "고치기" } else { "▾" };
            let cell = cell
                .mt(px(2.0))
                .mx(px(-4.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(color(if on { theme.accent } else { theme.border }))
                .bg(color(if on {
                    theme.selection
                } else {
                    theme.background
                }))
                .cursor_pointer()
                .when(beside, |el| el.flex().items_center().gap(px(8.0)))
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, window, cx| this.press_field(i, window, cx)))
                .child(match beside {
                    true => small
                        .flex_none()
                        .w(px(76.0))
                        .line_height(px(19.0))
                        .into_any_element(),
                    false => div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(small)
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(color(theme.muted))
                                .child(cue),
                        )
                        .into_any_element(),
                })
                .map(|el| match options {
                    Some(options) => el.child(options),
                    None => el
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .line_height(px(19.0))
                                .when(empty, |el| el.text_color(color(theme.muted)))
                                .child(rich(&value, theme)),
                        )
                        .when(beside, |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.0))
                                    .text_color(color(theme.muted))
                                    .child(cue),
                            )
                        }),
                });
            under(head, theme).child(cell).into_any_element()
        });
        rows.collect()
    }

    /// 고른 단계가 하는 일
    fn picked_part(&self) -> Option<Part> {
        let Some(Spot::Node(at)) = self.spot() else {
            return None;
        };
        if self.flows.history {
            let flow = &self.shown_flow_run()?.plan.steps.get(at)?.flow;
            return Some(Part::of(
                flow.kind,
                flow.read_only,
                !flow.choices.is_empty(),
            ));
        }
        let node = self.flows.flow()?.steps.get(at)?;
        let chooses = !node.choices.is_empty() || node.debate;
        Some(Part::of(node.kind, node.read_only, chooses))
    }

    fn render_spot(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (title, more) = self.spot_text();
        let part = self.picked_part();
        let fields = self.render_fields(theme, cx);
        let tune = self.render_setting(theme, cx);
        let parts = more.into_iter().map(|(name, text)| {
            let ink = match name {
                "실패한 이유" | "오류" => theme.danger,
                "사람이 정할 것" => theme.attention,
                _ => theme.muted,
            };
            div()
                .pt(px(12.0))
                .child(div().text_size(px(12.0)).text_color(color(ink)).child(name))
                .child(match text.starts_with("https://") {
                    true => link(text, theme),
                    false => div()
                        .line_height(px(20.0))
                        .child(rich(&text, theme))
                        .into_any_element(),
                })
        });
        div()
            .id("flow-detail")
            .track_scroll(&self.flows.detail)
            .aria_label("고른 것의 내용")
            .flex_none()
            .w(px(DETAIL))
            .h_full()
            .px(px(16.0))
            .pt(px(10.0))
            .pb(px(40.0))
            .overflow_y_scroll()
            .when(!self.flows.offer_closed(), |el| el.border_l_1())
            .border_color(color(theme.line).opacity(0.5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .children(part.map(|part| tile(part.icon(), part.ink(theme), 30.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .line_height(px(22.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .children(part.map(|part| {
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color(part.ink(theme)))
                                    .child(part.name())
                            })),
                    ),
            )
            .children(parts)
            .child(div().h(px(8.0)))
            .children(fields)
            .children(tune)
    }

    pub(crate) fn flows_hints(&self) -> Vec<(String, &'static str, Option<ActionOf>)> {
        let hint = |key: &str, label, action: Option<ActionOf>| (key.to_owned(), label, action);
        let open: Option<ActionOf> = Some(|| Box::new(Open));
        let turn: Option<ActionOf> = Some(|| Box::new(NextAttention));
        let delete: Option<ActionOf> = Some(|| Box::new(Delete));
        let close = hint("esc", "닫기", Some(|| Box::new(Dismiss)));
        let back = hint("esc", "취소", Some(|| Box::new(Dismiss)));
        if self.flows.thinking.is_some() {
            return vec![hint("esc", "멈추기", Some(|| Box::new(Dismiss)))];
        }
        match self.flows.want {
            _ if self.flows.making() => {
                let mut hints = vec![
                    hint("↑↓", "방법 고르기", None),
                    hint("↩", self.flows.way.enter(), open),
                ];
                if self.flows.want == Want::New {
                    hints.push(back);
                } else {
                    hints.push(hint("⌘⇧S", "CLI에 연결", Some(|| Box::new(Agents))));
                    hints.push(close);
                }
                return hints;
            }
            Want::New => {}
            Want::Input | Want::Again(_) => return vec![hint("↩", "시작", open), back],
            Want::Secret | Want::Label => return vec![hint("↩", "저장", open), back],
            Want::Step { .. } => {
                return vec![
                    hint("↑↓", "종류 고르기", None),
                    hint("↩", "단계 더하기", open),
                    back,
                ];
            }
            Want::Field(_) | Want::Name => return vec![hint("↩", "저장", open), back],
            Want::Edit if self.flows.linking.is_some() => {
                return vec![
                    hint("↑↓", "고르기", None),
                    hint("↩", "잇기/끊기", open),
                    back,
                ];
            }
            Want::Edit => {}
        }
        let undo: Option<ActionOf> = Some(|| Box::new(Undo));
        if let Some(field) = self.picked_field() {
            let enter = if field.typed() {
                "고치기"
            } else {
                "다음 값"
            };
            let mut hints = vec![hint("↑↓", "고르기", None), hint("↩", enter, open)];
            if self.can_undo() {
                hints.push(hint("⌘Z", "되돌리기", undo));
            }
            hints.push(hint("esc", "그래프로", Some(|| Box::new(Dismiss))));
            return hints;
        }
        if self.picked_step().is_some() {
            let mut hints = vec![
                hint("↑↓←→", "고르기", None),
                hint("↩", "고치기", open),
                hint("⌘N", "다음 단계 더하기", Some(|| Box::new(NewWork))),
                hint("⌘L", "잇기/끊기", Some(|| Box::new(Connect))),
                hint("⌘⌫", "지우기", delete),
            ];
            if self.can_undo() {
                hints.push(hint("⌘Z", "되돌리기", undo));
            }
            hints.push(hint("esc", "목록으로", Some(|| Box::new(Dismiss))));
            return hints;
        }
        let wire = hint("⌘⇧S", "CLI에 연결", Some(|| Box::new(Agents)));
        if let (Some(Item::Offer(_)), None) = (self.flows.item(), &self.flows.proposal) {
            return vec![
                hint("↩", "제안 보기", open),
                hint("⌘⌫", "제안 지우기", delete),
                close,
            ];
        }
        let mut hints = vec![hint("↑↓←→", "고르기", None)];
        if self.flows.proposal.is_some() {
            hints.insert(0, hint("↩", "저장", open));
            if self.can_undo() {
                hints.push(hint("⌘Z", "되돌리기", undo));
            }
            if self.flows.offered.is_some() {
                hints.push(hint("⌘⌫", "제안 지우기", delete));
                hints.push(hint("esc", "나중에", Some(|| Box::new(Dismiss))));
            } else {
                hints.push(hint("esc", "버리기", Some(|| Box::new(Dismiss))));
            }
            return hints;
        }
        if self.flows.history {
            if self.flow_doubt().is_some() {
                hints.push(hint("⌘Y", "승인", Some(|| Box::new(Approve))));
                hints.push(hint("⌘⇧Y", "거절", Some(|| Box::new(Deny))));
            }
            let live = self.shown_flow_run().is_some_and(|r| self.is_live(&r.id));
            if live {
                hints.push(hint("↩", "작업 열기", open));
                if self.flow_running() {
                    hints.push(hint("⌘.", "멈추기", None));
                }
            } else if matches!(self.spot(), Some(Spot::Node(_))) {
                hints.push(hint("↩", "이 단계부터 다시", open));
            }
            hints.push(hint("tab", "흐름으로 돌아가기", turn));
            if !live && !self.flows.entries.is_empty() {
                hints.push(hint("⌘⌫", "기록 지우기", delete));
            }
            hints.push(close);
            return hints;
        }
        let add: Option<ActionOf> = Some(|| Box::new(NewWork));
        if let Some(flow) = self.flows.flow() {
            let enter = match self.spot() {
                Some(Spot::Name) => "이름 고치기",
                Some(Spot::Add) => "시각 더하기",
                Some(Spot::Auto | Spot::Merge) => "바꾸기",
                Some(Spot::Bots) => "봇 잇기/끊기",
                Some(Spot::Trigger(i)) => match flow.triggers[i] {
                    Trigger::Webhook { .. } => "주소 복사",
                    _ => "켜기/끄기",
                },
                _ => "시작",
            };
            hints.push(hint("↩", enter, open));
            hints.push(hint("tab", "실행 기록", turn));
            hints.push(hint("⌘T", "켜기/끄기", Some(|| Box::new(Verify))));
            hints.push(hint("⌘N", "새로", add));
            hints.push(hint("⌘S", "스킬로", Some(|| Box::new(Skill))));
            hints.push(wire);
            if self.can_undo() {
                hints.push(hint("⌘Z", "되돌리기", undo));
            }
            hints.push(hint("⌘O", "파일", Some(|| Box::new(PickFolder))));
            hints.push(hint("⌘⌫", "지우기", delete));
        }
        hints.push(close);
        hints
    }
}

#[cfg(test)]
mod tests {
    use super::{HEIGHT, arrange, detour};

    #[test]
    fn a_long_line_goes_around_the_step_between() {
        let spots = [(0.0, 0.0), (240.0, 0.0), (120.0, 126.0)];
        let (start, end) = ((113.0, HEIGHT), (233.0, 240.0));
        let (lane, above, below) = detour(&spots, 226.0, 466.0, start, end).unwrap();
        assert!(!(120.0..346.0).contains(&lane), "{lane}");
        assert_eq!((above, below), (126.0, 126.0 + HEIGHT));
        assert!(detour(&spots, 226.0, 466.0, start, (233.0, 126.0)).is_none());
    }

    #[test]
    fn steps_sit_below_everything_they_wait_for() {
        let after = [vec![], vec![], vec![0, 1], vec![2], vec![2], vec![0, 4]];
        let places = arrange(&after);
        assert_eq!(places, [(0, 0), (0, 1), (1, 0), (2, 0), (2, 1), (3, 0)]);
    }
}
