use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, Bounds, Context, Entity, FocusHandle, Focusable, FontWeight,
    MouseButton, PathBuilder, Pixels, Point, Role, ScrollEvent, SharedString, Window, canvas, div,
    ease_out_quint, point, prelude::*, px,
};
use jihwi_core::{
    budget::BudgetState,
    layout::{Layout, Link, Placed, Step},
    model::{Certainty, LinkKind, age_seconds, ago},
};

use crate::{
    command::{
        self, COMMANDS, Dismiss, MoveDown, MoveLeft, MoveRight, MoveUp, NextAttention, Open,
        ShowCommands,
    },
    input::TextInput,
    theme::{Theme, Tone, color, state_label, tone},
};

const NODE_WIDTH: f32 = 232.0;
const NODE_HEIGHT: f32 = 42.0;
const COLUMN: f32 = 296.0;
const ROW: f32 = 52.0;
const MARGIN: f32 = 24.0;
const TOP: f32 = 40.0;
const BOTTOM: f32 = 76.0;
const DETAIL: f32 = 340.0;
/// 이 시간 안에 주고받은 메시지는 진하게 그린다.
const RECENT_SECONDS: i64 = 300;
const ENTER: Duration = Duration::from_millis(250);
const LEAVE: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detail {
    Closed,
    Open,
    Closing,
}

#[derive(Debug, Clone)]
pub struct BudgetLine {
    pub name: String,
    pub state: BudgetState,
    pub used: Option<f64>,
}

pub struct Jihwi {
    input: Entity<TextInput>,
    layout: Layout,
    recent: Vec<bool>,
    /// 새로 고쳐도 같은 세션을 가리키도록 위치가 아닌 주소로 기억한다.
    selected: Option<String>,
    detail: Detail,
    palette: Option<usize>,
    query: String,
    budgets: Vec<BudgetLine>,
    scroll: Point<Pixels>,
    notice: Option<SharedString>,
    /// 화면 견본을 찍을 때만 시스템 설정 대신 쓴다.
    pub theme: Option<Theme>,
}

impl Jihwi {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(TextInput::new);
        cx.observe_in(&input, window, |this, input, window, cx| {
            let text = input.read(cx).text().trim().to_lowercase();
            if text != this.query {
                this.query = text;
                this.query_changed(window, cx);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        window.focus(&input.focus_handle(cx), cx);
        Self {
            input,
            layout: Layout::default(),
            recent: Vec::new(),
            selected: None,
            detail: Detail::Closed,
            palette: None,
            query: String::new(),
            budgets: Vec::new(),
            scroll: point(px(0.0), px(0.0)),
            notice: Some("세션을 찾는 중".into()),
            theme: None,
        }
    }

    pub fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.recent = layout
            .links
            .iter()
            .map(|l| {
                l.last_at
                    .as_deref()
                    .and_then(age_seconds)
                    .is_some_and(|age| age < RECENT_SECONDS)
            })
            .collect();
        self.layout = layout;
        self.notice = self
            .layout
            .nodes
            .is_empty()
            .then(|| "살아 있는 세션이 없음".into());
        if self.selected_index().is_none() {
            self.selected = self.layout.nodes.first().map(|n| n.node.address.clone());
            if self.detail == Detail::Open {
                self.detail = Detail::Closed;
            }
        }
        cx.notify();
    }

    pub fn set_budgets(&mut self, budgets: Vec<BudgetLine>, cx: &mut Context<Self>) {
        self.budgets = budgets;
        cx.notify();
    }

    pub fn set_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.notice = Some(message.into());
        cx.notify();
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn detail_open(&self) -> bool {
        self.detail == Detail::Open
    }

    pub fn palette_open(&self) -> bool {
        self.palette.is_some()
    }

    fn selected_index(&self) -> Option<usize> {
        self.layout.position(self.selected.as_deref()?)
    }

    pub(crate) fn has_nodes(&self) -> bool {
        !self.layout.nodes.is_empty()
    }

    pub(crate) fn can_move_sideways(&self) -> bool {
        self.has_nodes() && (self.palette.is_some() || self.query.is_empty())
    }

    pub(crate) fn can_open(&self) -> bool {
        self.selected_index().is_some() && self.detail != Detail::Open
    }

    pub(crate) fn can_dismiss(&self) -> bool {
        self.detail == Detail::Open || (self.palette.is_none() && !self.query.is_empty())
    }

    pub(crate) fn has_attention(&self) -> bool {
        self.layout
            .nodes
            .iter()
            .any(|n| tone(&n.node.state) == Tone::Attention)
    }

    fn matches(&self, node: &Placed) -> bool {
        if self.palette.is_some() || self.query.is_empty() {
            return true;
        }
        let n = &node.node;
        [
            n.label.as_str(),
            &n.agent,
            state_label(&n.state),
            n.cwd.as_deref().unwrap_or(""),
        ]
        .iter()
        .any(|field| field.to_lowercase().contains(&self.query))
    }

    fn commands(&self) -> Vec<&'static command::Command> {
        COMMANDS
            .iter()
            .filter(|c| {
                c.key != "cmd-k" && (c.when)(self) && c.label.to_lowercase().contains(&self.query)
            })
            .collect()
    }

    fn query_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.palette = Some(0);
        } else if let Some(first) = self.in_reading_order().first().copied()
            && self
                .selected_index()
                .is_none_or(|i| !self.matches(&self.layout.nodes[i]))
        {
            self.select(first, window, cx);
        }
        cx.notify();
    }

    /// 찾은 세션을 위에서 아래, 왼쪽에서 오른쪽 순서로 늘어놓는다.
    fn in_reading_order(&self) -> Vec<usize> {
        let nodes = &self.layout.nodes;
        let mut found: Vec<usize> = (0..nodes.len())
            .filter(|&i| self.matches(&nodes[i]))
            .collect();
        found.sort_by(|&a, &b| {
            nodes[a]
                .row
                .total_cmp(&nodes[b].row)
                .then(nodes[a].depth.cmp(&nodes[b].depth))
        });
        found
    }

    fn select(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected = Some(self.layout.nodes[index].node.address.clone());
        self.reveal(index, window);
        cx.notify();
    }

    fn step(&mut self, step: Step, window: &Window, cx: &mut Context<Self>) {
        if let Some(current) = self.palette {
            let last = self.commands().len().saturating_sub(1);
            self.palette = Some(match step {
                Step::Up => current.saturating_sub(1),
                Step::Down => (current + 1).min(last),
                _ => current,
            });
            cx.notify();
            return;
        }
        let next = if self.query.is_empty() {
            self.selected_index()
                .and_then(|i| self.layout.step(i, step))
        } else {
            let found = self.in_reading_order();
            let at = self
                .selected_index()
                .and_then(|i| found.iter().position(|&f| f == i));
            match (at, step) {
                (Some(at), Step::Up) => at.checked_sub(1).map(|i| found[i]),
                (Some(at), Step::Down) => found.get(at + 1).copied(),
                (None, _) => found.first().copied(),
                _ => None,
            }
        };
        if let Some(next) = next {
            self.select(next, window, cx);
        }
    }

    fn open(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.palette {
            let action = self.commands().get(index).map(|c| (c.action)());
            self.palette = None;
            self.input.update(cx, |input, cx| input.clear(window, cx));
            if let Some(action) = action {
                window.dispatch_action(action, cx);
            }
        } else if let Some(index) = self.selected_index() {
            self.detail = Detail::Open;
            self.reveal(index, window);
        }
        cx.notify();
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            self.input.update(cx, |input, cx| input.clear(window, cx));
        } else if self.detail == Detail::Open {
            self.detail = Detail::Closing;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LEAVE).await;
                this.update(cx, |this, cx| {
                    if this.detail == Detail::Closing {
                        this.detail = Detail::Closed;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        } else {
            self.input.update(cx, |input, cx| input.clear(window, cx));
        }
        cx.notify();
    }

    fn show_commands(&mut self, _: &ShowCommands, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = Some(0);
        self.input.update(cx, |input, cx| input.clear(window, cx));
        cx.notify();
    }

    fn next_attention(&mut self, _: &NextAttention, window: &mut Window, cx: &mut Context<Self>) {
        let nodes = &self.layout.nodes;
        let from = self.selected_index().map_or(0, |i| i + 1);
        let next = (0..nodes.len())
            .map(|i| (from + i) % nodes.len())
            .find(|&i| tone(&nodes[i].node.state) == Tone::Attention);
        if let Some(next) = next {
            self.select(next, window, cx);
        }
    }

    fn canvas_size(&self, window: &Window) -> (f32, f32) {
        let size = window.viewport_size();
        let detail = if self.detail == Detail::Open {
            DETAIL
        } else {
            0.0
        };
        (
            f32::from(size.width) - detail,
            f32::from(size.height) - TOP - BOTTOM,
        )
    }

    fn scroll_to(&mut self, x: f32, y: f32, window: &Window) {
        let (width, height) = self.canvas_size(window);
        let depth = self.layout.nodes.iter().map(|n| n.depth).max().unwrap_or(0);
        let content_width = depth as f32 * COLUMN + NODE_WIDTH + MARGIN * 2.0;
        let content_height = self.layout.rows * ROW + MARGIN * 2.0;
        self.scroll = point(
            px(x.clamp(0.0, (content_width - width).max(0.0))),
            px(y.clamp(0.0, (content_height - height).max(0.0))),
        );
    }

    /// 선택한 노드가 가려지지 않을 만큼만 움직인다.
    fn reveal(&mut self, index: usize, window: &Window) {
        let (width, height) = self.canvas_size(window);
        let (left, top) = origin(&self.layout.nodes[index]);
        let fit = |scroll: f32, start: f32, length: f32, view: f32| {
            scroll
                .min(start - MARGIN)
                .max(start + length + MARGIN - view)
        };
        let x = fit(self.scroll.x.into(), left, NODE_WIDTH, width);
        let y = fit(self.scroll.y.into(), top, NODE_HEIGHT, height);
        self.scroll_to(x, y, window);
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(20.0));
        let target = self.scroll - delta;
        self.scroll_to(target.x.into(), target.y.into(), window);
        cx.notify();
    }

    fn render_top(&self, theme: Theme) -> impl IntoElement {
        div()
            .h(px(TOP))
            .px(px(MARGIN))
            .flex()
            .items_center()
            .gap(px(20.0))
            .text_size(px(12.0))
            .children(self.budgets.iter().map(|b| {
                let (label, ink) = match b.state {
                    BudgetState::Ample => ("여유", theme.muted),
                    BudgetState::Normal => ("보통", theme.muted),
                    BudgetState::Low => ("부족", theme.attention),
                    BudgetState::Exhausted => ("소진", theme.attention),
                    BudgetState::Unknown => ("알 수 없음", theme.muted),
                };
                let used = b.used.map(|u| format!(" {u:.0}% 씀")).unwrap_or_default();
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(div().text_color(color(theme.text)).child(b.name.clone()))
                    .child(div().text_color(color(ink)).child(format!("{label}{used}")))
            }))
    }

    fn render_graph(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (width, height) = self.canvas_size(window);
        let selected = self.selected_index();
        let paths = self.strokes(theme, width, height);
        let nodes: Vec<_> = self
            .layout
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                let (x, y) = self.on_screen(n);
                x < width && x + NODE_WIDTH > 0.0 && y < height && y + NODE_HEIGHT > 0.0
            })
            .map(|(i, n)| self.render_node(i, n, selected == Some(i), theme, cx))
            .collect();
        div()
            .id("graph")
            .role(Role::List)
            .aria_label("세션 관계")
            .relative()
            .flex_1()
            .overflow_hidden()
            .on_scroll(cx.listener(Self::on_scroll))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds: Bounds<Pixels>, _, window, _| {
                        for stroke in paths {
                            stroke.paint(bounds.origin, window);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(nodes)
            .when_some(self.notice.clone(), |el, notice| {
                el.child(
                    div()
                        .absolute()
                        .left(px(MARGIN))
                        .bottom(px(8.0))
                        .text_size(px(12.0))
                        .text_color(color(theme.muted))
                        .child(notice),
                )
            })
    }

    fn on_screen(&self, node: &Placed) -> (f32, f32) {
        let (x, y) = origin(node);
        (x - f32::from(self.scroll.x), y - f32::from(self.scroll.y))
    }

    /// 같은 모양의 선을 한 경로로 묶어 그리기 횟수를 줄인다.
    fn strokes(&self, theme: Theme, width: f32, height: f32) -> Vec<Stroke> {
        let selected = self.selected_index();
        let mut strokes = vec![
            Stroke::new(theme.line, 0.9, 1.0, false),
            Stroke::new(theme.line, 0.9, 1.0, true),
            Stroke::new(theme.message, 0.22, 1.0, false),
            Stroke::new(theme.message, 0.8, 1.25, false),
            Stroke::new(theme.text, 0.9, 1.5, false),
            Stroke::new(theme.text, 0.9, 1.5, true),
            Stroke::new(theme.message, 1.0, 1.75, false),
        ];
        for (link, recent) in self.layout.links.iter().zip(&self.recent) {
            let (from, to) = (&self.layout.nodes[link.from], &self.layout.nodes[link.to]);
            let (a, b) = (self.on_screen(from), self.on_screen(to));
            let outside =
                |a: f32, b: f32, node: f32, view: f32| a.max(b) + node < 0.0 || a.min(b) > view;
            // 같은 열의 선은 노드 오른쪽으로 COLUMN 안에서 휜다.
            if outside(a.0, b.0, COLUMN, width) || outside(a.1, b.1, NODE_HEIGHT, height) {
                continue;
            }
            let touches = selected.is_some_and(|s| link.from == s || link.to == s);
            let dashed = link.certainty == Certainty::Inferred;
            let style = match (link.kind == LinkKind::Messaged, touches) {
                (true, true) => 6,
                (true, false) if *recent => 3,
                (true, false) => 2,
                (false, true) => 4 + usize::from(dashed),
                (false, false) => usize::from(dashed),
            };
            strokes[style]
                .curves
                .push(curve(link, from.depth, to.depth, a, b));
        }
        strokes
    }

    fn render_node(
        &self,
        index: usize,
        placed: &Placed,
        selected: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let node = &placed.node;
        let (x, y) = self.on_screen(placed);
        let run = node.agent == "orca-run";
        let folder = node
            .cwd
            .as_deref()
            .and_then(|c| c.rsplit('/').next())
            .unwrap_or("");
        let mut facts: Vec<String> = Vec::new();
        if run {
            facts.push(state_label(&node.state).to_owned());
        } else {
            facts.push(node.agent.trim_end_matches("-sub").to_owned());
            if !folder.is_empty() {
                facts.push(folder.to_owned());
            }
        }
        if placed.ended > 0 {
            facts.push(format!("끝남 {}", placed.ended));
        }
        let label = one_line(&node.label);
        let dim = if self.matches(placed) { 1.0 } else { 0.3 };
        let id = SharedString::from(format!("node-{}", node.address));
        let attention = tone(&node.state) == Tone::Attention;
        div()
            .id(id.clone())
            .role(Role::ListItem)
            .aria_label(SharedString::from(format!(
                "{label}, {}, {}",
                state_label(&node.state),
                facts.join(", ")
            )))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(NODE_WIDTH))
            .h(px(NODE_HEIGHT))
            .px(px(10.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(color(if selected { theme.text } else { theme.panel }))
            .bg(color(if selected {
                theme.selection
            } else {
                theme.panel
            }))
            .flex()
            .items_center()
            .gap(px(10.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if index < this.layout.nodes.len() {
                        this.select(index, window, cx);
                    }
                }),
            )
            .child(mark(&node.state, run, theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.0))
                            .line_height(px(18.0))
                            .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                            .text_color(color(if run { theme.muted } else { theme.text }))
                            .child(label),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .text_color(color(theme.muted))
                            .when(attention, |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_color(color(theme.attention))
                                        .child(state_label(&node.state).to_owned()),
                                )
                            })
                            .child(div().flex_1().min_w_0().truncate().child(facts.join("  "))),
                    ),
            )
            .with_animation(
                id,
                Animation::new(ENTER).with_easing(ease_out_quint()),
                move |el, t| el.opacity(t * dim),
            )
    }

    fn render_detail(&self, theme: Theme) -> Option<impl IntoElement + use<>> {
        if self.detail == Detail::Closed {
            return None;
        }
        let index = self.selected_index()?;
        let placed = &self.layout.nodes[index];
        let node = &placed.node;
        let mut facts = vec![
            ("상태", state_label(&node.state).to_owned()),
            ("종류", node.agent.clone()),
        ];
        if let Some(model) = &node.model {
            facts.push(("모델", model.clone()));
        }
        if let Some(cwd) = &node.cwd {
            facts.push(("폴더", cwd.clone()));
        }
        if let Some(pid) = node.pid {
            facts.push(("PID", pid.to_string()));
        }
        if placed.ended > 0 {
            facts.push(("끝난 상대", format!("{}개", placed.ended)));
        }

        let mut relations: Vec<&Link> = self
            .layout
            .links
            .iter()
            .filter(|l| l.from == index || l.to == index)
            .collect();
        relations.sort_by(|a, b| b.last_at.cmp(&a.last_at).then(b.count.cmp(&a.count)));
        let relations = relations.into_iter().map(|link| {
            let outgoing = link.from == index;
            let other = &self.layout.nodes[if outgoing { link.to } else { link.from }].node;
            let verb = match (link.kind, outgoing) {
                (LinkKind::Messaged, true) => format!("보냄 {}", link.count),
                (LinkKind::Messaged, false) => format!("받음 {}", link.count),
                (LinkKind::Spawned, true) => "띄움".into(),
                (LinkKind::Spawned, false) => "띄운 쪽".into(),
                (LinkKind::Coordinates, true) => "조정함".into(),
                (LinkKind::Coordinates, false) => "조정자".into(),
            };
            let mut note = link.last_at.as_deref().and_then(ago).unwrap_or_default();
            if link.certainty == Certainty::Inferred {
                note = "추정".into();
            }
            let ink = if link.kind == LinkKind::Messaged {
                theme.message
            } else {
                theme.muted
            };
            div()
                .flex()
                .gap(px(10.0))
                .line_height(px(22.0))
                .child(
                    div()
                        .w(px(64.0))
                        .flex_none()
                        .text_color(color(ink))
                        .child(verb),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(one_line(&other.label)),
                )
                .child(div().flex_none().text_color(color(theme.muted)).child(note))
        });

        let closing = self.detail == Detail::Closing;
        let animation = if closing {
            (
                "detail-leave",
                Animation::new(LEAVE).with_easing(ease_out_quint()),
            )
        } else {
            (
                "detail-enter",
                Animation::new(ENTER).with_easing(ease_out_quint()),
            )
        };
        Some(
            div()
                .id("detail")
                .role(Role::Group)
                .aria_label("세션 상세")
                .w(px(DETAIL))
                .h_full()
                .flex_none()
                .relative()
                .bg(color(theme.panel))
                .overflow_y_scroll()
                .p(px(20.0))
                .flex()
                .flex_col()
                .gap(px(16.0))
                .text_size(px(13.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .line_height(px(21.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(one_line(&node.label)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .children(facts.into_iter().map(|(name, value)| {
                            div()
                                .flex()
                                .gap(px(10.0))
                                .line_height(px(22.0))
                                .child(
                                    div()
                                        .w(px(64.0))
                                        .flex_none()
                                        .text_color(color(theme.muted))
                                        .child(name),
                                )
                                .child(div().flex_1().min_w_0().child(value))
                        })),
                )
                .child(div().flex().flex_col().children(relations))
                .with_animation(animation.0, animation.1, move |el, t| {
                    let shown = if closing { 1.0 - t } else { t };
                    el.opacity(shown).left(px(12.0 * (1.0 - shown)))
                }),
        )
    }

    fn render_palette(&self, theme: Theme) -> Option<impl IntoElement + use<>> {
        let current = self.palette?;
        let commands = self.commands();
        let empty = commands.is_empty();
        Some(
            div()
                .id("commands")
                .role(Role::ListBox)
                .aria_label("명령")
                .absolute()
                .left(px(MARGIN - 10.0))
                .bottom(px(BOTTOM + 4.0))
                .w(px(360.0))
                .p(px(6.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(color(theme.line))
                .bg(color(theme.panel))
                .text_size(px(13.0))
                .children(commands.into_iter().enumerate().map(|(i, c)| {
                    div()
                        .flex()
                        .justify_between()
                        .px(px(10.0))
                        .line_height(px(28.0))
                        .rounded(px(5.0))
                        .when(i == current, |el| el.bg(color(theme.selection)))
                        .child(c.label)
                        .child(
                            div()
                                .text_color(color(theme.muted))
                                .child(command::key_label(c.key)),
                        )
                }))
                .when(empty, |el| {
                    el.child(
                        div()
                            .px(px(10.0))
                            .line_height(px(28.0))
                            .text_color(color(theme.muted))
                            .child("맞는 명령이 없음"),
                    )
                })
                .with_animation(
                    "commands-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }

    fn render_bottom(&self, theme: Theme) -> impl IntoElement {
        let mut hints: Vec<(String, &str)> = Vec::new();
        if self.palette.is_some() {
            for (key, label) in [("up", "이동"), ("enter", "실행"), ("escape", "닫기")] {
                let key = if key == "up" {
                    "↑↓".into()
                } else {
                    command::key_label(key)
                };
                hints.push((key, label));
            }
        } else {
            // 방향키는 하나로 묶어 보여준다.
            let is_arrow = |c: &&command::Command| ["up", "down", "left", "right"].contains(&c.key);
            let usable = || COMMANDS.iter().filter(|c| (c.when)(self));
            let arrows: String = usable()
                .filter(is_arrow)
                .map(|c| command::key_label(c.key))
                .collect();
            if !arrows.is_empty() {
                hints.push((arrows, "이동"));
            }
            hints.extend(
                usable()
                    .filter(|c| !is_arrow(c) && c.key != "cmd-q")
                    .map(|c| (command::key_label(c.key), c.label)),
            );
        }
        div()
            .h(px(BOTTOM))
            .flex_none()
            .px(px(MARGIN))
            .pt(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .border_t_1()
            .border_color(color(theme.selection))
            .child(
                div()
                    .text_size(px(15.0))
                    .line_height(px(24.0))
                    .child(self.input.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap(px(18.0))
                    .text_size(px(12.0))
                    .text_color(color(theme.muted))
                    .children(
                        hints
                            .into_iter()
                            .map(|(key, label)| div().flex().gap(px(6.0)).child(key).child(label)),
                    ),
            )
    }
}

impl Focusable for Jihwi {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for Jihwi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self
            .theme
            .unwrap_or_else(|| Theme::for_appearance(window.appearance()));
        let placeholder = if self.palette.is_some() {
            "명령 찾기"
        } else {
            "세션 찾기"
        };
        self.input
            .update(cx, |input, _| input.dress(placeholder, theme));
        div()
            .key_context("Jihwi")
            .on_action(cx.listener(|this, _: &MoveUp, window, cx| this.step(Step::Up, window, cx)))
            .on_action(
                cx.listener(|this, _: &MoveDown, window, cx| this.step(Step::Down, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &MoveLeft, window, cx| this.step(Step::Left, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &MoveRight, window, cx| this.step(Step::Right, window, cx)),
            )
            .on_action(cx.listener(Self::open))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::next_attention))
            .on_action(cx.listener(Self::show_commands))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(".SystemUIFont")
            .bg(color(theme.background))
            .text_color(color(theme.text))
            .child(self.render_top(theme))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_graph(theme, window, cx))
                    .children(self.render_detail(theme)),
            )
            .child(self.render_bottom(theme))
            .children(self.render_palette(theme))
    }
}

struct Stroke {
    hex: u32,
    opacity: f32,
    width: f32,
    dashed: bool,
    curves: Vec<[Point<Pixels>; 4]>,
}

impl Stroke {
    fn new(hex: u32, opacity: f32, width: f32, dashed: bool) -> Self {
        Self {
            hex,
            opacity,
            width,
            dashed,
            curves: Vec::new(),
        }
    }

    fn paint(self, origin: Point<Pixels>, window: &mut Window) {
        if self.curves.is_empty() {
            return;
        }
        let mut builder = PathBuilder::stroke(px(self.width));
        if self.dashed {
            builder = builder.dash_array(&[px(4.0), px(4.0)]);
        }
        for [start, a, b, end] in self.curves {
            builder.move_to(origin + start);
            builder.cubic_bezier_to(origin + end, origin + a, origin + b);
        }
        if let Ok(path) = builder.build() {
            window.paint_path(path, color(self.hex).opacity(self.opacity));
        }
    }
}

fn origin(node: &Placed) -> (f32, f32) {
    (
        MARGIN - 10.0 + node.depth as f32 * COLUMN,
        MARGIN / 2.0 + node.row * ROW,
    )
}

/// 다른 열은 S자로 잇고, 같은 열은 오른쪽으로 휘게 잇는다.
fn curve(
    link: &Link,
    from_depth: usize,
    to_depth: usize,
    a: (f32, f32),
    b: (f32, f32),
) -> [Point<Pixels>; 4] {
    // 메시지 선은 같은 두 노드의 계층 선과 겹치지 않게 조금 내린다.
    let shift = if link.kind == LinkKind::Messaged {
        6.0
    } else {
        0.0
    };
    let middle = NODE_HEIGHT / 2.0 + shift;
    let p = |x: f32, y: f32| point(px(x), px(y));
    let (ay, by) = (a.1 + middle, b.1 + middle);
    if from_depth == to_depth {
        let edge = a.0 + NODE_WIDTH;
        let bend = edge + 18.0 + ((ay - by).abs() * 0.12).min(36.0);
        return [p(edge, ay), p(bend, ay), p(bend, by), p(edge, by)];
    }
    let (start, end) = if from_depth < to_depth {
        (a.0 + NODE_WIDTH, b.0)
    } else {
        (a.0, b.0 + NODE_WIDTH)
    };
    let half = (start + end) / 2.0;
    [p(start, ay), p(half, ay), p(half, by), p(end, by)]
}

/// 상태를 색과 모양으로 함께 구분한다.
fn mark(state: &str, run: bool, theme: Theme) -> impl IntoElement {
    let base = div().flex_none();
    if run {
        return base.w(px(8.0)).h(px(2.0)).bg(color(theme.muted));
    }
    match tone(state) {
        Tone::Attention => base
            .size(px(9.0))
            .rounded(px(1.5))
            .bg(color(theme.attention)),
        Tone::Active => base.size(px(8.0)).rounded_full().bg(color(theme.active)),
        Tone::Idle => base
            .size(px(8.0))
            .rounded_full()
            .border_1()
            .border_color(color(theme.muted)),
        Tone::Unknown => base
            .size(px(4.0))
            .mx(px(2.0))
            .rounded_full()
            .bg(color(theme.muted)),
    }
}

fn one_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}
