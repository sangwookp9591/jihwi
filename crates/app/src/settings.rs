//! 설정 화면. 위아래로 항목을 고르고 좌우로 값을 바꾼다. 바꾸면 바로 저장한다.

use std::{collections::HashMap, path::PathBuf};

use anyhow::Result;
use gpui::{
    Animation, AnimationExt, Context, FontWeight, Role, Window, div, ease_out_quint, prelude::*, px,
};
use jihwi_core::{
    budget::BudgetState,
    routing::{Need, ResourceContext, Route, Rules},
    session::{Choice, Grant, Provider},
    settings::{Settings, WhenFull},
};

use crate::{
    command::{Dismiss, OpenSettings},
    frame::{COLUMN, Icon, card, entry},
    manner::{METHODS, method_about, method_name},
    theme::{Theme, Tone, color, tone},
    view::{Jihwi, LEAVE},
    work::Mode,
};

const LIMITS: [u64; 5] = [50, 60, 70, 80, 90];
const MAX_SESSIONS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Model,
    Effort,
    Method,
    Grant,
    WhenFull,
    Limit,
    Wide,
    Sessions,
    Provider(Provider),
    Hidden,
}

const ITEMS: [Item; 12] = [
    Item::Model,
    Item::Effort,
    Item::Method,
    Item::Grant,
    Item::WhenFull,
    Item::Limit,
    Item::Wide,
    Item::Sessions,
    Item::Provider(Provider::Claude),
    Item::Provider(Provider::Codex),
    Item::Provider(Provider::Agy),
    Item::Hidden,
];

/// 왼쪽 메뉴의 묶음과 그 첫 항목
const PARTS: [(&str, &str, Icon, usize); 5] = [
    (
        "새 작업",
        "새 작업을 열었을 때 골라져 있는 값입니다.",
        Icon::New,
        0,
    ),
    (
        "대화 길이",
        "대화가 길어졌을 때 어떻게 할지 정합니다.",
        Icon::Chat,
        4,
    ),
    (
        "동시 실행",
        "나눈 작업이 한꺼번에 쓰는 세션 수입니다.",
        Icon::Layers,
        7,
    ),
    (
        "구독",
        "읽고 쓸 CLI를 고릅니다. 로그인은 각 CLI가 맡습니다.",
        Icon::Plug,
        8,
    ),
    ("화면", "보이는 세션을 정합니다.", Icon::Eye, 11),
];

fn part_of(at: usize) -> usize {
    PARTS.iter().rposition(|p| p.3 <= at).unwrap_or(0)
}

fn switch(on: bool, theme: Theme) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(34.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded_full()
        .flex()
        .bg(color(if on { theme.accent } else { theme.line }))
        .when(on, |el| el.justify_end())
        .child(div().size(px(16.0)).rounded_full().bg(gpui::white()))
}

fn turn(at: usize, by: isize, count: usize) -> usize {
    (at as isize + by).rem_euclid(count.max(1) as isize) as usize
}

impl Jihwi {
    pub fn settings(&self) -> &Settings {
        &self.works.settings
    }

    /// 저장된 설정을 읽고, 바꿀 때마다 같은 파일에 쓴다.
    pub fn load_settings(&mut self, path: PathBuf) {
        match Settings::load(&path) {
            Ok(settings) => self.works.settings = settings,
            Err(e) => {
                self.settings_unread = true;
                self.works.warning = Some(format!("{e:#}. 기본값을 씁니다"));
            }
        }
        match Rules::load(&path.with_file_name("routing.toml")) {
            Ok(rules) => self.works.rules = rules,
            Err(e) => self.works.warning = Some(format!("{e:#}. 기본 규칙을 씁니다")),
        }
        self.settings_file = Some(path);
    }

    pub(crate) fn open_settings(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.browsing() {
            self.works.mode = Mode::Settings(0);
            self.clear_input(window, cx);
            cx.notify();
        }
    }

    /// 연결된 구독의 모델과 전체 목록에서의 자리
    pub(crate) fn usable(&self) -> Vec<(usize, &Choice)> {
        let models = self.works.models.iter().enumerate();
        models
            .filter(|(_, m)| self.works.settings.connected(m.provider))
            .collect()
    }

    pub(crate) fn next_model(&self, from: usize, by: isize) -> Option<usize> {
        let usable = self.usable();
        let at = usable.iter().position(|(i, _)| *i == from);
        let next = at.map_or(0, |at| turn(at, by, usable.len()));
        usable.get(next).map(|(i, _)| *i)
    }

    /// 설정한 모델이 있으면 그것을, 없으면 할 일과 남은 사용량에 맞는 것을 고른다.
    pub(crate) fn choose_model(&self, task: &str) -> Option<Route> {
        self.choose(&self.works.rules.guess(task))
    }

    pub(crate) fn resource_context(&self) -> ResourceContext {
        let mut active_by_provider: HashMap<Provider, usize> = HashMap::new();
        for placed in &self.layout.nodes {
            if placed.node.agent == "orca-run" || tone(&placed.node.state) != Tone::Active {
                continue;
            }
            if let Some(provider) = Provider::of(&placed.node.address) {
                *active_by_provider.entry(provider).or_insert(0) += 1;
            }
        }
        ResourceContext {
            pressure: self.metrics.host.pressure(),
            active_by_provider,
        }
    }

    /// 써도 되는 모델이 하나도 없으면 `None`이다. 그때는 사람이 직접 고른다.
    pub(crate) fn choose(&self, need: &Need) -> Option<Route> {
        let usable = self.usable();
        let settings = &self.works.settings;
        if let Some(wanted) = &settings.model
            && let Some((model, choice)) = usable.iter().find(|(_, m)| m.model == *wanted)
        {
            let effort = settings.effort.as_ref();
            let effort = effort.and_then(|e| choice.efforts.iter().position(|x| x == e));
            return Some(Route {
                model: *model,
                effort: effort.unwrap_or_else(|| choice.default_effort()),
                reason: "설정한 기본 모델".into(),
            });
        }
        let models = self.usable_models();
        let (rules, budgets, resources) = (
            &self.works.rules,
            self.budget_states(),
            self.resource_context(),
        );
        let mut route = rules
            .route_with_resources(need, &models, &budgets, &resources)
            .or_else(|| {
                let model = models
                    .iter()
                    .position(|m| rules.allows(need, m, &budgets))?;
                Some(Route {
                    model,
                    effort: models[model].default_effort(),
                    reason: "맞는 모델이 없어 쓸 수 있는 첫 모델".into(),
                })
            })?;
        route.model = usable[route.model].0;
        if settings.model.is_some() {
            route.reason = format!("설정한 모델을 쓸 수 없음. {}", route.reason);
        }
        Some(route)
    }

    pub(crate) fn usable_models(&self) -> Vec<Choice> {
        self.usable().into_iter().map(|(_, m)| m.clone()).collect()
    }

    pub(crate) fn budget_states(&self) -> HashMap<Provider, BudgetState> {
        let states = self.budgets.iter();
        states
            .filter_map(|b| Some((Provider::named(&b.name)?, b.state)))
            .collect()
    }

    /// 설정한 기본 모델과 상관없이 규칙대로 고른다.
    pub(crate) fn choose_by_rule(&self, need: &Need) -> Option<Choice> {
        let models = self.usable_models();
        let route = self.works.rules.route_with_resources(
            need,
            &models,
            &self.budget_states(),
            &self.resource_context(),
        )?;
        let mut choice = models.into_iter().nth(route.model)?;
        // 고른 effort만 남겨 하나로 정한다.
        choice.efforts = choice
            .efforts
            .into_iter()
            .skip(route.effort)
            .take(1)
            .collect();
        Some(choice)
    }

    pub(crate) fn step_settings(&mut self, down: isize, right: isize, cx: &mut Context<Self>) {
        let Mode::Settings(at) = &mut self.works.mode else {
            return;
        };
        *at = at.saturating_add_signed(down).min(ITEMS.len() - 1);
        let item = ITEMS[*at];
        if right != 0 {
            self.change(item, right, cx);
        }
        cx.notify();
    }

    fn change(&mut self, item: Item, by: isize, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        match item {
            Item::Model => {
                // 맨 앞은 자동이다.
                let names: Vec<Option<String>> = std::iter::once(None)
                    .chain(self.usable().iter().map(|(_, m)| Some(m.model.clone())))
                    .collect();
                let at = names.iter().position(|n| *n == settings.model);
                settings.model = names[turn(at.unwrap_or(0), by, names.len())].clone();
                settings.effort = None;
            }
            Item::Effort => {
                let Some(choice) = self.default_choice() else {
                    return;
                };
                let now = settings.effort.as_ref();
                let now = now.and_then(|e| choice.efforts.iter().position(|x| x == e));
                let now = now.unwrap_or_else(|| choice.default_effort());
                let next = turn(now, by, choice.efforts.len());
                settings.effort = choice.efforts.get(next).cloned();
            }
            Item::Method => {
                let at = METHODS.iter().position(|m| *m == settings.method);
                settings.method = METHODS[turn(at.unwrap_or(0), by, METHODS.len())];
            }
            Item::Grant => {
                let at = Grant::ALL.iter().position(|g| *g == settings.grant);
                settings.grant = Grant::ALL[turn(at.unwrap_or(0), by, Grant::ALL.len())];
            }
            Item::WhenFull => {
                settings.when_full = match settings.when_full {
                    WhenFull::NewSession => WhenFull::KeepGoing,
                    WhenFull::KeepGoing => WhenFull::NewSession,
                }
            }
            Item::Limit => {
                let at = LIMITS.iter().position(|l| *l == settings.full_percent);
                settings.full_percent = LIMITS[turn(at.unwrap_or(3), by, LIMITS.len())];
            }
            Item::Wide => settings.wide = !settings.wide,
            Item::Sessions => {
                let now = settings.sessions.clamp(1, MAX_SESSIONS);
                settings.sessions = turn(now - 1, by, MAX_SESSIONS) + 1;
            }
            Item::Provider(provider) => settings.toggle(provider),
            Item::Hidden => settings.hidden.clear(),
        }
        self.works.warning = None;
        self.keep(settings, cx);
        // 상한을 늘렸으면 기다리던 단계를 바로 시작한다.
        self.start_waiting(cx);
    }

    /// 저장하고 바로 화면에 반영한다.
    pub(crate) fn keep(&mut self, settings: Settings, cx: &mut Context<Self>) {
        if let Err(e) = self.save_settings(&settings) {
            self.works.warning = Some(format!("{e:#}"));
        }
        self.works.settings = settings;
        self.refresh(cx);
    }

    fn save_settings(&mut self, settings: &Settings) -> Result<()> {
        let Some(path) = &self.settings_file else {
            return Ok(());
        };
        if self.settings_unread {
            if let Some(kept) = Settings::set_aside(path)? {
                let name = kept.file_name().unwrap_or_default().to_string_lossy();
                self.works.warning = Some(format!("읽지 못한 설정 파일은 {name}으로 남김"));
            }
            self.settings_unread = false;
        }
        settings.save(path)
    }

    pub(crate) fn default_choice(&self) -> Option<&Choice> {
        let wanted = self.works.settings.model.as_ref()?;
        self.works.models.iter().find(|m| m.model == *wanted)
    }

    pub(crate) fn render_settings(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let Mode::Settings(at) = self.works.mode else {
            return None;
        };
        let settings = &self.works.settings;
        let muted = color(theme.muted);
        let part = part_of(at);
        let (title, about, _, first) = PARTS[part];
        let end = PARTS.get(part + 1).map_or(ITEMS.len(), |p| p.3);
        let rows = ITEMS[first..end].iter().enumerate().map(|(i, item)| {
            let i = first + i;
            let (name, value) = match item {
                Item::Model => (
                    "기본 모델".to_owned(),
                    match (&settings.model, self.default_choice()) {
                        (_, Some(choice)) => {
                            format!("{} {}", choice.provider.name(), choice.name)
                        }
                        (Some(model), None) => format!("{model} (지금은 쓸 수 없음)"),
                        (None, _) => "자동. 할 일과 남은 사용량에 맞춤".into(),
                    },
                ),
                Item::Effort => (
                    "기본 effort".into(),
                    match self.default_choice() {
                        Some(choice) => settings
                            .effort
                            .clone()
                            .or_else(|| choice.efforts.get(choice.default_effort()).cloned())
                            .unwrap_or_default(),
                        None => "자동".into(),
                    },
                ),
                Item::Method => (
                    "기본 처리 방식".into(),
                    format!(
                        "{}. {}",
                        method_name(settings.method),
                        method_about(settings.method)
                    ),
                ),
                Item::Grant => (
                    "기본 권한".into(),
                    format!("{}. {}", settings.grant.name(), settings.grant.about()),
                ),
                Item::WhenFull => (
                    "컨텍스트가 차면".into(),
                    match settings.when_full {
                        WhenFull::NewSession => "새 세션에 넘기고 옛 세션 끝내기",
                        WhenFull::KeepGoing => "기존 세션에서 계속",
                    }
                    .into(),
                ),
                Item::Limit => (
                    "찼다고 보는 기준".into(),
                    format!("{}%", settings.full_percent),
                ),
                Item::Wide => (
                    "claude 자동 압축".into(),
                    match settings.wide {
                        true => "약 967k에서. 긴 대화를 그대로 두고 한도를 더 빨리 씀",
                        false => "Claude Code 기본값. 1M 모델은 약 367k에서",
                    }
                    .into(),
                ),
                Item::Sessions => (
                    "동시 세션 상한".into(),
                    format!("{}개", settings.sessions.max(1)),
                ),
                Item::Provider(provider) => (
                    format!("{} 구독", provider.name()),
                    if settings.connected(*provider) {
                        "연결됨"
                    } else {
                        "연결 해제"
                    }
                    .into(),
                ),
                Item::Hidden => (
                    "화면에서 뺀 세션".into(),
                    match settings.hidden.len() {
                        0 => "없음".into(),
                        count => format!("{count}개. ←→로 모두 다시 보기"),
                    },
                ),
            };
            let on = match item {
                Item::Wide => Some(settings.wide),
                Item::Provider(provider) => Some(settings.connected(*provider)),
                _ => None,
            };
            let turns = !matches!(item, Item::Hidden) && on.is_none();
            let brand = match item {
                Item::Provider(provider) => Some(self.render_icon(provider.name(), 24.0, theme)),
                _ => None,
            };
            let note = note_of(*item);
            let step = |id: &'static str, label: &'static str, sign: &'static str, by: isize| {
                div()
                    .id((id, i))
                    .role(Role::Button)
                    .aria_label(label)
                    .flex_none()
                    .px(px(7.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_color(muted)
                    .hover(|el| el.bg(color(theme.selection)).text_color(color(theme.text)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.works.mode = Mode::Settings(i);
                        this.step_settings(0, by, cx);
                    }))
                    .child(sign)
            };
            let control = match on {
                Some(on) => switch(on, theme).into_any_element(),
                None if turns => div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .max_w(px(330.0))
                    .h(px(30.0))
                    .px(px(3.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(theme.border))
                    .bg(color(theme.background))
                    .child(step("setting-back", "이전 값", "‹", -1))
                    .child(
                        div()
                            .min_w(px(60.0))
                            .px(px(4.0))
                            .truncate()
                            .text_center()
                            .when(
                                *item == Item::Grant && settings.grant == Grant::Full,
                                |el| el.text_color(color(theme.attention)),
                            )
                            .child(value.split(". ").next().unwrap_or_default().to_owned()),
                    )
                    .child(step("setting-next", "다음 값", "›", 1))
                    .into_any_element(),
                None => div()
                    .text_color(muted)
                    .child(value.clone())
                    .into_any_element(),
            };
            let more = value.split_once(". ").map(|(_, more)| more.to_owned());
            let more = more.or_else(|| on.is_some().then(|| value.clone()));
            div()
                .id(("setting", i))
                .debug_selector(|| format!("setting-{i}"))
                .role(Role::ListBoxOption)
                .aria_label(gpui::SharedString::from(format!("{name}, {value}")))
                .flex()
                .items_center()
                .gap(px(14.0))
                .px(px(18.0))
                .py(px(14.0))
                .when(i == first, |el| el.rounded_t(px(11.0)))
                .when(i + 1 == end, |el| el.rounded_b(px(11.0)))
                .when(i > first, |el| {
                    el.border_t_1().border_color(color(theme.border))
                })
                .when(i == at, |el| el.bg(color(theme.selection).opacity(0.55)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.works.mode = Mode::Settings(i);
                    // 스위치는 줄 어디를 눌러도 바뀐다.
                    this.step_settings(0, isize::from(!turns), cx);
                }))
                .children(brand)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(div().font_weight(FontWeight::MEDIUM).child(name))
                        .children(more.into_iter().chain([note.to_owned()]).map(|text| {
                            div()
                                .text_size(px(12.0))
                                .line_height(px(17.0))
                                .text_color(muted)
                                .child(text)
                        })),
                )
                .child(control)
        });
        Some(
            div()
                .id("settings")
                .role(Role::ListBox)
                .aria_label("설정")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(32.0))
                .py(px(32.0))
                .text_size(px(13.0))
                .line_height(px(19.0))
                .child(
                    div()
                        .w_full()
                        .max_w(px(COLUMN))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(18.0))
                                .line_height(px(26.0))
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(div().mt(px(2.0)).text_color(muted).child(about))
                        .child(card(theme).mt(px(18.0)).overflow_hidden().children(rows))
                        .children(self.works.warning.clone().map(|text| {
                            div()
                                .mt(px(12.0))
                                .text_color(color(theme.attention))
                                .child(text)
                        }))
                        .child(
                            div()
                                .mt(px(14.0))
                                .text_size(px(12.0))
                                .text_color(muted)
                                .child("↑↓ 항목   ←→ 바꾸기   esc 닫기. 바꾸면 바로 저장됩니다."),
                        ),
                )
                .with_animation(
                    "settings-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }

    pub(crate) fn settings_place(&self, at: usize) -> &'static str {
        PARTS[part_of(at)].0
    }

    pub(crate) fn render_settings_menu(
        &self,
        at: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let back = entry("settings-back", Icon::Close, "설정 닫기", false, theme)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(Dismiss), cx))
            .child(div().flex_1().child("설정 닫기"))
            .child(div().text_size(px(11.0)).child("esc"));
        div()
            .px(px(8.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .child(back)
            .child(
                div()
                    .px(px(10.0))
                    .pt(px(16.0))
                    .pb(px(4.0))
                    .text_size(px(11.0))
                    .text_color(color(theme.muted))
                    .child("설정"),
            )
            .children(
                PARTS
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _, shape, first))| {
                        entry(("settings-part", i), *shape, name, part_of(at) == i, theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.works.mode = Mode::Settings(*first);
                                cx.notify();
                            }))
                            .child(*name)
                    }),
            )
    }
}

fn note_of(item: Item) -> &'static str {
    match item {
        Item::Model | Item::Effort => "새 작업을 시작할 때 바꿀 수 있습니다.",
        Item::Method => "새 작업마다 ⌘⇧M으로 바꿀 수 있습니다.",
        Item::Grant => "새로 띄우는 세션부터 씁니다. 새 작업마다 ⌘⇧P로 바꿀 수 있습니다.",
        Item::WhenFull => "다음 메시지를 보낼 때 넘깁니다. 옛 대화 기록은 남습니다.",
        Item::Limit => "컨텍스트가 이만큼 차면 위의 방법을 씁니다.",
        Item::Wide => "여기서 새로 띄우는 claude 세션부터 씁니다. 밖에서 띄운 세션은 그대로입니다.",
        Item::Sessions => "나눈 작업을 모두 합친 수입니다. 하나씩 띄운 세션은 세지 않습니다.",
        Item::Provider(_) => {
            "해제하면 Jihwi가 이 구독을 읽거나 쓰지 않습니다. CLI 로그인은 그대로입니다."
        }
        Item::Hidden => "다시 일을 시작한 세션은 저절로 나타납니다.",
    }
}
