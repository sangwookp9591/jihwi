//! 설정 화면. 누르면 고를 값이 펼쳐진다. 고르면 바로 저장한다.

use std::{collections::HashMap, path::PathBuf};

use anyhow::Result;
use gpui::{
    Animation, AnimationExt, Context, FontWeight, Role, SharedString, Window, div, ease_out_quint,
    prelude::*, px,
};
use jihwi_core::{
    budget::BudgetState,
    model::Fact,
    review::Reviewer,
    routing::{Need, ResourceContext, Route, Rules},
    session::{Choice, Grant, Provider, allow_paid},
    settings::{Settings, WhenFull},
    worktree,
};

use crate::{
    alert::Alert,
    command::{Dismiss, OpenSettings},
    crew_map::is_group,
    frame::{COLUMN, Icon, card, entry},
    manner::{METHODS, method_about, method_name},
    theme::{Theme, Tone, color, tone},
    view::{Jihwi, LEAVE},
    work::Mode,
};

const LIMITS: [u64; 5] = [50, 60, 70, 80, 90];
const MAX_SESSIONS: usize = 12;
const FULL: [(WhenFull, &str); 2] = [
    (WhenFull::NewSession, "새 세션에 넘기고 옛 세션 끝내기"),
    (WhenFull::KeepGoing, "기존 세션에서 계속"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Model,
    Effort,
    Spare,
    Method,
    Grant,
    Apart,
    Review,
    WhenFull,
    Limit,
    Wide,
    Sessions,
    Provider(Provider),
    Paid,
    Fresh,
    Sweep,
    Hold,
    Awake,
    GoOn,
    Hidden,
}

impl Item {
    /// 값을 목록에서 고르는지. 아니면 켜고 끄거나 누르는 항목이다.
    fn lists(self) -> bool {
        matches!(
            self,
            Self::Model
                | Self::Effort
                | Self::Method
                | Self::Grant
                | Self::WhenFull
                | Self::Limit
                | Self::Sessions
        )
    }
}

const ITEMS: [Item; 21] = [
    Item::Model,
    Item::Effort,
    Item::Spare,
    Item::Method,
    Item::Grant,
    Item::Apart,
    Item::Review,
    Item::WhenFull,
    Item::Limit,
    Item::Wide,
    Item::Sessions,
    Item::Provider(Provider::Claude),
    Item::Provider(Provider::Codex),
    Item::Provider(Provider::Agy),
    Item::Paid,
    Item::Fresh,
    Item::Sweep,
    Item::Hold,
    Item::Awake,
    Item::GoOn,
    Item::Hidden,
];

/// 왼쪽 메뉴의 한 줄
struct Part {
    /// 앞줄과 다르면 메뉴에 제목으로 나온다.
    group: &'static str,
    name: &'static str,
    about: &'static str,
    icon: Icon,
    first: Item,
}

static PARTS: [Part; 7] = [
    Part {
        group: "세션",
        name: "새 작업",
        about: "새 작업을 열었을 때 골라져 있는 값입니다.",
        icon: Icon::New,
        first: Item::Model,
    },
    Part {
        group: "세션",
        name: "대화 길이",
        about: "대화가 길어졌을 때 어떻게 할지 정합니다.",
        icon: Icon::Chat,
        first: Item::WhenFull,
    },
    Part {
        group: "세션",
        name: "동시 실행",
        about: "나눈 작업이 한꺼번에 쓰는 세션 수입니다.",
        icon: Icon::Layers,
        first: Item::Sessions,
    },
    Part {
        group: "연결",
        name: "구독",
        about: "읽고 쓸 CLI를 고릅니다. 로그인은 각 CLI가 맡습니다.",
        icon: Icon::Plug,
        first: Item::Provider(Provider::Claude),
    },
    Part {
        group: "연결",
        name: "워크트리",
        about: "새 작업을 원래 폴더와 떨어진 git worktree에서 할 때의 값입니다.",
        icon: Icon::Branch,
        first: Item::Fresh,
    },
    Part {
        group: "앱",
        name: "계속 실행",
        about: "자리를 비운 동안 저절로 하는 일과 앱을 다시 켤 때를 정합니다.",
        icon: Icon::Clock,
        first: Item::Hold,
    },
    Part {
        group: "앱",
        name: "화면",
        about: "보이는 세션을 정합니다.",
        icon: Icon::Eye,
        first: Item::Hidden,
    },
];

fn place_of(item: Item) -> usize {
    ITEMS.iter().position(|i| *i == item).unwrap_or(0)
}

fn part_of(at: usize) -> usize {
    PARTS
        .iter()
        .rposition(|p| place_of(p.first) <= at)
        .unwrap_or(0)
}

pub(crate) fn switch(on: bool, theme: Theme) -> impl IntoElement {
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
            Ok(settings) => {
                allow_paid(settings.paid);
                self.works.settings = settings;
            }
            Err(e) => {
                self.settings_unread = true;
                self.works.warning = Some(Alert::failed(format!("{e:#}. 기본값을 씁니다")));
            }
        }
        match Rules::load(&path.with_file_name("routing.toml")) {
            Ok(rules) => self.works.rules = rules,
            Err(e) => {
                self.works.warning = Some(Alert::failed(format!("{e:#}. 기본 규칙을 씁니다")))
            }
        }
        self.settings_file = Some(path);
    }

    pub(crate) fn open_settings(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.leave_page(window, cx) && self.browsing() {
            self.works.mode = Mode::Settings(0);
            self.works.setting_pick = None;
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
            if is_group(&placed.node) || tone(&placed.node.state) != Tone::Active {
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
            && !(settings.spare && self.spent(choice.provider))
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
            let spent = usable
                .iter()
                .any(|(_, m)| Some(&m.model) == settings.model.as_ref());
            let why = match spent {
                true => "기본 모델의 사용량을 다 씀",
                false => "설정한 모델을 쓸 수 없음",
            };
            route.reason = format!("{why}. {}", route.reason);
        }
        Some(route)
    }

    fn spent(&self, provider: Provider) -> bool {
        self.budget_states().get(&provider) == Some(&BudgetState::Exhausted)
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
        let Mode::Settings(at) = self.works.mode else {
            return;
        };
        if let Some(pick) = self.works.setting_pick {
            let count = self.setting_values(ITEMS[at]).0.len();
            if right < 0 {
                self.works.setting_pick = None;
            } else {
                let next = pick.saturating_add_signed(down).min(count.max(1) - 1);
                self.works.setting_pick = Some(next);
            }
            cx.notify();
            return;
        }
        let at = at.saturating_add_signed(down).min(ITEMS.len() - 1);
        self.works.mode = Mode::Settings(at);
        let item = ITEMS[at];
        if right != 0 {
            self.change(item, right, cx);
        }
        cx.notify();
    }

    /// `↩`와 누르기. 정리는 화살표로 지나가다 실행되지 않게 여기서만 한다.
    pub(crate) fn press_setting(&mut self, cx: &mut Context<Self>) {
        match self.works.mode {
            Mode::Settings(at) if ITEMS[at] == Item::Sweep => self.sweep_worktrees(cx),
            Mode::Settings(at) if ITEMS[at].lists() => self.open_values(ITEMS[at], cx),
            _ => self.step_settings(0, 1, cx),
        }
    }

    /// 세션이 쓰는 폴더는 남긴다.
    fn sweep_worktrees(&mut self, cx: &mut Context<Self>) {
        let seen = self.observed.iter().filter_map(|fact| match fact {
            Fact::Node { cwd, .. } => cwd.as_ref().map(PathBuf::from),
            _ => None,
        });
        let own = self.works.list.iter().map(|w| w.record.spec.cwd.clone());
        let busy: Vec<PathBuf> = seen.chain(own).collect();
        let grounds = self.runs.grounds();
        self.works.warning = Some(Alert::info("워크트리를 살펴보는 중"));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let swept = cx
                .background_spawn(async move { worktree::sweep(&grounds, &busy) })
                .await;
            this.update(cx, |this, cx| {
                this.works.warning = Some(Alert::info(match (swept.removed, swept.kept) {
                    (0, 0) => "만들어 둔 워크트리가 없음".to_owned(),
                    (removed, kept) => format!(
                        "워크트리 {removed}개를 지움. 쓰는 중이거나 합치지 않은 {kept}개는 남김"
                    ),
                }));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 펼쳐서 고를 수 있는 값과 설명, 지금 값의 자리. 켜고 끄는 항목은 비어 있다.
    fn setting_values(&self, item: Item) -> (Vec<(String, &'static str)>, Option<usize>) {
        let settings = &self.works.settings;
        let plain = |name: String| (name, "");
        match item {
            Item::Model => {
                let usable = self.usable();
                let auto = ("자동".to_owned(), "할 일과 남은 사용량에 맞춤");
                let names = usable
                    .iter()
                    .map(|(_, m)| plain(format!("{} {}", m.provider.name(), m.name)));
                let at = usable
                    .iter()
                    .position(|(_, m)| Some(&m.model) == settings.model.as_ref());
                let names: Vec<_> = std::iter::once(auto).chain(names).collect();
                let known = at.map(|at| at + 1);
                (names, known.or(settings.model.is_none().then_some(0)))
            }
            Item::Effort => match self.default_choice() {
                Some(choice) => {
                    let at = settings.effort.as_ref();
                    let at = at.and_then(|e| choice.efforts.iter().position(|x| x == e));
                    let names = choice.efforts.iter().cloned().map(plain).collect();
                    (names, Some(at.unwrap_or_else(|| choice.default_effort())))
                }
                None => (Vec::new(), None),
            },
            Item::Method => (
                METHODS
                    .iter()
                    .map(|m| (method_name(*m).to_owned(), method_about(*m)))
                    .collect(),
                METHODS.iter().position(|m| *m == settings.method),
            ),
            Item::Grant => (
                Grant::ALL
                    .iter()
                    .map(|g| (g.name().to_owned(), g.about()))
                    .collect(),
                Grant::ALL.iter().position(|g| *g == settings.grant),
            ),
            Item::WhenFull => (
                FULL.iter().map(|(_, name)| plain((*name).into())).collect(),
                FULL.iter().position(|(to, _)| *to == settings.when_full),
            ),
            Item::Limit => (
                LIMITS.iter().map(|l| plain(format!("{l}%"))).collect(),
                LIMITS.iter().position(|l| *l == settings.full_percent),
            ),
            Item::Sessions => (
                (1..=MAX_SESSIONS)
                    .map(|n| plain(format!("{n}개")))
                    .collect(),
                Some(settings.sessions.clamp(1, MAX_SESSIONS) - 1),
            ),
            _ => (Vec::new(), None),
        }
    }

    fn put_setting(&mut self, item: Item, to: usize, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        match item {
            Item::Model => {
                let usable = self.usable();
                let model = to.checked_sub(1).map(|at| usable.get(at));
                // 고르는 사이에 목록이 줄었으면 바꾸지 않는다.
                if model == Some(None) {
                    return;
                }
                let model = model.flatten();
                let model = model.map(|(_, m)| m.model.clone());
                if model != settings.model {
                    settings.effort = None;
                }
                settings.model = model;
            }
            Item::Effort => {
                let Some(choice) = self.default_choice() else {
                    self.works.warning = Some("기본 모델을 정하면 effort를 고를 수 있음".into());
                    cx.notify();
                    return;
                };
                settings.effort = choice.efforts.get(to).cloned();
            }
            Item::Method => settings.method = METHODS[to],
            Item::Grant => settings.grant = Grant::ALL[to],
            Item::WhenFull => settings.when_full = FULL[to].0,
            Item::Limit => settings.full_percent = LIMITS[to],
            Item::Sessions => settings.sessions = to + 1,
            _ => return,
        }
        self.works.warning = None;
        self.keep(settings, cx);
        // 상한을 늘렸으면 기다리던 단계를 바로 시작한다.
        self.start_waiting(cx);
    }

    /// 값을 고르는 목록을 펴거나, 펴져 있으면 고른 값으로 바꾼다.
    fn open_values(&mut self, item: Item, cx: &mut Context<Self>) {
        if let Some(at) = self.works.setting_pick.take() {
            self.put_setting(item, at, cx);
            return;
        }
        let (names, now) = self.setting_values(item);
        if names.is_empty() {
            self.put_setting(item, 0, cx);
        } else {
            self.works.setting_pick = Some(now.unwrap_or(0));
        }
        cx.notify();
    }

    pub(crate) fn leave_values(&mut self) -> bool {
        let open = self.works.setting_pick.take().is_some();
        open && matches!(self.works.mode, Mode::Settings(_))
    }

    fn change(&mut self, item: Item, by: isize, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        match item {
            Item::Model
            | Item::Effort
            | Item::Method
            | Item::Grant
            | Item::WhenFull
            | Item::Limit
            | Item::Sessions => {
                let (names, now) = self.setting_values(item);
                // 지금 값이 목록에 없으면 처음이나 끝에서 시작한다.
                let to = match now {
                    Some(now) => turn(now, by, names.len()),
                    None if by < 0 => names.len().saturating_sub(1),
                    None => 0,
                };
                self.put_setting(item, to, cx);
                return;
            }
            Item::Wide => settings.wide = !settings.wide,
            Item::Provider(provider) => settings.toggle(provider),
            Item::Hidden => {
                settings.hidden.clear();
                settings.snoozed.clear();
            }
            Item::Spare => settings.spare = !settings.spare,
            Item::Apart => settings.apart = !settings.apart,
            Item::Review => {
                settings.review = match settings.review {
                    Some(_) => None,
                    None => Some(Reviewer::Auto),
                }
            }
            Item::Fresh => settings.fresh = !settings.fresh,
            Item::Awake => settings.awake = !settings.awake,
            Item::Hold => settings.hold = !settings.hold,
            Item::Paid => settings.paid = !settings.paid,
            Item::GoOn => settings.go_on = !settings.go_on,
            Item::Sweep => return,
        }
        self.works.warning = None;
        self.keep(settings, cx);
        // 상한을 늘렸으면 기다리던 단계를 바로 시작한다.
        self.start_waiting(cx);
    }

    /// 저장하고 바로 화면에 반영한다.
    pub(crate) fn keep(&mut self, settings: Settings, cx: &mut Context<Self>) {
        self.store(settings);
        self.refresh(cx);
    }

    pub(crate) fn store(&mut self, settings: Settings) {
        if let Err(e) = self.save_settings(&settings) {
            self.works.warning = Some(Alert::failed(format!("{e:#}")));
        }
        allow_paid(settings.paid);
        self.works.settings = settings;
    }

    fn save_settings(&mut self, settings: &Settings) -> Result<()> {
        let Some(path) = &self.settings_file else {
            return Ok(());
        };
        if self.settings_unread {
            if let Some(kept) = Settings::set_aside(path)? {
                let name = kept.file_name().unwrap_or_default().to_string_lossy();
                self.works.warning = Some(format!("읽지 못한 설정 파일은 {name}으로 남김").into());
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
        let Part {
            name: title, about, ..
        } = PARTS[part];
        let first = place_of(PARTS[part].first);
        let end = PARTS
            .get(part + 1)
            .map_or(ITEMS.len(), |p| place_of(p.first));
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
                    "빼거나 미뤄 둔 세션".into(),
                    match settings.hidden.len() + settings.snoozed.len() {
                        0 => "없음".into(),
                        count => format!("{count}개. ←→로 모두 다시 보기"),
                    },
                ),
                Item::Spare => (
                    "사용량이 떨어지면 다른 모델".into(),
                    match settings.spare {
                        true => "남은 구독에서 할 일에 맞는 모델을 고름",
                        false => "다 써도 기본 모델을 그대로 씀",
                    }
                    .into(),
                ),
                Item::Apart => (
                    "새 워크트리에서 시작".into(),
                    match settings.apart {
                        true => "git 저장소면 작업마다 폴더와 브랜치를 따로 만듦",
                        false => "다른 세션이 그 폴더에서 일할 때만 따로 만듦",
                    }
                    .into(),
                ),
                Item::Review => (
                    "끝나면 리뷰".into(),
                    match settings.review {
                        Some(_) => "다른 구독의 모델이 바뀐 파일을 보고, 문제가 있으면 돌려보냄",
                        None => "작업이나 세션마다 직접 켬",
                    }
                    .into(),
                ),
                Item::Fresh => (
                    "원격의 최신 커밋에서 시작".into(),
                    match settings.fresh {
                        true => "만들기 전에 git fetch를 함",
                        false => "이 컴퓨터에 있는 커밋에서 시작함",
                    }
                    .into(),
                ),
                Item::Sweep => ("다 쓴 워크트리 지우기".into(), "정리".into()),
                Item::Paid => (
                    "API 키로 과금하기".into(),
                    match settings.paid {
                        true => "환경 변수에 키가 있으면 쓴 만큼 돈을 냄",
                        false => "환경 변수에 키가 있어도 구독으로만 부름",
                    }
                    .into(),
                ),
                Item::Hold => (
                    "저절로 시작하는 일 멈춰 두기".into(),
                    match settings.hold {
                        true => "일정, 웹훅, 봇이 새로 시작하지 않음",
                        false => "정한 대로 시작함",
                    }
                    .into(),
                ),
                Item::Awake => (
                    "일하는 동안 잠들지 않기".into(),
                    match settings.awake {
                        true => "세션이 일하는 동안만 Mac이 깨어 있음",
                        false => "macOS 설정대로 잠듦",
                    }
                    .into(),
                ),
                Item::GoOn => (
                    "끊긴 세션 저절로 잇기".into(),
                    match settings.go_on {
                        true => "앱을 다시 켜면 바로 이어서 진행함",
                        false => "멈춤으로 두고 ↩를 기다림",
                    }
                    .into(),
                ),
            };
            let on = match item {
                Item::Wide => Some(settings.wide),
                Item::Provider(provider) => Some(settings.connected(*provider)),
                Item::Spare => Some(settings.spare),
                Item::Apart => Some(settings.apart),
                Item::Review => Some(settings.review.is_some()),
                Item::Fresh => Some(settings.fresh),
                Item::Awake => Some(settings.awake),
                Item::Hold => Some(settings.hold),
                Item::Paid => Some(settings.paid),
                Item::GoOn => Some(settings.go_on),
                _ => None,
            };
            let lists = item.lists();
            let open = self.works.setting_pick.filter(|_| i == at && lists);
            let brand = match item {
                Item::Provider(provider) => Some(self.render_icon(provider.name(), 24.0, theme)),
                _ => None,
            };
            let note = note_of(*item);
            let control = match on {
                Some(on) => switch(on, theme).into_any_element(),
                None if lists => div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.0))
                    .max_w(px(330.0))
                    .h(px(30.0))
                    .px(px(12.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(if open.is_some() {
                        theme.accent
                    } else {
                        theme.border
                    }))
                    .bg(color(theme.background))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(
                                *item == Item::Grant && settings.grant == Grant::Full,
                                |el| el.text_color(color(theme.attention)),
                            )
                            .child(value.split(". ").next().unwrap_or_default().to_owned()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(16.0))
                            .text_color(muted)
                            .child(match open {
                                Some(_) => "▴",
                                None => "▾",
                            }),
                    )
                    .into_any_element(),
                None if *item == Item::Sweep => div()
                    .flex_none()
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(theme.border))
                    .bg(color(theme.background))
                    .child(value.clone())
                    .into_any_element(),
                None => div()
                    .text_color(muted)
                    .child(value.clone())
                    .into_any_element(),
            };
            let values = open.map(|pick| {
                let (names, now) = self.setting_values(*item);
                let rows = names.into_iter().enumerate().map(|(to, (name, about))| {
                    let label = name.clone();
                    div()
                        .id(("setting-value", to))
                        .debug_selector(move || format!("value-{label}"))
                        .role(Role::ListBoxOption)
                        .aria_label(SharedString::from(format!("{name}. {about}")))
                        .aria_selected(now == Some(to))
                        .flex()
                        .gap(px(10.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .when(to == pick, |el| el.bg(color(theme.selection)))
                        .hover(|el| el.bg(color(theme.selection)))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.works.setting_pick = Some(to);
                            this.press_setting(cx);
                        }))
                        .child(div().flex_none().w(px(14.0)).child(match now == Some(to) {
                            true => "✓",
                            false => "",
                        }))
                        .child(div().flex_none().child(name))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(muted)
                                .child(about),
                        )
                });
                div()
                    .id("setting-values")
                    .role(Role::ListBox)
                    .mx(px(14.0))
                    .mb(px(12.0))
                    .p(px(4.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(theme.border))
                    .bg(color(theme.background))
                    .children(rows)
            });
            let more = value.split_once(". ").map(|(_, more)| more.to_owned());
            let more = more.or_else(|| on.is_some().then(|| value.clone()));
            let head = div()
                .id(("setting", i))
                .debug_selector(|| format!("setting-{i}"))
                .role(Role::ListBoxOption)
                .aria_label(SharedString::from(format!("{name}, {value}")))
                .flex()
                .items_center()
                .gap(px(14.0))
                .px(px(18.0))
                .py(px(14.0))
                .when(i == first, |el| el.rounded_t(px(11.0)))
                .when(i + 1 == end && open.is_none(), |el| el.rounded_b(px(11.0)))
                .when(i == at && open.is_none(), |el| {
                    el.bg(color(theme.selection).opacity(0.55))
                })
                .cursor_pointer()
                // 스위치는 줄 어디를 눌러도 바뀌고, 고르는 값은 펴지거나 접힌다.
                .on_click(cx.listener(move |this, _, _, cx| {
                    let was = matches!(this.works.mode, Mode::Settings(now) if now == i)
                        && this.leave_values();
                    this.works.setting_pick = None;
                    this.works.mode = Mode::Settings(i);
                    match was {
                        true => cx.notify(),
                        false => this.press_setting(cx),
                    }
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
                .child(control);
            div()
                .when(i > first, |el| {
                    el.border_t_1().border_color(color(theme.border))
                })
                .child(head)
                .children(values)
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
                                .text_color(color(text.ink(theme)))
                                .child(text.to_string())
                        }))
                        .child(
                            div()
                                .mt(px(14.0))
                                .text_size(px(12.0))
                                .text_color(muted)
                                .child("↑↓ 항목   ↩ 고르기   esc 닫기. 바꾸면 바로 저장됩니다."),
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
        PARTS[part_of(at)].name
    }

    pub(crate) fn render_settings_menu(
        &self,
        at: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let back = entry("settings-back", Icon::Close, "설정 닫기", false, theme)
            .on_click(cx.listener(|this, _, window, cx| {
                this.leave_values();
                window.dispatch_action(Box::new(Dismiss), cx);
            }))
            .child(div().flex_1().child("설정 닫기"))
            .child(div().text_size(px(12.0)).child("esc"));
        div()
            .px(px(8.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .child(back)
            .children(PARTS.iter().enumerate().flat_map(|(i, part)| {
                let opens = i == 0 || PARTS[i - 1].group != part.group;
                let head = opens.then(|| {
                    div()
                        .px(px(10.0))
                        .pt(px(16.0))
                        .pb(px(4.0))
                        .text_size(px(12.0))
                        .text_color(color(theme.muted))
                        .child(part.group)
                        .into_any_element()
                });
                let first = place_of(part.first);
                let line = entry(
                    ("settings-part", i),
                    part.icon,
                    part.name,
                    part_of(at) == i,
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.works.mode = Mode::Settings(first);
                    this.works.setting_pick = None;
                    this.works.warning = None;
                    cx.notify();
                }))
                .child(part.name)
                .into_any_element();
                head.into_iter().chain([line])
            }))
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
        Item::Spare => "기본 모델을 정해 둔 경우에만 씁니다.",
        Item::Review => {
            "혼자 하는 새 작업부터 씁니다. 변경 내용이 리뷰하는 구독의 회사에 전달됩니다. 세션을 오른쪽 클릭하면 따로 정할 수 있습니다."
        }
        Item::Apart => "새 작업마다 ⌘G로 바꿀 수 있습니다.",
        Item::Fresh => {
            "올리지 않은 커밋이 있으면 빠뜨리지 않도록 이 컴퓨터의 커밋에서 시작하고 알려 줍니다."
        }
        Item::Sweep => {
            "합쳤거나 올린 것만 지웁니다. 변경이나 합치지 않은 커밋이 있거나 세션이 쓰는 것은 남깁니다. git이 무시하는 파일은 함께 지워집니다."
        }
        Item::Paid => {
            "켜면 ANTHROPIC_API_KEY, CODEX_API_KEY 같은 환경 변수를 CLI에 물려줍니다. 끄면 세션 안에서도 이 값을 쓸 수 없습니다. 새로 띄우는 세션부터 씁니다."
        }
        Item::Hold => {
            "도는 세션과 실행은 그대로 끝까지 합니다. 직접 시작하는 것은 됩니다. 온 웹훅과 스킬 요청은 기다렸다가 풀면 시작하고, 지난 일정은 거릅니다."
        }
        Item::Awake => {
            "화면은 꺼질 수 있습니다. 답을 기다리는 세션은 세지 않으며, 앱을 끄거나 덮개를 닫으면 잠들 수 있습니다."
        }
        Item::GoOn => {
            "컴퓨터를 다시 켜는 등으로 일하다 끊긴 세션만 잇습니다. 사용량을 쓰며 권한은 그대로입니다."
        }
        Item::Hidden => "다시 일을 시작한 세션은 저절로 나타납니다.",
    }
}
