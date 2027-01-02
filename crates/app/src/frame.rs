//! 창의 뼈대. 왼쪽 메뉴와 세션 목록, 머리말, 입력 카드, 새 작업의 가운데 배치를 그린다.

use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Role, SharedString, Window, div, prelude::*, px,
    svg,
};
use jihwi_core::{budget::BudgetState, session::Provider};

use crate::{
    command::{self, Crew, Dismiss, Flows, Inbox, NewWork, Open, OpenSettings, ShowCommands},
    crew_map::is_group,
    theme::{Theme, Tone, color, tone},
    view::{ActionOf, Detail, Jihwi, mark, one_line},
    work::{Mode, Purpose},
};

pub(crate) const SIDE: f32 = 256.0;
/// 글이 너무 길게 늘어나지 않는 너비
pub(crate) const COLUMN: f32 = 780.0;

/// 24칸 격자에 그린 선 그림
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Icon {
    New,
    Map,
    Flow,
    Inbox,
    Plus,
    Terminal,
    Person,
    Wrench,
    Split,
    Play,
    Flag,
    Shield,
    Merge,
    Bot,
    Search,
    Settings,
    Send,
    Close,
    Chat,
    Layers,
    Plug,
    Eye,
    Branch,
    Clock,
}

impl Icon {
    fn path(self) -> &'static str {
        match self {
            Icon::New => {
                "M12 4H6a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-6M18.5 3.5l2 2L12 14l-3 1 1-3z"
            }
            Icon::Map => "M3 9h6v6H3zM15 3h6v6h-6zM15 15h6v6h-6zM9 12h3M12 6v12M12 6h3M12 18h3",
            Icon::Flow => "M8 3h8v5H8zM3 16h7v5H3zM14 16h7v5h-7zM12 8v4M6.5 16v-4h11v4",
            Icon::Plus => "M12 5v14M5 12h14",
            Icon::Terminal => "M4 5h16v14H4zM7.5 9.5L10 12l-2.5 2.5M12.5 15h4",
            Icon::Person => {
                "M12 4a4 4 0 1 0 0 8a4 4 0 0 0 0-8M4.5 20c.8-4 3.8-5.5 7.5-5.5s6.7 1.5 7.5 5.5"
            }
            Icon::Wrench => "M14.5 5.5l4 4L8 20H4v-4zM12.5 7.5l4 4",
            Icon::Split => "M12 3l6.5 6.5L12 16 5.5 9.5zM12 16v5M9.5 9.5h5",
            Icon::Play => "M8 5l11 7-11 7z",
            Icon::Flag => "M6 21V4h12l-2.5 4L18 12H6",
            Icon::Shield => {
                "M12 3.5l7.5 3v5c0 4.5-3 7.5-7.5 9-4.5-1.5-7.5-4.5-7.5-9v-5zM9 12l2.2 2.2L15.2 10"
            }
            Icon::Merge => "M7 4v16M7 6c0 6 10 4 10 10v4M14 17l3 3 3-3",
            Icon::Inbox => "M4 13l3-8h10l3 8v6H4zM4 13h5l1 3h4l1-3h5",
            Icon::Bot => "M5 9h14v10H5zM12 9V5M9 13v2M15 13v2M2.5 13v3M21.5 13v3M11 4.5h2",
            Icon::Search => "M10.5 4a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13M15.5 15.5L20 20",
            Icon::Settings => {
                "M4 7h9M17 7h3M4 17h3M11 17h9M15 5a2 2 0 1 0 0 4a2 2 0 0 0 0-4M9 15a2 2 0 1 0 0 4a2 2 0 0 0 0-4"
            }
            Icon::Send => "M12 19V5M6 11l6-6 6 6",
            Icon::Close => "M6 6l12 12M18 6L6 18",
            Icon::Chat => "M4 5h16v11H10l-4 4v-4H4zM8 9h8M8 12.5h5",
            Icon::Layers => "M12 4l9 4.5-9 4.5-9-4.5zM3 13l9 4.5 9-4.5",
            Icon::Plug => "M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4",
            Icon::Branch => {
                "M7 4a2 2 0 1 0 0 4a2 2 0 0 0 0-4M7 16a2 2 0 1 0 0 4a2 2 0 0 0 0-4M17 5a2 2 0 1 0 0 4a2 2 0 0 0 0-4M7 8v8M17 9c0 4-10 2-10 7"
            }
            Icon::Clock => "M12 4a8 8 0 1 0 0 16a8 8 0 0 0 0-16M12 8v4l3 2",
            Icon::Eye => {
                "M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12M12 9.5a2.5 2.5 0 1 0 0 5a2.5 2.5 0 0 0 0-5"
            }
        }
    }
}

pub(crate) fn icon(icon: Icon, size: f32, ink: u32) -> impl IntoElement + use<> {
    drawing(icon.path(), size, ink)
}

pub(crate) fn drawing(path: &str, size: f32, ink: u32) -> impl IntoElement + use<> {
    let data = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="{path}"/></svg>"##
    );
    svg()
        .data(data.as_bytes())
        .flex_none()
        .size(px(size))
        .text_color(color(ink))
}

/// 바탕에서 살짝 떠 보이는 묶음
pub(crate) fn card(theme: Theme) -> gpui::Div {
    div()
        .rounded(px(12.0))
        .border_1()
        .border_color(color(theme.border))
        .bg(color(theme.panel))
        .shadow_sm()
}

/// 왼쪽 메뉴의 한 줄
pub(crate) fn entry(
    id: impl Into<gpui::ElementId>,
    shape: Icon,
    label: &'static str,
    current: bool,
    theme: Theme,
) -> gpui::Stateful<gpui::Div> {
    let ink = if current { theme.text } else { theme.muted };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .debug_selector(|| label.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(10.0))
        .h(px(30.0))
        .px(px(10.0))
        .rounded(px(7.0))
        .cursor_pointer()
        .text_color(color(ink))
        .when(current, |el| {
            el.bg(color(theme.selection))
                .font_weight(FontWeight::MEDIUM)
        })
        .hover(|el| el.bg(color(theme.selection)).text_color(color(theme.text)))
        .child(icon(shape, 16.0, ink))
}

/// 한도를 적은 글에서 쓴 비율을 찾는다.
fn used(note: &str) -> Option<u64> {
    let before = note.split_once('%')?.0;
    before.rsplit(' ').next()?.parse().ok()
}

impl Jihwi {
    /// 새 작업을 적거나 할 일이 아직 없어 입력 카드를 가운데 두는지
    pub(crate) fn centered(&self) -> bool {
        matches!(self.works.mode, Mode::Compose | Mode::Draft(_))
            || (self.browsing() && !self.has_nodes() && self.detail == Detail::Closed)
    }

    /// 승인, 봇, 워크플로우처럼 본문 전체를 쓰는 화면인지. 저장하지 않은 제안은 메뉴를 눌러야 버린다.
    pub(crate) fn on_page(&self) -> bool {
        self.in_inbox()
            || self.in_crew()
            || self.bot_open()
            || self.in_flows() && self.flows.proposal.is_none() && self.flows.thinking.is_none()
    }

    /// 다른 화면을 바로 열 수 있게 보던 화면을 닫는다. 닫지 못했으면 false를 돌린다.
    pub(crate) fn leave_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        !self.on_page() || self.go_home(window, cx)
    }

    /// 하던 화면을 닫고 세션 지도로 돌아간다. 적던 것을 저장하지 못하면 그대로 두고 false를 돌린다.
    pub(crate) fn go_home(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let kept = match self.in_flows() {
            true => self.keep_flow_field(window, cx),
            false => !self.in_crew() || self.keep_field(window, cx),
        };
        if !kept {
            return false;
        }
        let typed = match &self.works.mode {
            Mode::Compose => self.input.read(cx).text().to_owned(),
            Mode::Draft(draft) => draft.prompt.clone(),
            _ => String::new(),
        };
        if !typed.trim().is_empty() {
            self.unsent = typed;
        }
        for _ in 0..8 {
            if self.browsing() && self.detail != Detail::Open && self.palette.is_none() {
                break;
            }
            self.dismiss(&Dismiss, window, cx);
        }
        self.aimed = false;
        self.clear_input(window, cx);
        cx.notify();
        true
    }

    fn go(&mut self, action: ActionOf, window: &mut Window, cx: &mut Context<Self>) {
        if (!self.browsing() || self.palette.is_some()) && !self.go_home(window, cx) {
            return;
        }
        window.dispatch_action(action(), cx);
    }

    pub(crate) fn render_sidebar(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let shell = div()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("메뉴")
            .flex_none()
            .w(px(SIDE))
            .h_full()
            .flex()
            .flex_col()
            .bg(color(theme.sidebar))
            .border_r_1()
            .border_color(color(theme.border))
            .text_size(px(13.0))
            // 창을 닫는 단추가 놓이는 자리
            .child(drag_area().flex_none().h(px(46.0)).w_full());
        if let Mode::Settings(at) = self.works.mode {
            return shell
                .child(self.render_settings_menu(at, theme, cx))
                .into_any_element();
        }
        let asks = self.waits().len();
        let later = self.works.settings.later.len();
        let home = self.browsing() && self.detail != Detail::Open && self.palette.is_none();
        let menu: [(Icon, &'static str, &'static str, bool, Option<ActionOf>); 6] = [
            (
                Icon::New,
                "새 작업",
                "cmd-n",
                matches!(self.works.mode, Mode::Compose | Mode::Draft(_)),
                Some(|| Box::new(NewWork)),
            ),
            (
                Icon::Search,
                "명령 찾기",
                "cmd-k",
                self.palette.is_some(),
                { Some(|| Box::new(ShowCommands)) },
            ),
            (Icon::Inbox, "승인", "cmd-i", self.in_inbox(), {
                Some(|| Box::new(Inbox))
            }),
            (Icon::Map, "세션 지도", "", home, None),
            (Icon::Flow, "워크플로우", "cmd-r", self.in_flows(), {
                Some(|| Box::new(Flows))
            }),
            (
                Icon::Bot,
                "봇",
                "cmd-shift-b",
                self.in_crew() || self.bot_open(),
                Some(|| Box::new(Crew)),
            ),
        ];
        let menu = menu
            .into_iter()
            .map(|(shape, label, key, current, action)| {
                let count = match shape {
                    Icon::Inbox => asks,
                    _ => 0,
                };
                let later = match shape {
                    Icon::Inbox => later,
                    _ => 0,
                };
                let count = (count > 0).then_some(count);
                entry(label, shape, label, current, theme)
                    .on_click(cx.listener(move |this, _, window, cx| match action {
                        Some(action) => this.go(action, window, cx),
                        None => {
                            this.go_home(window, cx);
                        }
                    }))
                    .child(div().flex_1().child(label))
                    .child(match count {
                        Some(count) => div()
                            .px(px(6.0))
                            .rounded_full()
                            .bg(color(theme.attention))
                            .text_color(color(theme.panel))
                            .text_size(px(12.0))
                            .child(count.to_string()),
                        None => div()
                            .text_size(px(12.0))
                            .text_color(color(theme.muted))
                            .child(match key {
                                _ if later > 0 => format!("차례 대기 {later}"),
                                "" => String::new(),
                                key => command::key_label(key),
                            }),
                    })
            });
        let settings = entry("open-settings", Icon::Settings, "설정", false, theme)
            .on_click(cx.listener(|this, _, window, cx| {
                this.go(|| Box::new(OpenSettings), window, cx);
            }))
            .child(div().flex_1().child("설정"))
            .child(div().text_size(px(12.0)).child(command::key_label("cmd-,")));
        shell
            .child(
                div()
                    .flex_none()
                    .px(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .children(menu),
            )
            .child(match self.in_flows() {
                true => self.render_flow_list(theme, cx).into_any_element(),
                false => self.render_sessions(theme, cx),
            })
            .child(self.render_usage(theme))
            .child(div().flex_none().p(px(8.0)).child(settings))
            .into_any_element()
    }

    /// 폴더마다 묶은 세션. 쉬는 세션은 접어 두되 고른 것과 답이 온 것은 보인다.
    fn render_sessions(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected_index();
        let finding = self.finding();
        let mut folders: Vec<(String, Vec<AnyElement>)> = Vec::new();
        let mut resting = 0;
        for (index, placed) in self.layout.nodes.iter().enumerate() {
            let node = &placed.node;
            if is_group(node) || (finding && !self.matches(placed)) {
                continue;
            }
            let quiet = matches!(tone(&node.state), Tone::Idle | Tone::Unknown)
                && node.state != "cut"
                && !self.answered.contains(&node.address)
                && !self.troubles.contains_key(&node.address)
                && !self.picked.contains(&node.address);
            if quiet && !finding && selected != Some(index) {
                resting += 1;
                if !self.show_resting {
                    continue;
                }
            }
            let folder = self.place_name(node).unwrap_or_else(|| "폴더 없음".into());
            let held = self.aimed || self.detail == Detail::Open;
            let current = selected == Some(index) && held && !self.centered();
            let item = self.render_session(index, current, theme, cx);
            match folders.iter_mut().find(|(name, _)| *name == folder) {
                Some((_, items)) => items.push(item),
                None => folders.push((folder, vec![item])),
            }
        }
        let small = || {
            div()
                .px(px(10.0))
                .h(px(24.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(color(theme.muted))
        };
        let empty = folders.is_empty() && resting == 0;
        div()
            .id("sessions")
            .role(Role::List)
            .aria_label("세션 목록")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .mt(px(14.0))
            .px(px(8.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .children(folders.into_iter().map(|(name, items)| {
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .pb(px(8.0))
                    .child(small().child(div().truncate().child(name)))
                    .children(items)
            }))
            .when(empty, |el| {
                el.child(small().child(match finding {
                    true => "맞는 세션이 없음",
                    false => "아직 세션이 없음",
                }))
            })
            .when(resting > 0, |el| {
                el.child(
                    small()
                        .id("resting")
                        .role(Role::Button)
                        .aria_label("쉬는 세션 펼치기, 접기")
                        .flex_none()
                        .justify_between()
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(|el| el.text_color(color(theme.text)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_resting = !this.show_resting;
                            cx.notify();
                        }))
                        .child("쉬는 세션")
                        .child(format!(
                            "{resting}  {}",
                            if self.show_resting {
                                "접기"
                            } else {
                                "펼치기"
                            }
                        )),
                )
            })
            .into_any_element()
    }

    fn render_session(
        &self,
        index: usize,
        selected: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node = &self.layout.nodes[index].node;
        let label = one_line(&node.label);
        let status = self.progress_label(node);
        let picked = self.picked.contains(&node.address);
        div()
            .id(SharedString::from(format!("session-{}", node.address)))
            .role(Role::ListItem)
            .aria_label(SharedString::from(format!("{label}, {status}")))
            .debug_selector(|| format!("session-{}", node.address))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(30.0))
            .px(px(10.0))
            .rounded(px(7.0))
            .cursor_pointer()
            .when(selected, |el| el.bg(color(theme.selection)))
            .when(picked, |el| {
                el.border_1().border_color(color(theme.attention))
            })
            .hover(|el| el.bg(color(theme.selection)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    let plain = !event.modifiers.platform && !this.bot_open();
                    let away = !this.browsing() || this.palette.is_some();
                    if plain && away && !this.go_home(window, cx) {
                        return;
                    }
                    this.press_node(index, event, window, cx);
                    // 목록에서는 한 번만 눌러도 연다.
                    if plain && this.browsing() && this.detail != Detail::Open {
                        this.clear_input(window, cx);
                        this.open(&Open, window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    if !this.browsing() && !this.go_home(window, cx) {
                        return;
                    }
                    this.menu_of(index, event.position, window, cx)
                }),
            )
            .child(self.render_node_icon(node, 16.0, theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                    .child(label),
            )
            .child(mark(self.mark_of(node), &node.state, self.glow, theme))
            .into_any_element()
    }

    /// 구독마다 쓴 만큼과 초기화까지 남은 기간
    fn render_usage(&self, theme: Theme) -> impl IntoElement + use<> {
        let muted = color(theme.muted);
        let lines = self.budgets.iter().map(|b| {
            let connected = Provider::named(&b.name)
                .is_none_or(|provider| self.works.settings.connected(provider));
            let note = b.note.clone().unwrap_or_default();
            let percent = used(&note).filter(|_| connected);
            let (label, short) = match b.state {
                _ if !connected => ("연결 해제", false),
                BudgetState::Ample => ("여유", false),
                BudgetState::Normal => ("보통", false),
                BudgetState::Low => ("부족", true),
                BudgetState::Exhausted => ("소진", true),
                BudgetState::Unknown => ("알 수 없음", false),
            };
            let ink = if short { theme.attention } else { theme.muted };
            let left = note.split(", ").nth(1).unwrap_or(&note).to_owned();
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(div().child(b.name.clone()))
                        .child(div().text_color(color(ink)).child(match percent {
                            Some(p) => format!("{label} {p}%"),
                            None => label.to_owned(),
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(muted)
                                .when(connected, |el| el.child(left)),
                        ),
                )
                .children(percent.map(|p| {
                    div()
                        .h(px(3.0))
                        .w_full()
                        .rounded_full()
                        .bg(color(theme.border))
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .w(gpui::relative(p.min(100) as f32 / 100.0))
                                .bg(color(ink)),
                        )
                }))
        });
        div()
            .flex_none()
            .mx(px(8.0))
            .px(px(10.0))
            .pt(px(12.0))
            .border_t_1()
            .border_color(color(theme.border))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .text_size(px(12.0))
            .line_height(px(14.0))
            .children(lines)
    }

    /// 지금 보는 곳의 이름
    pub(crate) fn place(&self) -> (String, Option<String>) {
        match &self.works.mode {
            Mode::Settings(at) => return ("설정".into(), Some(self.settings_place(*at).into())),
            Mode::Flows => return ("워크플로우".into(), None),
            Mode::Inbox => return ("승인".into(), None),
            Mode::Crew | Mode::Bot { .. } => return ("봇".into(), None),
            Mode::Compose | Mode::Draft(_) => return ("새 작업".into(), None),
            _ => {}
        }
        match self.selected_node().filter(|_| self.detail == Detail::Open) {
            Some(node) => {
                let folder = node.cwd.as_deref().and_then(|c| c.rsplit('/').next());
                let folder = folder.filter(|f| !f.is_empty()).unwrap_or("세션");
                (folder.to_owned(), Some(one_line(&node.label)))
            }
            None => ("세션 지도".into(), None),
        }
    }

    pub(crate) fn render_path(&self, theme: Theme) -> impl IntoElement + use<> {
        let (first, second) = self.place();
        let deep = second.is_some();
        drag_area()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(13.0))
            .child(
                div()
                    .flex_none()
                    .when(deep, |el| el.text_color(color(theme.muted)))
                    .when(!deep, |el| el.font_weight(FontWeight::MEDIUM))
                    .child(first),
            )
            .children(second.map(|second| {
                div()
                    .flex()
                    .min_w_0()
                    .gap(px(8.0))
                    .child(div().text_color(color(theme.muted)).child("/"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(second),
                    )
            }))
    }

    /// 새 작업의 제목과 입력 카드
    pub(crate) fn render_hero(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.centered() {
            return None;
        }
        let folder = match &self.works.mode {
            Mode::Draft(draft) => draft
                .cwd()
                .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned())),
            _ => None,
        };
        let title = match folder {
            Some(folder) => format!("{folder} 폴더에서 시작할까요?"),
            None => "무엇을 맡길까요?".into(),
        };
        let about = match self.works.mode {
            Mode::Draft(_) => "폴더, 모델, 권한을 확인하고 시작하세요",
            _ => "할 일을 적으면 폴더와 모델을 고르는 화면으로 넘어갑니다",
        };
        Some(
            div()
                .id("hero")
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_y_scroll()
                .px(px(32.0))
                .flex()
                .flex_col()
                .items_center()
                .child(div().flex_1().max_h(px(150.0)).min_h(px(20.0)))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(26.0))
                        .line_height(px(36.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(
                    div()
                        .flex_none()
                        .mt(px(4.0))
                        .mb(px(22.0))
                        .text_size(px(13.0))
                        .text_color(color(theme.muted))
                        .child(about),
                )
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .max_w(px(COLUMN))
                        .pb(px(24.0))
                        .child(match self.render_draft(theme, cx) {
                            Some(draft) => draft.into_any_element(),
                            None => self.render_card(theme, cx).into_any_element(),
                        }),
                ),
        )
    }

    /// 입력한 글을 보내는 둥근 단추. `↩`와 같다.
    pub(crate) fn render_send(
        &self,
        label: &'static str,
        theme: Theme,
    ) -> impl IntoElement + use<> {
        div()
            .id("send")
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .size(px(28.0))
            .rounded_full()
            .bg(color(theme.text))
            .cursor_pointer()
            .hover(|el| el.opacity(0.85))
            .flex()
            .items_center()
            .justify_center()
            .on_click(|_, window, cx| window.dispatch_action(Box::new(Open), cx))
            .child(icon(Icon::Send, 16.0, theme.panel))
    }

    /// 입력줄과 지금 쓸 수 있는 키를 담은 카드
    pub(crate) fn render_card(&self, theme: Theme, cx: &Context<Self>) -> impl IntoElement + use<> {
        let purpose = self.purpose();
        // 찾거나 고르는 화면에서는 적은 글이 있을 때만 보낼 것이 있다.
        let sends = match purpose {
            _ if self.field_lifted() => false,
            Purpose::Compose | Purpose::Instruct | Purpose::Bot => true,
            Purpose::Find | Purpose::EditStep | Purpose::EditCheck | Purpose::Flows => {
                !self.query.is_empty()
            }
            _ => false,
        };
        let mode_badge = (!self.field_lifted())
            .then(|| match purpose {
                Purpose::Find if self.is_new_work() => Some(("새 작업", theme.accent)),
                Purpose::Find => Some(("찾기 · 새 작업", theme.muted)),
                Purpose::Instruct => Some(("채팅", theme.message)),
                Purpose::Bot => Some(("전체에 묻기", theme.message)),
                Purpose::Flows => Some((self.flows_badge(), theme.find)),
                Purpose::Processes if self.builds_open() => Some(("폴더 찾기", theme.muted)),
                Purpose::Processes => Some(("프로세스 찾기", theme.muted)),
                Purpose::Connect => Some(("연결 대상 찾기", theme.message)),
                Purpose::EditStep => Some(("단계 수정", theme.accent)),
                Purpose::EditCheck => Some(("완료 명령", theme.accent)),
                _ => None,
            })
            .flatten();
        card(theme)
            .w_full()
            .px(px(14.0))
            .pt(px(12.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .when_some(mode_badge, |el, (label, ink)| {
                        el.child(
                            div()
                                .debug_selector(move || format!("mode-{label}"))
                                .flex_none()
                                .mt(px(2.0))
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(color(ink).opacity(0.14))
                                .text_size(px(11.0))
                                .line_height(px(16.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(color(ink))
                                .child(label),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(16.0))
                            .line_height(px(24.0))
                            // 명령 창이나 확인창이 떠 있으면 입력줄은 그 안에 있다.
                            .map(|el| match self.field_lifted() {
                                true => el
                                    .h(px(24.0))
                                    .text_color(color(theme.muted))
                                    .when(self.field_in_ask(), |el| {
                                        el.child("위에서 허용하거나 거부하세요")
                                    })
                                    .when(self.field_in_flow(), |el| {
                                        el.child(self.flow_field_note())
                                    }),
                                false => el.child(self.input.clone()),
                            }),
                    ),
            )
            .child(
                div()
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .when(self.palette.is_none() && !self.in_dialog(), |el| {
                        el.child(self.render_hints(theme, cx))
                    })
                    .when(sends, |el| el.child(self.render_send("보내기", theme))),
            )
    }
}

/// 끌면 창이 움직이고 두 번 누르면 macOS 설정대로 커지거나 접힌다.
fn drag_area() -> gpui::Div {
    div().on_mouse_down(MouseButton::Left, |event, window, _| {
        if event.click_count == 2 {
            window.titlebar_double_click();
        } else {
            window.start_window_move();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::used;

    #[test]
    fn usage_is_read_from_the_note() {
        assert_eq!(used("주간 48% 씀, 초기화까지 5일 남음"), Some(48));
        assert_eq!(used("읽지 못함"), None);
    }
}
