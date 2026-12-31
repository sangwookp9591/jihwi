//! 워크플로우 화면. 목록은 왼쪽 메뉴에 있고, 가운데는 위에서 아래로 흐르는 그래프, 오른쪽은 고른 것의 내용이다.

use std::time::Instant;

use gpui::{
    AnyElement, App, Context, FontWeight, Pixels, Role, SharedString, Window, canvas, div, point,
    prelude::*, px,
};
use jiff::{Timestamp, tz::TimeZone};
use jihwi_core::{
    metrics::format_duration,
    plan::Kind,
    run::{Auto, MAX_ATTEMPTS, Phase, Run},
    workflow::{Trigger, Workflow},
};

use crate::{
    command::{
        Agents, Approve, Connect, Delete, Deny, Dismiss, NewWork, NextAttention, Open, PickFolder,
        Skill, Undo, Verify,
    },
    dialog::{Look, press, press_with},
    flow_tune::rich,
    flows::{Item, Spot, Want},
    frame::SIDE,
    progress::{Progress, short_model},
    theme::{Theme, color},
    view::{ActionOf, Jihwi, MARGIN, Stroke, mark, row},
    work::shorten,
};

const DETAIL: f32 = 332.0;
const NODE: f32 = 200.0;
const NARROW: f32 = 112.0;
const HEIGHT: f32 = 60.0;
const GAP: f32 = 14.0;
/// 다음 줄까지의 거리. 사이에 조건을 적을 자리를 둔다.
const DROP: f32 = 104.0;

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

/// 그래프에 그릴 단계 하나
struct Shape {
    title: String,
    /// 봇이나 단계의 종류
    who: String,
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

impl Jihwi {
    fn bot_name(&self, id: &str) -> String {
        let made = self.flows.proposal.iter().flat_map(|p| &p.bots);
        let mut bots = made.chain(&self.flows.bots);
        let found = bots.find(|b| b.id == id);
        found.map_or_else(|| id.to_owned(), |b| b.name.clone())
    }

    fn drawn(&self, flow: &Workflow, theme: Theme) -> Vec<Shape> {
        let steps = flow.steps.iter().zip(flow.after_places());
        let shapes = steps.map(|(node, after)| Shape {
            title: node.title.clone(),
            who: match &node.bot {
                Some(bot) => self.bot_name(bot),
                None => node.kind.label().into(),
            },
            note: match node.kind {
                _ if node.debate => "셋이 토론".into(),
                Kind::Agent if node.read_only => "읽기만".into(),
                Kind::Agent if !node.check.is_empty() => "완료 명령 있음".into(),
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
        let steps = run.plan.steps.iter().zip(&run.parts);
        let shapes = steps.map(|(step, part)| {
            let ink = match &part.phase {
                Phase::Failed(_) => theme.danger,
                Phase::Doubtful(_) => theme.attention,
                Phase::Passed => theme.active,
                phase if phase.active() => theme.active,
                _ => theme.muted,
            };
            let mut note = vec![part.phase.label().to_owned()];
            if let Some(choice) = &part.choice {
                note.push(choice.clone());
            }
            if part.attempts > 0 && !part.phase.done() {
                note.push(format!("{}/{MAX_ATTEMPTS}번 실패", part.attempts));
            }
            if let Some(took) = part.seconds(now).filter(|_| part.phase != Phase::Skipped) {
                note.push(format_duration(took.unsigned_abs()));
            }
            Shape {
                title: step.title.clone(),
                who: match &step.flow.bot {
                    Some(bot) => self.bot_name(bot),
                    None => step.flow.kind.label().into(),
                },
                note: note.join(" · "),
                ink,
                faded: matches!(part.phase, Phase::Skipped | Phase::Waiting),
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
            self.flows.scroll.scroll_to_item(at);
            return;
        };
        let settings = spots.iter().filter(|s| !matches!(s, Spot::Node(_))).count();
        let (Some(graph), Some((line, _))) = (
            self.flows.scroll.bounds_for_item(settings),
            arrange(&after).get(*node).copied(),
        ) else {
            return;
        };
        let view = self.flows.scroll.bounds();
        let top = f32::from(graph.top() - view.top()) + 20.0 + line as f32 * DROP;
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
                .child(div().truncate().child(title))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(color(ink))
                        .child(note),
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
                let ink = if entry.attention {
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
                        } else if let Some(next) = self.next_time(flow) {
                            (clock(next.timestamp().as_second()), theme.muted)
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
        let setting = |at: usize, spot_here: Spot, name: String, value: String, ink: u32| {
            row(theme, spot == Some(spot_here))
                .id(("flow-set", at))
                .role(Role::ListBoxOption)
                .flex_none()
                .mx(px(MARGIN - 10.0))
                .cursor_pointer()
                .debug_selector(move || format!("flow-set-{at}"))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.pick_spot(spot_here, window, cx)),
                )
                .child(div().flex_none().w(px(120.0)).text_color(muted).child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(color(ink))
                        .child(value),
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
                        .text_size(px(16.0))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(title),
                )
                .child(div().text_size(px(12.0)).text_color(color(ink)).child(note))
                .into_any_element()
        };
        let mut shapes = Vec::new();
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
                    if attention {
                        theme.attention
                    } else {
                        theme.muted
                    },
                ));
                shapes = self.replayed(run, theme);
            } else {
                rows.push(head(
                    "실행 기록이 없음".into(),
                    "tab으로 돌아가 ↩를 누르면 시작합니다.".into(),
                    theme.muted,
                ));
            }
        } else if let (Some(Item::Offer(i)), None) = (self.flows.item(), &self.flows.proposal) {
            let made = &self.flows.offers[i].1;
            rows.push(head(
                format!("제안: {}", made.flow.name),
                "연결한 CLI가 보냈습니다. ↩로 열어 확인하고 저장해야 적용됩니다.".into(),
                theme.attention,
            ));
        } else if let Some(flow) = self.flows.flow() {
            let proposal = self.flows.proposal.is_some();
            let state = match (proposal, flow.enabled) {
                _ if self.flows.bare() => "첫 단계를 더하면 저장됨",
                (true, _) => "저장하지 않은 제안",
                (_, true) => "켜짐",
                _ => "꺼짐. ⌘T로 켜야 저절로 시작함",
            };
            let note = format!(
                "{state} · v{} · {}",
                flow.version,
                shorten(&flow.folder.display().to_string())
            );
            let ink = if proposal {
                theme.attention
            } else {
                theme.muted
            };
            let named = self.render_flow_head(flow, note, ink, theme, cx);
            rows.push(named);
            let auto = flow.auto.label().to_owned();
            rows.push(setting(0, Spot::Auto, "자동 허용".into(), auto, theme.text));
            let merge = if flow.merge {
                "모두 확인되면 앱이 합침"
            } else {
                "사람이 합침"
            };
            rows.push(setting(
                1,
                Spot::Merge,
                "합치기".into(),
                merge.into(),
                theme.text,
            ));
            for (i, trigger) in flow.triggers.iter().enumerate() {
                let mut value = self.flows.when(trigger);
                let waits = matches!(trigger, Trigger::Webhook { .. })
                    && !proposal
                    && !self.flows.has_secret(&flow.id);
                let ink = if !trigger.on() {
                    value.push_str(" · 꺼짐");
                    theme.muted
                } else if waits && flow.enabled {
                    value.push_str(" · 비밀값을 정해야 받음");
                    theme.attention
                } else {
                    theme.text
                };
                let name = trigger.name().to_owned();
                rows.push(setting(i + 2, Spot::Trigger(i), name, value, ink));
            }
            let add = "+ 시작하는 때 더하기".to_owned();
            let at = flow.triggers.len() + 2;
            let label = match at {
                2 => "시작하는 때".to_owned(),
                _ => String::new(),
            };
            rows.push(setting(at, Spot::Add, label, add, theme.muted));
            shapes = self.drawn(flow, theme);
        }
        if !shapes.is_empty() {
            rows.push(self.render_shapes(&shapes, theme, width, cx));
        }
        div()
            .id("flow-middle")
            .role(Role::List)
            .aria_label("흐름")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.flows.scroll)
            .children(rows)
    }

    fn render_shapes(
        &self,
        shapes: &[Shape],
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
                (x, 20.0 + line as f32 * DROP)
            })
            .collect();
        let p = |x: f32, y: f32| point(px(x), px(y));
        let mut strokes = Vec::new();
        let mut words: Vec<AnyElement> = Vec::new();
        for (at, shape) in shapes.iter().enumerate() {
            let (x, y) = spots[at];
            let end = (x + node / 2.0, y);
            for &from in &shape.after {
                let (a, b) = spots[from];
                let start = (a + node / 2.0, b + HEIGHT);
                let bend = (end.1 - start.1) / 2.0;
                let conditional = shape.when.as_ref().is_some_and(|(w, _)| *w == from);
                let faded = shape.faded || shapes[from].faded;
                let mut stroke = Stroke::new(
                    if shape.keep {
                        theme.message
                    } else {
                        theme.muted
                    },
                    if faded { 0.35 } else { 0.8 },
                    1.5,
                    conditional || faded,
                );
                let curve: [gpui::Point<Pixels>; 4] = [
                    p(start.0, start.1),
                    p(start.0, start.1 + bend),
                    p(end.0, end.1 - bend),
                    p(end.0, end.1),
                ];
                stroke.curves.push(curve);
                strokes.push(stroke);
            }
            let word = match (&shape.when, shape.keep) {
                (Some((_, is)), _) => Some(is.clone()),
                (None, true) => Some("같은 대화로 이어서".into()),
                _ => None,
            };
            if let Some(word) = word {
                words.push(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y - 22.0))
                        .w(px(node))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px(px(6.0))
                                .rounded(px(4.0))
                                .bg(color(theme.background))
                                .text_size(px(12.0))
                                .text_color(color(theme.muted))
                                .truncate()
                                .child(word),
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
                    theme.line
                } else {
                    shape.ink
                };
                let mut under = shape.who.clone();
                if !shape.note.is_empty() {
                    under = format!("{under} · {}", shape.note);
                }
                div()
                    .id(("flow-node", at))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(label))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(node))
                    .h(px(HEIGHT))
                    .px(px(10.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .rounded(px(7.0))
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
                    .child(
                        div()
                            .truncate()
                            .text_color(color(if shape.faded { theme.muted } else { theme.text }))
                            .child(shape.title.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(color(shape.ink))
                            .child(under),
                    )
                    .into_any_element()
            })
            .collect();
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
            .h(px(40.0 + (lines as f32 - 1.0) * DROP + HEIGHT))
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
            more.push(("다음 예정", clock(next.timestamp().as_second())));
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
        note: String,
        ink: u32,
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
                .text_size(px(16.0))
                .font_weight(FontWeight::MEDIUM)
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
                div()
                    .flex_1()
                    .min_w_0()
                    .child(name)
                    .child(div().text_size(px(12.0)).text_color(color(ink)).child(note)),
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
            phase => more.push(("상태", phase.label().into())),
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
                return cell
                    .bg(color(theme.selection))
                    .child(small)
                    .child(self.flow_field("저장", true, theme))
                    .into_any_element();
            }
            let options = (on && !field.typed()).then(|| self.render_options(at, field, theme, cx));
            let options = options.flatten();
            cell.cursor_pointer()
                .when(on, |el| el.bg(color(theme.selection)))
                .hover(|el| el.bg(color(theme.selection).opacity(0.6)))
                .on_click(cx.listener(move |this, _, window, cx| this.press_field(i, window, cx)))
                .child(small)
                .map(|el| match options {
                    Some(options) => el.child(options),
                    None => el.child(
                        div()
                            .line_height(px(20.0))
                            .when(empty, |el| el.text_color(color(theme.muted)))
                            .child(rich(&value, theme)),
                    ),
                })
                .into_any_element()
        });
        rows.collect()
    }

    fn render_spot(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (title, more) = self.spot_text();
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
                .child(div().line_height(px(20.0)).child(rich(&text, theme)))
        });
        div()
            .id("flow-detail")
            .track_scroll(&self.flows.detail)
            .aria_label("고른 것의 내용")
            .flex_none()
            .w(px(DETAIL))
            .h_full()
            .px(px(16.0))
            .py(px(10.0))
            .overflow_y_scroll()
            .border_l_1()
            .border_color(color(theme.line).opacity(0.5))
            .child(div().font_weight(FontWeight::MEDIUM).child(title))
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
            Want::Secret => return vec![hint("↩", "저장", open), back],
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
            hints.push(hint("tab", "흐름", turn));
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
    use super::arrange;

    #[test]
    fn steps_sit_below_everything_they_wait_for() {
        let after = [vec![], vec![], vec![0, 1], vec![2], vec![2], vec![0, 4]];
        let places = arrange(&after);
        assert_eq!(places, [(0, 0), (0, 1), (1, 0), (2, 0), (2, 1), (3, 0)]);
    }
}
