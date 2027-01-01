//! 세션을 오른쪽 클릭하면 뜨는 메뉴. 지금 값을 보고 눌러서 바꾼다.

use std::collections::BTreeSet;

use gpui::{
    AnyElement, Context, FontWeight, Pixels, Point, Role, ScrollHandle, SharedString, Window,
    anchored, deferred, div, prelude::*, px,
};
use jihwi_core::{
    external::ExternalApp,
    metrics::{format_bytes, format_cpu, format_since},
    plan::Pattern,
    qa::{self, Tool},
    review::Reviewer,
    session::{Grant, Line, Provider},
};

use crate::{
    command::{COMMANDS, Crew, key_label},
    crew_map::is_group,
    desk::Leaf,
    frame::{Icon, icon},
    manner::{METHODS, method_about, method_name},
    progress::{short_model, usage_text},
    theme::{Theme, color},
    view::{Detail, Jihwi, one_line, popup},
    work::{Mode, shorten},
};

const WIDTH: f32 = 320.0;
/// 새 작업에 미리 적어 줄 지난 답의 길이
const SO_FAR: usize = 1500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Root,
    Grant,
    Model,
    Effort,
    Review,
    Qa,
    /// 세션을 맡을 봇
    Keeper,
    /// 새 작업을 할 봇
    Worker,
    /// 봇 화면에서 고르는 맡길 세션과 폴더
    Group,
    /// 봇이 문제를 처리할 워크플로우
    Handle,
    /// 봇이 정해 둔 일을 할 폴더
    Place,
    Give,
    Split,
    Snooze,
    External,
}

impl Page {
    fn in_crew(self) -> bool {
        matches!(self, Self::Group | Self::Handle | Self::Place)
    }

    fn title(self) -> &'static str {
        match self {
            Page::Root => "",
            Page::Grant => "권한",
            Page::Model => "모델",
            Page::Effort => "effort",
            Page::Review => "끝나면 리뷰",
            Page::Qa => "끝나면 QA",
            Page::Keeper => "맡을 봇",
            Page::Worker => "일할 봇",
            Page::Group => "맡길 세션",
            Page::Handle => "문제가 생기면 쓸 워크플로우",
            Page::Place => "일할 폴더",
            Page::Give => "끝나면 결과 넘기기",
            Page::Split => "여러 에이전트에 나누기",
            Page::Snooze => "나중에 보기",
            Page::External => "바깥에서 열기",
        }
    }
}

pub(crate) struct Menu {
    at: Point<Pixels>,
    page: Page,
    pick: usize,
    /// 새 작업의 리뷰를 고르는지. 아니면 고른 세션의 것이다.
    draft: bool,
    scroll: ScrollHandle,
}

#[derive(Clone)]
enum Do {
    Page(Page),
    Open,
    /// 지도에서 고른 봇의 화면
    BotPage(Leaf),
    /// 하위 세션과 주고받은 말을 펼치거나 접는다.
    Talk,
    Grant(Grant),
    Model(String),
    Effort(String),
    Review(Option<Reviewer>),
    Qa(Option<Reviewer>),
    Tool(Option<Tool>),
    QaGrant(Grant),
    Guide,
    Keeper(Option<String>),
    KeepFolder(String, String),
    KeepSession(String, String),
    Handle(String, String),
    Worker(Option<String>),
    Bots,
    Place(String),
    FindPlace,
    Give(usize),
    Split(Option<Pattern>),
    Snooze(usize),
    ViewDiff,
    OpenExternal(ExternalApp),
    Command(&'static str),
}

struct Item {
    /// 앞에 두는 제목. 비어 있으면 선만 긋는다.
    head: Option<&'static str>,
    label: String,
    value: String,
    /// 없으면 지금은 고를 수 없다.
    act: Option<Do>,
    on: bool,
    alert: bool,
}

impl Do {
    /// 여럿을 고르는 줄은 눌러도 메뉴를 닫지 않는다.
    fn stays(&self) -> bool {
        matches!(
            self,
            Do::Qa(Some(_))
                | Do::Tool(_)
                | Do::QaGrant(_)
                | Do::KeepFolder(..)
                | Do::KeepSession(..)
                | Do::Handle(..)
        )
    }
}

impl Item {
    fn new(label: impl Into<String>, act: Do) -> Self {
        Self {
            head: None,
            label: label.into(),
            value: String::new(),
            act: Some(act),
            on: false,
            alert: false,
        }
    }

    fn value(mut self, value: impl Into<String>) -> Self {
        self.value = value.into();
        self
    }

    fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }

    fn head(mut self, head: &'static str) -> Self {
        self.head = Some(head);
        self
    }

    fn only_if(mut self, able: bool, why: &str) -> Self {
        if !able {
            self.act = None;
            self.value = why.to_owned();
        }
        self
    }
}

impl Jihwi {
    pub(crate) fn open_menu(&mut self, at: Point<Pixels>, page: Page, cx: &mut Context<Self>) {
        self.palette = None;
        self.menu = Some(Menu {
            at,
            page,
            pick: 0,
            draft: self.in_draft(),
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    /// 다른 화면으로 넘어갔으면 메뉴를 닫는다.
    pub(crate) fn settle_menu(&mut self) {
        let fits = match &self.menu {
            Some(menu) if menu.draft => self.in_draft(),
            Some(menu) if menu.page.in_crew() => self.in_crew(),
            _ => self.browsing(),
        };
        if !fits || self.palette.is_some() {
            self.menu = None;
        }
    }

    /// 안쪽 목록이면 앞으로 돌아가고, 아니면 닫는다. 메뉴가 떠 있었는지
    pub(crate) fn leave_menu(&mut self) -> bool {
        let Some(menu) = &mut self.menu else {
            return false;
        };
        if menu.page == Page::Root || menu.page.in_crew() || menu.draft {
            self.menu = None;
        } else {
            menu.page = Page::Root;
            menu.pick = 0;
        }
        true
    }

    pub(crate) fn step_menu(&mut self, by: isize, cx: &mut Context<Self>) {
        let able: Vec<usize> = self
            .menu_items()
            .iter()
            .enumerate()
            .filter_map(|(i, item)| item.act.as_ref().map(|_| i))
            .collect();
        if let Some(menu) = &mut self.menu {
            let next = match by {
                1.. => able.iter().find(|i| **i > menu.pick),
                _ => able.iter().rev().find(|i| **i < menu.pick),
            };
            if let Some(next) = next {
                menu.pick = *next;
                menu.scroll.scroll_to_item(*next);
            }
            cx.notify();
        }
    }

    /// 오른쪽 화살표는 안쪽 목록이 있는 줄에서만 듣는다.
    pub(crate) fn enter_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pick = self.menu.as_ref().map_or(0, |m| m.pick);
        let act = self.menu_items().get(pick).and_then(|i| i.act.clone());
        if matches!(act, Some(Do::Page(_))) {
            self.press_menu(pick, window, cx);
        }
    }

    pub(crate) fn press_menu_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pick = self.menu.as_ref().map_or(0, |m| m.pick);
        self.press_menu(pick, window, cx);
    }

    fn menu_items(&self) -> Vec<Item> {
        let Some(menu) = &self.menu else {
            return Vec::new();
        };
        let work = self.selected_work();
        let spec = work.map(|w| &w.record.spec);
        match menu.page {
            Page::Root => self.root_items(),
            Page::Grant => Grant::ALL
                .iter()
                .map(|grant| {
                    let mut item = Item::new(grant.name(), Do::Grant(*grant))
                        .on(spec.is_some_and(|s| s.grant == *grant));
                    item.alert = *grant == Grant::Full;
                    item
                })
                .collect(),
            Page::Model => {
                let now = self.model_now();
                let provider = spec.map(|s| s.provider);
                let models = self.works.models.iter();
                models
                    .filter(|m| Some(m.provider) == provider)
                    .map(|m| {
                        Item::new(m.name.clone(), Do::Model(m.model.clone()))
                            .on(now.as_deref() == Some(&m.model))
                    })
                    .collect()
            }
            Page::Effort => {
                let now = self.model_now();
                let mut models = self.works.models.iter();
                let model = models.find(|m| now.as_deref() == Some(&m.model));
                let efforts = model.map(|m| m.efforts.clone()).unwrap_or_default();
                let effort = spec.and_then(|s| s.effort.clone());
                efforts
                    .into_iter()
                    .map(|e| Item::new(e.clone(), Do::Effort(e.clone())).on(effort == Some(e)))
                    .collect()
            }
            Page::Review => self.review_items(menu.draft),
            Page::Qa => self.qa_items(menu.draft),
            Page::Keeper => self.keeper_items(),
            Page::Worker => self.worker_items(),
            Page::Group => self.group_items(),
            Page::Handle => self.handle_items(),
            Page::Place => self.place_items(),
            Page::Give => {
                let mine = work.map(|w| w.key);
                let others = self.works.list.iter().filter(|w| Some(w.key) != mine);
                others
                    .map(|w| {
                        let on = mine.is_some_and(|from| self.works.links.contains(&(from, w.key)));
                        Item::new(one_line(&w.record.spec.label()), Do::Give(w.key)).on(on)
                    })
                    .collect()
            }
            Page::Split => METHODS
                .iter()
                .filter(|m| **m != Some(Pattern::Alone))
                .map(|m| Item::new(method_name(*m), Do::Split(*m)).value(method_about(*m)))
                .collect(),
            Page::Snooze => crate::snooze::times()
                .into_iter()
                .enumerate()
                .map(|(i, (name, at))| Item::new(name, Do::Snooze(i)).value(at))
                .collect(),
            Page::External => self
                .external_apps
                .iter()
                .copied()
                .map(|app| Item::new(app.label(), Do::OpenExternal(app)))
                .collect(),
        }
    }

    fn model_now(&self) -> Option<String> {
        let record = &self.selected_work()?.record;
        record.spec.model.clone().or(record.model.clone())
    }

    fn root_items(&self) -> Vec<Item> {
        const TAKE: &str = "이어받은 뒤";
        let work = self.selected_work();
        let own = work.is_some();
        let seated = work.is_some_and(|w| w.seat.is_some());
        let tunes = own && !seated;
        let why = if own { "작업에서 정함" } else { TAKE };
        if self.selected_node().is_some_and(|n| n.agent == "bot") {
            return vec![
                Item::new("일 시키기와 설정", Do::BotPage(Leaf::Setup)).value("↩"),
                Item::new("맡은 일", Do::BotPage(Leaf::Errands)),
                Item::new("기억", Do::BotPage(Leaf::Memory)),
                Item::new("활동", Do::BotPage(Leaf::Activity)),
            ];
        }
        let mut list = Vec::new();
        if self.detail != Detail::Open {
            list.push(Item::new("열기", Do::Open).value("↩"));
        }
        let node = self.selected_node();
        if node.is_none_or(is_group) {
            return list;
        }
        if let Some((talk, _)) = node.and_then(|n| self.talk_badge(&n.address)) {
            let name = match self.traces.open && self.detail == Detail::Open {
                true => "소통 내용 접기",
                false => "소통 내용 보기",
            };
            list.push(Item::new(name, Do::Talk).value(talk));
        }
        let grant = work.map(|w| w.record.spec.grant.name());
        let effort = work.and_then(|w| w.record.spec.effort.clone());
        let model = self.model_now().map(|m| short_model(&m).to_owned());
        list.push(
            Item::new("권한", Do::Page(Page::Grant))
                .value(grant.unwrap_or_default())
                .only_if(own, TAKE)
                .head("이 세션"),
        );
        list.push(
            Item::new("모델", Do::Page(Page::Model))
                .value(model.unwrap_or("기본값".into()))
                .only_if(tunes, why),
        );
        list.push(
            Item::new("effort", Do::Page(Page::Effort))
                .value(effort.unwrap_or("기본값".into()))
                .only_if(tunes, why),
        );
        let address = node.map(|n| n.address.clone()).unwrap_or_default();
        let check = self.checks.get(&address).map(|c| c.command.clone());
        let review = self.rule_of(&address).map(|r| self.reviewer_name(&r.by));
        list.push(
            Item::new("완료 확인 명령", Do::Command("cmd-t"))
                .value(check.unwrap_or("없음".into()))
                .only_if(!seated && self.can_verify(), "작업에서 정함")
                .head("일이 끝나면"),
        );
        list.push(
            Item::new("리뷰", Do::Page(Page::Review))
                .value(review.unwrap_or("안 함".into()))
                .only_if(!seated, "작업에서 정함"),
        );
        let qa = self.qa_of(&address);
        list.push(
            Item::new("QA", Do::Page(Page::Qa))
                .value(self.qa_name(qa))
                .only_if(!seated, "작업에서 정함"),
        );
        let hand = self.works.settings.hands.contains_key(&address);
        let keeper = self.keeper_of(&address).map(|b| b.name);
        list.push(
            Item::new("돌볼 봇", Do::Page(Page::Keeper))
                .value(keeper.unwrap_or("없음".into()))
                .only_if(!seated, "작업에서 정함")
                .only_if(!hand, "봇이 띄운 세션"),
        );
        let gives = work.map_or(0, |w| {
            let links = self.works.links.iter();
            links.filter(|(from, _)| *from == w.key).count()
        });
        list.push(
            Item::new("결과 넘기기", Do::Page(Page::Give))
                .value(match gives {
                    0 => "안 함".into(),
                    count => format!("세션 {count}개"),
                })
                .only_if(own, TAKE)
                .only_if(!own || self.works.list.len() > 1, "다른 세션이 없음"),
        );
        list.push(Item::new("여러 에이전트에 나누기", Do::Page(Page::Split)).head(""));
        if let Some(cwd) = node.and_then(|n| n.cwd.as_deref()) {
            let in_git = self.in_git_folder(Some(cwd));
            list.push(
                Item::new("변경 보기", Do::ViewDiff)
                    .only_if(in_git, "git 저장소가 아님")
                    .head("코드와 폴더"),
            );
            let first_app = self
                .external_apps
                .first()
                .map(|a| a.label())
                .unwrap_or("Finder");
            list.push(Item::new("바깥에서 열기", Do::Page(Page::External)).value(first_app));
        }
        if self.can_snooze() {
            list.push(Item::new("나중에 보기", Do::Page(Page::Snooze)));
        }
        let mut first = true;
        for key in ["cmd-.", "cmd-shift-h", "cmd-e", "cmd-k"] {
            let command = COMMANDS.iter().find(|c| c.key == key);
            let Some(command) = command.filter(|c| (c.when)(self)) else {
                continue;
            };
            let mut item =
                Item::new(command.label, Do::Command(command.key)).value(key_label(command.key));
            if std::mem::take(&mut first) {
                item = item.head("");
            }
            list.push(item);
        }
        list
    }

    fn review_items(&self, draft: bool) -> Vec<Item> {
        let address = self.selected_node().map(|n| n.address.clone());
        let now = match (&self.works.mode, draft) {
            (Mode::Draft(d), true) => d.review.clone(),
            _ => address
                .as_ref()
                .and_then(|a| self.rule_of(a))
                .map(|r| r.by.clone()),
        };
        let item = |label: String, by: Option<Reviewer>| {
            let on = by == now;
            Item::new(label, Do::Review(by)).on(on)
        };
        let mut list = vec![
            item("안 함".into(), None),
            item("자동".into(), Some(Reviewer::Auto)).value("다른 구독의 모델"),
        ];
        let headed = |mut items: Vec<Item>, head: &'static str| {
            if let Some(first) = items.first_mut() {
                first.head = Some(head);
            }
            items
        };
        let bots = self.flows.bots.iter();
        let bots = bots.map(|b| item(b.name.clone(), Some(Reviewer::Bot { id: b.id.clone() })));
        list.extend(headed(bots.collect(), "봇"));
        if !draft {
            let others = self.works.list.iter();
            let others = others
                .filter(|w| Some(&w.record.address) != address.as_ref() && w.seat.is_none())
                // 주소가 정해지기 전에는 가리킬 수 없다.
                .filter(|w| Provider::of(&w.record.address).is_some())
                .map(|w| {
                    let address = w.record.address.clone();
                    let label = one_line(&w.record.spec.label());
                    item(label, Some(Reviewer::Session { address }))
                });
            list.extend(headed(others.collect(), "열린 세션"));
        }
        let models = self.usable_models().into_iter().map(|m| {
            let by = Reviewer::Model {
                provider: m.provider,
                model: m.model,
            };
            item(m.name, Some(by)).value(m.provider.name())
        });
        list.extend(headed(models.collect(), "모델"));
        list
    }

    pub(crate) fn qa_name(&self, plan: Option<&qa::Plan>) -> String {
        let Some(plan) = plan else {
            return "안 함".into();
        };
        let by = self.reviewer_name(&plan.by);
        match &plan.tools[..] {
            [] => by,
            [tool] => format!("{by}, {}", tool.name()),
            tools => format!("{by}, 도구 {}개", tools.len()),
        }
    }

    fn change_qa(
        &mut self,
        draft: bool,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Option<qa::Plan>),
    ) {
        if draft {
            if let Mode::Draft(draft) = &mut self.works.mode {
                edit(&mut draft.qa);
            }
        } else if let Some(address) = self.selected_node().map(|n| n.address.clone()) {
            let mut plan = self.qa_of(&address).cloned();
            edit(&mut plan);
            self.set_qa(&address, plan, cx);
        }
    }

    fn qa_items(&self, draft: bool) -> Vec<Item> {
        let address = self.selected_node().map(|n| n.address.clone());
        let plan = match (&self.works.mode, draft) {
            (Mode::Draft(d), true) => d.qa.clone(),
            _ => address.as_ref().and_then(|a| self.qa_of(a)).cloned(),
        };
        let by = plan.as_ref().map(|p| p.by.clone());
        let who = |label: String, to: Option<Reviewer>| {
            let on = to == by;
            Item::new(label, Do::Qa(to)).on(on)
        };
        let mut list = vec![
            who("안 함".into(), None),
            who("자동".into(), Some(Reviewer::Auto)).value("claude 먼저"),
        ];
        let bots = self.flows.bots.iter();
        list.extend(bots.map(|b| {
            let by = Reviewer::Bot { id: b.id.clone() };
            who(b.name.clone(), Some(by)).value("봇")
        }));
        let picked = plan.as_ref().map(|p| p.tools.clone());
        let any =
            Item::new("알아서", Do::Tool(None)).on(picked.as_ref().is_some_and(Vec::is_empty));
        list.push(any.value("할 일에 맞게").head("도구"));
        list.extend(Tool::ALL.iter().map(|tool| {
            let on = picked.as_ref().is_some_and(|p| p.contains(tool));
            let item = Item::new(tool.name(), Do::Tool(Some(*tool))).on(on);
            item.value(tool.about())
                .only_if(!tool.missing(), "설치되지 않음")
        }));
        let grants = Grant::ALL.iter().enumerate().map(|(i, grant)| {
            let on = plan.as_ref().is_some_and(|p| p.grant == *grant);
            let mut item = Item::new(grant.name(), Do::QaGrant(*grant)).on(on);
            item.alert = *grant == Grant::Full;
            match i {
                0 => item.head("QA 세션의 권한"),
                _ => item,
            }
        });
        list.extend(grants);
        if !draft {
            let folder = address.and_then(|a| self.folder_of(&a));
            let guides = &self.works.settings.qa_guides;
            let key = folder.map(|f| qa::folder_key(&f, guides));
            let guide = key.and_then(|key| guides.get(&key));
            let guide = guide.map_or("없음".into(), |g| one_line(g));
            list.push(
                Item::new("실행 방법과 볼 곳", Do::Guide)
                    .value(guide)
                    .head(""),
            );
        }
        let models = self.usable_models().into_iter().enumerate().map(|(i, m)| {
            let by = Reviewer::Model {
                provider: m.provider,
                model: m.model,
            };
            let item = who(m.name, Some(by)).value(m.provider.name());
            match i {
                0 => item.head("모델"),
                _ => item,
            }
        });
        list.extend(models);
        list
    }

    /// 여럿을 골라 두었고 그 가운데 하나에서 메뉴를 열었으면 모두에게 한다.
    fn menu_targets(&self) -> Vec<String> {
        let Some(address) = self.selected_node().map(|n| n.address.clone()) else {
            return Vec::new();
        };
        match self.picked.contains(&address) {
            true => self.picked.iter().cloned().collect(),
            false => vec![address],
        }
    }

    fn keeper_items(&self) -> Vec<Item> {
        let targets = self.menu_targets();
        let groups = &self.works.settings.groups;
        let holds = |id: &str| {
            let group = groups.get(id);
            group.is_some_and(|g| targets.iter().all(|t| g.sessions.contains(t)))
        };
        let how = |id: &str| match groups.get(id).is_some_and(|g| g.auto) {
            true => "묻지 않고 시킴",
            false => "제안만 함",
        };
        let bots = &self.flows.bots;
        let none = !bots.iter().any(|b| holds(&b.id));
        let mut list = vec![Item::new("맡기지 않음", Do::Keeper(None)).on(none)];
        let heads = match targets.len() {
            1 => "이 세션",
            _ => "고른 세션 모두",
        };
        list.extend(bots.iter().enumerate().map(|(i, b)| {
            let item = Item::new(b.name.clone(), Do::Keeper(Some(b.id.clone())));
            let item = item.value(how(&b.id)).on(holds(&b.id));
            match i {
                0 => item.head(heads),
                _ => item,
            }
        }));
        let folder = self.selected_node().and_then(|n| n.cwd.clone());
        if let Some(folder) = folder {
            list.extend(bots.iter().enumerate().map(|(i, b)| {
                let on = groups
                    .get(&b.id)
                    .is_some_and(|g| g.folders.contains(&folder));
                let act = Do::KeepFolder(b.id.clone(), folder.clone());
                let item = Item::new(format!("{}: 폴더", b.name), act).on(on);
                match i {
                    0 => item.head("이 폴더의 세션 모두"),
                    _ => item,
                }
            }));
        }
        list.push(Item::new("봇 만들기와 고치기", Do::Bots).head(""));
        list
    }

    fn worker_items(&self) -> Vec<Item> {
        let now = match &self.works.mode {
            Mode::Draft(draft) => draft.bot.clone(),
            _ => None,
        };
        let mut list = vec![Item::new("봇 없이", Do::Worker(None)).on(now.is_none())];
        list.extend(self.flows.bots.iter().map(|b| {
            let on = now.as_ref() == Some(&b.id);
            let item = Item::new(b.name.clone(), Do::Worker(Some(b.id.clone()))).on(on);
            item.value(one_line(&b.role))
        }));
        list
    }

    fn place_items(&self) -> Vec<Item> {
        let now = self.crew_folder();
        let mut folders = self.works.settings.recent_folders.clone();
        folders.extend(self.layout.nodes.iter().filter_map(|n| n.node.cwd.clone()));
        folders.extend(now.clone());
        let mut seen = BTreeSet::new();
        folders.retain(|f| seen.insert(f.clone()));
        let item = |folder: String| {
            let name = folder.rsplit('/').next().unwrap_or(&folder).to_owned();
            let on = now.as_ref() == Some(&folder);
            Item::new(name, Do::Place(folder.clone()))
                .value(folder)
                .on(on)
        };
        let find = Item::new("Finder에서 고르기", Do::FindPlace);
        folders.into_iter().map(item).chain([find]).collect()
    }

    fn handle_items(&self) -> Vec<Item> {
        let bot = self.crew_bot().and_then(|id| self.worker(&id));
        let Some(bot) = bot else {
            return Vec::new();
        };
        let flows = self.flows.list.iter().map(|flow| {
            let folder = flow
                .folder
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let value = match flow.enabled {
                true => folder.into_owned(),
                false => format!("{folder} · 꺼짐"),
            };
            Item::new(
                flow.name.clone(),
                Do::Handle(bot.id.clone(), flow.id.clone()),
            )
            .value(value)
            .on(bot.workflows.contains(&flow.id))
        });
        flows.collect()
    }

    fn group_items(&self) -> Vec<Item> {
        let Some(bot) = self.crew_bot() else {
            return Vec::new();
        };
        let group = self.works.settings.groups.get(&bot);
        let group = group.cloned().unwrap_or_default();
        let nodes = self.layout.nodes.iter().map(|p| &p.node);
        let nodes: Vec<_> = nodes
            .filter(|n| !is_group(n))
            .filter(|n| !self.works.settings.hands.contains_key(&n.address))
            .collect();
        let mut folders: BTreeSet<String> = group.folders.clone();
        folders.extend(nodes.iter().filter_map(|n| n.cwd.clone()));
        folders.extend(self.works.settings.recent_folders.iter().take(5).cloned());
        let first = |i: usize, item: Item, head: &'static str| match i {
            0 => item.head(head),
            _ => item,
        };
        let folders = folders.into_iter().enumerate().map(|(i, folder)| {
            let name = folder.rsplit('/').next().unwrap_or(&folder).to_owned();
            let on = group.folders.contains(&folder);
            let act = Do::KeepFolder(bot.clone(), folder.clone());
            first(
                i,
                Item::new(name, act).value(folder).on(on),
                "폴더. 앞으로 띄울 세션도 맡음",
            )
        });
        let sessions = nodes.into_iter().enumerate().map(|(i, n)| {
            let on = group.sessions.contains(&n.address);
            let act = Do::KeepSession(bot.clone(), n.address.clone());
            first(i, Item::new(one_line(&n.label), act).on(on), "세션")
        });
        folders.chain(sessions).collect()
    }

    fn press_menu(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(act) = self.menu_items().into_iter().nth(at).and_then(|i| i.act) else {
            return;
        };
        if let Do::Page(page) = act {
            if let Some(menu) = &mut self.menu {
                menu.page = page;
                menu.pick = 0;
                menu.scroll = ScrollHandle::new();
            }
            // 지금 값에서 시작한다.
            let on = self.menu_items().iter().position(|i| i.on);
            if let (Some(menu), Some(on)) = (&mut self.menu, on) {
                menu.pick = on;
                menu.scroll.scroll_to_item(on);
            }
            cx.notify();
            return;
        }
        let draft = self.menu.as_ref().is_some_and(|m| m.draft);
        match act.stays() {
            true => {
                if let Some(menu) = &mut self.menu {
                    menu.pick = at;
                }
            }
            false => self.menu = None,
        }
        // 고르기 전에는 원래 세션의 권한을 넘지 않는다.
        let usual = match (&self.works.mode, self.selected_work()) {
            (Mode::Draft(d), _) if draft => d.grant,
            (_, Some(work)) => work.record.spec.grant,
            _ => self.works.settings.grant,
        };
        match act {
            Do::Page(_) => {}
            Do::BotPage(leaf) => {
                self.menu = None;
                self.open_map_bot(leaf, window, cx);
            }
            Do::Talk => {
                let shut = self.detail != Detail::Open;
                self.detail = Detail::Open;
                self.load_history(cx);
                if shut {
                    self.traces.open = false;
                }
                self.toggle_talk(cx);
            }
            Do::Open => {
                self.detail = Detail::Open;
                self.clear_input(window, cx);
                self.load_history(cx);
            }
            Do::Grant(grant) => self.tune_now(|t| t.grant = grant, window, cx),
            Do::Model(model) => {
                let models = self.works.models.iter();
                let efforts: Vec<String> = models
                    .filter(|m| m.model == model)
                    .flat_map(|m| m.efforts.clone())
                    .collect();
                self.tune_now(
                    |t| {
                        t.model = Some(model);
                        if t.effort.as_ref().is_none_or(|e| !efforts.contains(e)) {
                            let medium = efforts.iter().find(|e| *e == "medium");
                            t.effort = medium.or(efforts.first()).cloned();
                        }
                    },
                    window,
                    cx,
                );
            }
            Do::Effort(effort) => self.tune_now(|t| t.effort = Some(effort), window, cx),
            Do::Review(by) => {
                if draft {
                    if let Mode::Draft(draft) = &mut self.works.mode {
                        draft.review = by;
                    }
                } else if let Some(address) = self.selected_node().map(|n| n.address.clone()) {
                    self.set_review(&address, by, cx);
                }
            }
            Do::Qa(by) => self.change_qa(draft, cx, |plan| {
                *plan = by.map(|by| qa::Plan {
                    by,
                    ..plan.take().unwrap_or(qa::Plan::new(usual))
                })
            }),
            Do::Tool(tool) => self.change_qa(draft, cx, |plan| {
                let plan = plan.get_or_insert(qa::Plan::new(usual));
                match tool {
                    Some(tool) => plan.turn(tool),
                    None => plan.tools.clear(),
                }
            }),
            Do::QaGrant(grant) => self.change_qa(draft, cx, |plan| {
                plan.get_or_insert(qa::Plan::new(usual)).grant = grant;
            }),
            Do::Guide => self.open_guide(window, cx),
            Do::Keeper(bot) => {
                let sessions = self.menu_targets();
                self.set_keeper(&sessions, bot.as_deref(), cx);
            }
            Do::KeepFolder(bot, folder) => self.turn_folder(&bot, &folder, cx),
            Do::KeepSession(bot, address) => {
                let has = self.works.settings.groups.get(&bot);
                let has = has.is_some_and(|g| g.sessions.contains(&address));
                let bot = (!has).then_some(bot);
                self.set_keeper(&[address], bot.as_deref(), cx);
            }
            Do::Handle(bot, flow) => self.turn_handler(&bot, &flow, cx),
            Do::Worker(bot) => self.hire(bot),
            Do::Place(folder) => self.set_place(folder.into(), cx),
            Do::FindPlace => self.find_place(cx),
            Do::Bots => window.dispatch_action(Box::new(Crew), cx),
            Do::Give(to) => {
                if let Some(from) = self.selected_work().map(|w| w.key) {
                    self.link(from, to);
                    self.refresh(cx);
                }
            }
            Do::Split(method) => self.split_from_here(method, window, cx),
            Do::Snooze(at) => {
                if let Some(address) = self.selected_node().map(|n| n.address.clone()) {
                    self.snooze(address, at, cx);
                }
            }
            Do::ViewDiff => self.open_session_diff(cx),
            Do::OpenExternal(app) => {
                if let Some(cwd) = self.selected_node().and_then(|n| n.cwd.clone()) {
                    self.open_external(app, cwd.into(), cx);
                }
            }
            Do::Command(key) => {
                if let Some(command) = COMMANDS.iter().find(|c| c.key == key) {
                    window.dispatch_action((command.action)(), cx);
                }
            }
        }
        cx.notify();
    }

    /// 이 세션의 폴더에서 새 작업을 연다. 지난 답을 미리 적어 두어 사람이 고치고 시작한다.
    fn split_from_here(
        &mut self,
        method: Option<Pattern>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = self.selected_node().map(|n| one_line(&n.label));
        let last = self.chat().iter().rev().find_map(|line| match line {
            Line::Agent(text) => Some(text.trim().chars().take(SO_FAR).collect::<String>()),
            _ => None,
        });
        let mut text = format!(
            "'{}'에서 하던 일을 이어서 나눠 진행해 주세요.",
            label.unwrap_or_default()
        );
        if let Some(last) = last {
            text += &format!("\n\n지금까지:\n{last}");
        }
        self.method_next = Some(method);
        self.works.mode = Mode::Compose;
        self.type_text(&text, window, cx);
    }

    pub(crate) fn render_menu(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let menu = self.menu.as_ref()?;
        let muted = color(theme.muted);
        let small = move || {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .px(px(10.0))
                .h(px(26.0))
                .text_size(px(12.0))
                .text_color(muted)
        };
        let title: AnyElement = match menu.page {
            Page::Root => {
                let label = self.selected_node().map(|n| one_line(&n.label));
                small()
                    .child(div().truncate().child(label.unwrap_or_default()))
                    .into_any_element()
            }
            page if menu.draft || page.in_crew() => small().child(page.title()).into_any_element(),
            page => small()
                .id("menu-back")
                .role(Role::Button)
                .aria_label("앞 메뉴로")
                .debug_selector(|| "menu-back".into())
                .rounded(px(7.0))
                .cursor_pointer()
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.leave_menu();
                    cx.notify();
                }))
                .child("‹")
                .child(page.title())
                .into_any_element(),
        };
        let items = self.menu_items();
        let empty = items.is_empty();
        let rows = items.into_iter().enumerate().map(|(i, item)| {
            let able = item.act.is_some();
            let deeper = matches!(item.act, Some(Do::Page(_)));
            let wide = menu.page == Page::Split;
            let name = item.label.clone();
            let spoken = SharedString::from(format!("{name} {}", item.value));
            let head = item.head.map(|head| {
                let line = div().flex_none().mt(px(4.0)).pt(px(4.0));
                let line = line.border_t_1().border_color(color(theme.border));
                line.when(!head.is_empty(), |el| el.child(small().child(head)))
            });
            let check = div().flex_none().w(px(14.0));
            let value = div()
                .text_size(px(12.0))
                .text_color(muted)
                .child(item.value.clone());
            let label = div()
                .flex_none()
                .max_w(px(if item.value.is_empty() { 240.0 } else { 170.0 }))
                .truncate()
                .when(item.alert, |el| el.text_color(color(theme.attention)))
                .child(item.label);
            let line = div()
                .id(("menu", i))
                .debug_selector(move || format!("menu-{name}"))
                .role(Role::MenuItem)
                .aria_label(spoken)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.0))
                .min_h(px(30.0))
                .px(px(8.0))
                .rounded(px(7.0))
                .when(able && i == menu.pick, |el| el.bg(color(theme.selection)))
                .when(!able, |el| el.opacity(0.5))
                .when(able, |el| {
                    el.cursor_pointer()
                        .hover(|el| el.bg(color(theme.selection)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.press_menu(i, window, cx);
                        }))
                })
                .when(menu.page != Page::Root && !wide, |el| {
                    el.child(check.when(item.on, |el| el.child("✓")))
                });
            let line = match wide {
                true => line.py(px(5.0)).child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(label)
                        .child(value.line_height(px(16.0))),
                ),
                false => line
                    .child(label)
                    .child(div().flex_1())
                    .child(value.min_w_0().truncate())
                    .when(deeper, |el| {
                        el.child(div().flex_none().text_color(muted).child("›"))
                    }),
            };
            div()
                .flex()
                .flex_col()
                .flex_none()
                .children(head)
                .child(line)
        });
        let note = match menu.page {
            Page::Review => Some(
                "일을 마칠 때마다 바뀐 파일을 보냅니다. 문제가 나오면 한 번 돌려보내고, 다시 나오면 멈추고 알립니다.",
            ),
            Page::Qa => Some(
                "새 세션이 앱을 띄워 직접 써 봅니다. `모두 묻기`면 명령마다 승인이 필요합니다. codex는 `모두 허용`이어야 서버와 브라우저를 띄울 수 있습니다.",
            ),
            Page::Keeper | Page::Group => Some(
                "세션이 답을 마칠 때마다 봇이 읽고 다음 일을 정합니다. 승인 요청에는 봇이 답하지 않습니다.",
            ),
            Page::Handle => Some(
                "맡은 세션에서 문제를 찾으면 봇이 알맞은 것을 골라 시작합니다. 끝나면 결과를 보고 다음 일을 정합니다.",
            ),
            Page::Split => Some("이 폴더에서 새 작업을 엽니다. 지금 세션은 그대로 둡니다."),
            Page::Grant => Some("일하는 중에도 바꿀 수 있습니다."),
            Page::Model => Some("일하는 중이면 이번 차례가 끝난 뒤 바뀝니다."),
            _ => None,
        };
        let panel = popup("session-menu", "세션 메뉴", WIDTH, theme)
            .role(Role::Menu)
            .max_h(window.viewport_size().height - px(16.0))
            .flex()
            .flex_col()
            .font_family(".SystemUIFont")
            .text_color(color(theme.text))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }))
            .child(title)
            .children((menu.page == Page::Root).then(|| self.render_facts(theme)))
            .child(
                div()
                    .id("menu-list")
                    .track_scroll(&menu.scroll)
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .when(empty, |el| el.child(small().child("고를 것이 없음")))
            .children(note.map(|note| {
                div()
                    .px(px(10.0))
                    .pt(px(6.0))
                    .pb(px(4.0))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(muted)
                    .child(note)
            }));
        Some(
            deferred(
                anchored()
                    .position(menu.at)
                    .snap_to_window_with_margin(px(8.0))
                    .child(panel),
            )
            .with_priority(1),
        )
    }

    /// 대화 머리에 두지 않는 세션의 정보
    fn render_facts(&self, theme: Theme) -> impl IntoElement + use<> {
        let mut facts: Vec<(&'static str, String)> = Vec::new();
        if let Some(node) = self.selected_node() {
            if let Some(cwd) = &node.cwd {
                facts.push(("폴더", shorten(cwd)));
            }
            if let Some(work) = self.selected_work() {
                facts.push(("방식", self.manner_of(work)));
            }
            if let Some(usage) = self.vital(node).usage {
                let mut text = usage_text(usage);
                // 모델의 컨텍스트는 1M이지만 Claude Code가 먼저 압축한다.
                if node.agent == "claude" && usage.size == Some(400_000) {
                    text.push_str(". 약 367k에서 자동 압축, 모델 한도는 1M");
                }
                facts.push(("컨텍스트", text));
            }
            if let Some(m) = self.metrics.sessions.get(&node.address) {
                let mut text = format!(
                    "CPU {} · 메모리 {}",
                    format_cpu(m.cpu_percent),
                    format_bytes(m.memory_bytes)
                );
                if m.process_count > 1 {
                    text.push_str(&format!(" · 프로세스 {}개", m.process_count));
                }
                if m.start_time > 0 || m.run_time > 0 {
                    text.push_str(&format!(" · {}", format_since(m.start_time, m.run_time)));
                }
                facts.push(("자원", text));
            }
        }
        let rows = facts.into_iter().map(|(name, text)| {
            div()
                .flex()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_none()
                        .w(px(48.0))
                        .text_color(color(theme.muted))
                        .child(name),
                )
                .child(div().flex_1().min_w_0().child(text))
        });
        div()
            .id("session-facts")
            .flex_none()
            .debug_selector(|| "session-facts".into())
            .px(px(10.0))
            .pb(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .text_size(px(12.0))
            .line_height(px(17.0))
            .children(rows)
    }

    /// 세션의 메뉴를 여는 단추
    pub(crate) fn render_menu_button(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id("session-settings")
            .debug_selector(|| "session-settings".into())
            .role(Role::Button)
            .aria_label("이 세션의 설정 열기")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .h(px(26.0))
            .px(px(9.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(color(theme.border))
            .bg(color(theme.panel))
            .text_size(px(12.0))
            .font_weight(FontWeight::NORMAL)
            .cursor_pointer()
            .hover(|el| el.bg(color(theme.selection)))
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                // 버튼 자체를 덮지 않게 버튼 바로 아래에 띄운다.
                let at = gpui::point(event.position().x, event.position().y + px(18.0));
                this.open_menu(at, Page::Root, cx);
            }))
            .child(icon(Icon::Settings, 14.0, theme.muted))
            .child("세션 설정")
    }
}
