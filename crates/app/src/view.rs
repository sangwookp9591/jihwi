use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, App, Bounds, Context, Entity, FocusHandle,
    Focusable, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder,
    Pixels, Point, Role, ScrollEvent, ScrollHandle, SharedString, Window, anchored, canvas,
    deferred, div, ease_out_quint, img, point, prelude::*, px,
};
use jihwi_core::{
    budget::BudgetState,
    graph,
    layout::{self, Layout, Link, Placed, Step},
    metrics::{
        SystemSnapshot, format_bytes, format_cpu, format_duration, format_memory_pair, format_since,
    },
    model::{Certainty, Fact, LinkKind, age_seconds, ago},
    session::Line,
    supervisor::MentionState,
    transcript::Vital,
    watch::{self, Trouble},
};

use crate::{
    bot::BotState,
    command::{
        self, COMMANDS, Delete, Dismiss, Finish, HistoryNext, HistoryPrev, MoveDown, MoveLeft,
        MoveRight, MoveUp, NextAttention, Open, Processes, ShowCommands, TogglePick, ZoomIn,
        ZoomOut, ZoomReset,
    },
    crew_map::is_group,
    desk::Leaf,
    flow_edit::Act,
    flows::{Flows, Gone},
    frame::{Icon, SIDE, icon},
    input::TextInput,
    processes::{Diagnosis, ProcessSort},
    progress::{Check, Progress, RunCheck, default_run, short_model, usage_text},
    run::Runs,
    theme::{Theme, Tone, color, state_label, tone},
    work::{Mode, Purpose, Works},
};

/// 고른 세션에 하는 일. `⌘K` 창에서 따로 묶는다.
const OF_SESSION: [&str; 15] = [
    "enter",
    "cmd-m",
    "cmd-shift-p",
    "cmd-shift-f",
    "cmd-y",
    "cmd-shift-y",
    "cmd-.",
    "cmd-t",
    "cmd-l",
    "cmd-d",
    "cmd-shift-h",
    "cmd-shift-l",
    "cmd-e",
    "cmd-backspace",
    "cmd-o",
];

#[derive(Clone, Copy)]
enum Entry {
    Command(&'static command::Command),
    /// 지도에서의 순서
    Session(usize),
}

impl Entry {
    fn group(&self) -> &'static str {
        match self {
            Entry::Command(c) if OF_SESSION.contains(&c.key) => "이 세션",
            Entry::Command(_) => "앱",
            Entry::Session(_) => "세션",
        }
    }
}

const NODE_WIDTH: f32 = 272.0;
const NODE_HEIGHT: f32 = 60.0;
const COLUMN: f32 = 332.0;
const ROW: f32 = 72.0;
pub(crate) const MARGIN: f32 = 24.0;
const TOP: f32 = 46.0;
/// 입력 카드와 둘레의 여백
const BOTTOM: f32 = 106.0;
/// 봇 화면은 입력칸이 본문에 있어 아래에 키 안내만 둔다.
const CREW_BOTTOM: f32 = 36.0;
const DETAIL: f32 = 340.0;
/// 한 번에 보이는 키 안내의 수
const HINTS: usize = 3;
/// 계획, 진행, 승인 요청을 두는 오른쪽 패널의 폭
const SIDE_PANEL: f32 = 480.0;
/// 대화를 읽을 수 있는 너비
const CHAT: f32 = 520.0;
/// 작업 중 표시가 한 번 밝아졌다 어두워지는 시간. 시선을 끌지 않게 숨 쉬는 속도로 둔다.
const BREATH: Duration = Duration::from_millis(2800);
/// 가장 어두울 때의 진하기. 꺼진 것처럼 보이지 않게 한다.
const DIMMEST: f32 = 0.4;
/// 변화가 느려서 초당 15번이면 부드럽다. 화면 주사율로 그리면 전력을 많이 쓴다.
const BREATH_STEP: Duration = Duration::from_millis(66);
const REST: Duration = Duration::from_millis(500);
/// 이 시간 안에 주고받은 메시지는 진하게 그린다.
const RECENT_SECONDS: i64 = 300;
const ENTER: Duration = Duration::from_millis(250);
pub(crate) const LEAVE: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Detail {
    Closed,
    Open,
    Closing,
}

pub type OpenExternal = std::sync::Arc<
    dyn Fn(jihwi_core::external::ExternalApp, &std::path::Path) -> anyhow::Result<()> + Send + Sync,
>;

#[derive(Debug, Clone)]
pub struct BudgetLine {
    pub name: String,
    pub state: BudgetState,
    /// 상태를 정한 한도와 초기화까지 남은 기간
    pub note: Option<String>,
}

pub struct Jihwi {
    pub(crate) input: Entity<TextInput>,
    pub(crate) works: Works,
    pub(crate) runs: Runs,
    pub vitals: HashMap<String, Vital>,
    /// 하위 세션마다 시킨 쪽과 주고받은 횟수
    pub talks: jihwi_core::talk::Talks,
    pub(crate) traces: crate::trace::Traces,
    /// 서비스 이름과 아이콘 파일
    pub icons: HashMap<&'static str, PathBuf>,
    pub(crate) checks: HashMap<String, Check>,
    pub(crate) reviews: HashMap<String, crate::after::Review>,
    /// 방금 다른 세션을 리뷰한 세션
    pub(crate) judged: HashSet<String>,
    /// 오른쪽 클릭으로 연 메뉴
    pub(crate) menu: Option<crate::menu::Menu>,
    /// 메뉴에서 고른, 다음 새 작업의 처리 방식
    pub(crate) method_next: Option<Option<jihwi_core::plan::Pattern>>,
    /// 다음 새 작업을 할 봇
    pub(crate) bot_next: Option<String>,
    /// 다음 새 작업을 이어서 할 남은 worktree
    pub(crate) place_next: Option<std::path::PathBuf>,
    pub(crate) crew: crate::crew::Crew,
    /// 봇을 뺀 지도의 세션과, 거기에 더한 봇
    pub(crate) map_facts: Vec<Fact>,
    pub(crate) map_bots: Vec<Fact>,
    pub(crate) errands: crate::errand::Errands,
    pub(crate) builds: crate::builds::Builds,
    pub(crate) grounds: crate::ground::Grounds,
    /// 앱을 켠 뒤로 응답이 끝난 세션
    pub(crate) answered: HashSet<String>,
    /// 밖에서 시작한 세션마다 마지막으로 본 답
    pub(crate) last_answers: HashMap<String, String>,
    pub(crate) run: RunCheck,
    /// 답을 못 받거나 멈춘 듯한 세션
    pub(crate) troubles: HashMap<String, Trouble>,
    /// 직접 띄운 세션의 상태가 바뀐 시각
    since: HashMap<String, (String, Instant)>,
    /// 열어 본 밖의 세션과 그 대화. 저장하지 않는다.
    pub(crate) history: Option<(String, Vec<Line>)>,
    /// 작업 중 표시의 진하기
    pub(crate) glow: f32,
    /// 수집기가 밖에서 본 것. 직접 띄운 세션은 `works`가 더 정확하게 안다.
    pub(crate) observed: Vec<Fact>,
    pub(crate) layout: Layout,
    recent: Vec<bool>,
    /// 새로 고쳐도 같은 세션을 가리키도록 위치가 아닌 주소로 기억한다.
    pub(crate) selected: Option<String>,
    /// 저절로 골라진 것이 아니라 사람이 지도에서 골랐는지
    pub(crate) aimed: bool,
    /// 일괄 끝내기·삭제를 위해 다중 선택한 세션 주소
    pub(crate) picked: HashSet<String>,
    pub(crate) detail: Detail,
    /// 끄면 채팅을 세션 지도와 나란히 본다.
    pub(crate) chat_wide: bool,
    /// 왼쪽 목록에서 쉬는 세션을 펼쳤는지
    pub(crate) show_resting: bool,
    /// 다른 곳으로 가느라 두고 온 새 작업의 글
    pub(crate) unsent: String,
    /// 세션 주소별 작성 중 초안
    pub(crate) drafts: HashMap<String, String>,
    /// 보낸 메시지 히스토리 (최대 50개)
    pub(crate) sent_history: Vec<String>,
    pub(crate) history_cursor: Option<usize>,
    pub(crate) file_pick: usize,
    pub(crate) file_cache: Option<(PathBuf, Instant, Vec<String>)>,
    pub(crate) palette: Option<usize>,
    palette_scroll: ScrollHandle,
    pub(crate) side_scroll: ScrollHandle,
    /// 마지막으로 보이게 한 것
    side_at: Option<SideAt>,
    pub(crate) query: String,
    pub(crate) budgets: Vec<BudgetLine>,
    pub metrics: SystemSnapshot,
    pub(crate) diagnosis: Diagnosis,
    pub(crate) bot: BotState,
    pub(crate) flows: Flows,
    pub(crate) settings_file: Option<PathBuf>,
    /// 앱이 꺼져도 세션이 남게 하는 곳. 없으면 앱과 함께 끝난다.
    pub(crate) stay: Option<crate::stay::Stay>,
    pub(crate) awake: Option<jihwi_core::awake::Awake>,
    pub(crate) approvals: crate::inbox::Approvals,
    /// 선택지로 물은 것에 고른 답
    pub(crate) choice: crate::choose::Choosing,
    /// 인앱 코드 diff 모달과 접기 상태
    pub(crate) diff: crate::diff::DiffView,
    /// 이 Mac에 설치된 외부 에디터·터미널·Finder 목록
    pub(crate) external_apps: Vec<jihwi_core::external::ExternalApp>,
    /// 외부 앱 열기 실행기 (테스트에서 교체 가능)
    pub(crate) opener: OpenExternal,
    /// 설정 파일을 읽지 못했는지. 처음 저장할 때 그 파일을 따로 남긴다.
    pub(crate) settings_unread: bool,
    scroll: Point<Pixels>,
    /// 세션 지도 배율 (0.60 ~ 1.25)
    pub(crate) zoom: f32,
    /// 빈 배경을 끌어 이동할 때의 시작 마우스 위치와 시작 스크롤
    drag_pan: Option<(Point<Pixels>, Point<Pixels>)>,
    notice: Option<SharedString>,
    /// 키 안내를 모두 펼친 화면. 다른 화면으로 가면 닫힌 것으로 본다.
    all_hints: Option<Purpose>,
    /// 화면 견본을 찍을 때만 시스템 설정 대신 쓴다.
    pub theme: Option<Theme>,
}

impl Jihwi {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(TextInput::new);
        cx.observe_in(&input, window, |this, input, window, cx| {
            let text = input.read(cx).text().trim().to_owned();
            if text.to_lowercase() != this.query {
                this.query = text.to_lowercase();
                this.query_changed(&text, window, cx);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        window.focus(&input.focus_handle(cx), cx);
        cx.spawn(async move |this, cx| {
            let start = Instant::now();
            let mut wait = BREATH_STEP;
            loop {
                cx.background_executor().timer(wait).await;
                let Ok(breathing) = this.update(cx, |this, cx| this.breathe(start.elapsed(), cx))
                else {
                    break;
                };
                wait = if breathing { BREATH_STEP } else { REST };
            }
        })
        .detach();
        Self {
            input,
            works: Works::default(),
            runs: Runs::default(),
            vitals: HashMap::new(),
            talks: HashMap::new(),
            traces: Default::default(),
            icons: HashMap::new(),
            checks: HashMap::new(),
            answered: HashSet::new(),
            last_answers: HashMap::new(),
            run: default_run(),
            troubles: HashMap::new(),
            since: HashMap::new(),
            history: None,
            glow: 1.0,
            observed: Vec::new(),
            layout: Layout::default(),
            recent: Vec::new(),
            selected: None,
            aimed: false,
            picked: HashSet::new(),
            detail: Detail::Closed,
            chat_wide: true,
            show_resting: false,
            unsent: String::new(),
            drafts: HashMap::new(),
            sent_history: Vec::new(),
            history_cursor: None,
            file_pick: 0,
            file_cache: None,
            palette: None,
            palette_scroll: ScrollHandle::new(),
            side_scroll: ScrollHandle::new(),
            side_at: None,
            query: String::new(),
            budgets: Vec::new(),
            metrics: SystemSnapshot::default(),
            diagnosis: Diagnosis::default(),
            bot: BotState::default(),
            flows: Flows::default(),
            settings_file: None,
            stay: None,
            awake: None,
            approvals: Default::default(),
            choice: Default::default(),
            diff: Default::default(),
            external_apps: jihwi_core::external::detect_installed(),
            opener: std::sync::Arc::new(jihwi_core::external::open_in),
            reviews: HashMap::new(),
            judged: HashSet::new(),
            menu: None,
            method_next: None,
            bot_next: None,
            place_next: None,
            crew: Default::default(),
            map_facts: Vec::new(),
            map_bots: Vec::new(),
            errands: Default::default(),
            builds: Default::default(),
            grounds: Default::default(),
            settings_unread: false,
            scroll: point(px(0.0), px(0.0)),
            zoom: 1.0,
            drag_pan: None,
            notice: Some("세션을 찾는 중".into()),
            all_hints: None,
            theme: None,
        }
    }

    pub fn set_facts(&mut self, facts: Vec<Fact>, cx: &mut Context<Self>) {
        self.observed = facts;
        self.yield_sessions();
        self.go_on_cut(cx);
        self.show_working(cx);
        self.refresh(cx);
        self.load_history(cx);
    }

    pub fn graph_zoom(&self) -> f32 {
        self.zoom
    }

    pub fn all_session_folder_labels(&self) -> Vec<String> {
        self.layout
            .nodes
            .iter()
            .filter_map(|p| self.place_name(&p.node))
            .collect()
    }

    pub fn replace_opener(
        &mut self,
        apps: Vec<jihwi_core::external::ExternalApp>,
        opener: OpenExternal,
    ) {
        self.external_apps = apps;
        self.opener = opener;
    }

    pub(crate) fn open_external(
        &mut self,
        app: jihwi_core::external::ExternalApp,
        folder: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let opener = self.opener.clone();
        let label = app.label();
        cx.spawn(async move |this, cx| {
            let opened = cx
                .background_spawn(async move { opener(app, &folder) })
                .await;
            this.update(cx, |this, cx| {
                this.works.warning = Some(match opened {
                    Ok(()) => crate::alert::Alert::info(format!("{label}에서 열음")),
                    Err(e) => crate::alert::Alert::failed(format!("{e:#}")),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 밖에서 본 세션과 직접 띄운 세션을 합쳐 다시 배치한다.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let mut own = self.works.facts();
        own.extend(self.runs.links(|place| {
            let work = self.works.seated(place)?;
            Some(work.record.address.clone())
        }));
        let keys: Vec<String> = own.iter().map(Fact::key).collect();
        let mut pids: HashMap<String, u32> = HashMap::new();
        let mut facts: Vec<Fact> = Vec::with_capacity(self.observed.len() + own.len());
        for fact in self.works.settings.visible(&self.observed) {
            if !keys.contains(&fact.key()) {
                facts.push(fact.clone());
            } else if let Fact::Node {
                address,
                pid: Some(pid),
                ..
            } = fact
            {
                pids.insert(address.clone(), *pid);
            }
        }
        facts.extend(own.into_iter().map(|mut fact| {
            if let Fact::Node { address, pid, .. } = &mut fact {
                *pid = pids.get(address).copied();
            }
            fact
        }));
        self.wake_snoozed(&facts, cx);
        let snoozed = &self.works.settings.snoozed;
        facts.retain(|fact| match fact {
            Fact::Node { address, .. } | Fact::Alias { address, .. } => {
                !snoozed.contains_key(address)
            }
            Fact::Link { from, to, .. } => !snoozed.contains_key(from) && !snoozed.contains_key(to),
        });
        self.map_bots = self.bot_facts(&facts);
        self.map_facts = facts.clone();
        facts.extend(self.map_bots.iter().cloned());
        let before: Vec<(String, String)> = self
            .layout
            .nodes
            .iter()
            .map(|n| (n.node.address.clone(), n.node.state.clone()))
            .collect();
        let graph = graph::build(&facts);
        self.find_troubles(&graph, cx);
        self.set_layout(layout::layout(&graph), cx);
        self.note_progress(&before, cx);
        self.wake(cx);
        self.stay_awake();
        self.keep_sessions();
    }

    fn find_troubles(&mut self, graph: &graph::Graph, cx: &Context<Self>) {
        let now = cx.background_executor().now();
        let mut since = std::mem::take(&mut self.since);
        for node in graph.node_weights() {
            if self.record(&node.address).is_some() {
                let old = since.remove(&node.address);
                let old = old.filter(|(state, _)| *state == node.state);
                let entry = old.unwrap_or_else(|| (node.state.clone(), now));
                self.since.insert(node.address.clone(), entry);
            }
        }
        self.troubles = watch::troubles(graph, |address| match self.since.get(address) {
            // 쉬던 세션에 새 일을 시키면 그때부터 센다.
            Some((_, changed)) => {
                let last = self.works.touched(address).unwrap_or(*changed);
                Some(now.saturating_duration_since(last.max(*changed)))
            }
            None => self.vitals.get(address)?.quiet,
        });
    }

    /// 사람이 봐야 하는 세션인지
    fn needs_person(&self, node: &graph::Node) -> bool {
        !is_group(node)
            && (tone(&node.state) == Tone::Attention
                || self.troubles.contains_key(&node.address)
                || self.care_waits(&node.address))
    }

    fn breathe(&mut self, elapsed: Duration, cx: &mut Context<Self>) -> bool {
        let working = |n: &Placed| tone(&n.node.state) == Tone::Active;
        // 워크플로우 화면에서는 모델이 그리는 동안에만 불빛이 숨 쉰다.
        let shown = match self.in_flows() {
            true => self.flows.thinking.is_some(),
            false => self.layout.nodes.iter().any(working),
        };
        let breathing = shown && !cx.reduce_motion();
        let glow = if breathing { glow(elapsed) } else { 1.0 };
        if glow != self.glow {
            self.glow = glow;
            cx.notify();
        }
        breathing
    }

    fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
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
        self.picked
            .retain(|addr| self.layout.nodes.iter().any(|n| &n.node.address == addr));
        let nodes = &self.layout.nodes;
        self.notice = nodes
            .iter()
            .all(|n| is_group(&n.node))
            .then(|| "살아 있는 세션이 없음".into());
        if self.selected_index().is_none() {
            let nodes = &self.layout.nodes;
            let first = nodes.iter().find(|n| n.node.agent != "bot");
            let first = first.or(nodes.first());
            self.selected = first.map(|n| n.node.address.clone());
            self.aimed = false;
            if self.detail == Detail::Open {
                self.detail = Detail::Closed;
            }
        }
        cx.notify();
    }

    pub fn set_budgets(&mut self, budgets: Vec<BudgetLine>, cx: &mut Context<Self>) {
        self.budgets = budgets;
        self.slow_run();
        cx.notify();
    }

    pub fn set_metrics(&mut self, metrics: SystemSnapshot, cx: &mut Context<Self>) {
        let before = self.metrics.host.pressure();
        let after = metrics.host.pressure();
        self.metrics = metrics;
        if after != before {
            let max = self.works.settings.sessions.max(1);
            let eff = self.effective_sessions();
            let level = match after {
                jihwi_core::metrics::ResourcePressure::Normal => "보통",
                jihwi_core::metrics::ResourcePressure::Elevated => "높음",
                jihwi_core::metrics::ResourcePressure::High => "포화",
            };
            self.runs.record_event(
                "resource_limit",
                "metrics",
                "scheduler",
                &format!("PC 자원 {level}: 동시 실행 상한 {eff}/{max}"),
                "",
            );
            self.rebalance_runs();
            self.runs.refresh_ledger_file();
            if after < before {
                self.start_waiting(cx);
            }
        }
        cx.notify();
    }

    pub fn known_pids(&self) -> HashMap<u32, String> {
        self.layout
            .nodes
            .iter()
            .filter_map(|n| n.node.pid.map(|pid| (pid, n.node.address.clone())))
            .collect()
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

    pub fn chat_wide(&self) -> bool {
        self.chat_wide
    }

    pub fn palette_open(&self) -> bool {
        self.palette.is_some()
    }

    pub fn input_text(&self, cx: &App) -> String {
        self.input.read(cx).text().to_owned()
    }

    pub(crate) fn selected_index(&self) -> Option<usize> {
        self.layout.position(self.selected.as_deref()?)
    }

    pub(crate) fn has_nodes(&self) -> bool {
        !self.layout.nodes.is_empty()
    }

    pub(crate) fn can_move_sideways(&self) -> bool {
        self.has_nodes() && self.query.is_empty()
    }

    pub(crate) fn can_open(&self) -> bool {
        self.browsing() && self.selected_index().is_some() && self.detail != Detail::Open
    }

    pub(crate) fn can_dismiss(&self) -> bool {
        self.detail == Detail::Open
            || !self.browsing()
            || !self.query.is_empty()
            || !self.picked.is_empty()
            || self.aimed
            || self.menu.is_some()
    }

    pub(crate) fn can_toggle_pick(&self) -> bool {
        self.browsing() && self.selected_node().is_some_and(|n| !is_group(n))
    }

    pub(crate) fn toggle_pick(&mut self, _: &TogglePick, _: &mut Window, cx: &mut Context<Self>) {
        if !self.can_toggle_pick() {
            return;
        }
        if let Some(addr) = self.selected.clone() {
            self.toggle_pick_address(&addr, cx);
        }
    }

    pub(crate) fn toggle_pick_address(&mut self, address: &str, cx: &mut Context<Self>) {
        if !self.picked.remove(address) {
            self.picked.insert(address.to_owned());
        }
        cx.notify();
    }

    pub fn picked_count(&self) -> usize {
        self.picked.len()
    }

    pub(crate) fn can_show_commands(&self) -> bool {
        match self.purpose() {
            Purpose::Folder
            | Purpose::Planning
            | Purpose::Plan
            | Purpose::EditStep
            | Purpose::EditCheck
            | Purpose::Check
            | Purpose::Confirm => false,
            Purpose::Compose | Purpose::Instruct | Purpose::Answer => self.query.is_empty(),
            Purpose::Find => !self.is_new_work(),
            Purpose::Command
            | Purpose::Connect
            | Purpose::Settings
            | Purpose::Tune
            | Purpose::Snooze
            | Purpose::Menu
            | Purpose::Run
            | Purpose::Runs
            | Purpose::Proofs
            | Purpose::Processes
            | Purpose::Bot => true,
            Purpose::Inbox => self.query.is_empty(),
            Purpose::Flows | Purpose::Crew | Purpose::Guide | Purpose::Object => false,
        }
    }

    pub(crate) fn has_attention(&self) -> bool {
        self.browsing() && self.layout.nodes.iter().any(|n| self.needs_person(&n.node))
    }

    /// 입력한 글로 세션을 찾는 중인지
    pub(crate) fn finding(&self) -> bool {
        matches!(self.purpose(), Purpose::Find | Purpose::Connect) && !self.query.is_empty()
    }

    pub(crate) fn matches(&self, node: &Placed) -> bool {
        if !self.finding() {
            return true;
        }
        self.says(&node.node)
    }

    /// 입력한 글이 세션의 이름이나 폴더, 모델, 상태에 들어 있는지
    fn says(&self, n: &graph::Node) -> bool {
        [
            n.label.as_str(),
            &n.agent,
            n.model.as_deref().unwrap_or(""),
            state_label(&n.state),
            n.cwd.as_deref().unwrap_or(""),
        ]
        .iter()
        .any(|field| field.to_lowercase().contains(&self.query))
    }

    /// `⌘K` 창에 나오는 것. 고른 세션의 명령, 앱의 명령, 이름이 맞는 세션 순서다.
    fn entries(&self) -> Vec<Entry> {
        // 움직이고 닫는 키는 창 안에서 고를 까닭이 없다.
        let skip = ["cmd-k", "escape", "up", "down", "left", "right"];
        let usable = COMMANDS.iter().filter(|c| {
            !skip.contains(&c.key) && (c.when)(self) && c.label.to_lowercase().contains(&self.query)
        });
        let (own, app): (Vec<_>, Vec<_>) = usable.partition(|c| OF_SESSION.contains(&c.key));
        let mut entries: Vec<Entry> = own.into_iter().chain(app).map(Entry::Command).collect();
        if !self.query.is_empty() {
            let nodes = self.layout.nodes.iter().enumerate();
            entries.extend(
                nodes
                    .filter(|(_, n)| !is_group(&n.node) && self.says(&n.node))
                    .map(|(i, _)| Entry::Session(i)),
            );
        }
        entries
    }

    pub(crate) fn input_query(&self) -> &str {
        &self.query
    }

    fn query_changed(&mut self, text: &str, window: &Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.palette = Some(0);
            self.reveal_entry();
        } else if self.choice_typed(text) {
            // 물음에 직접 적는 답이다.
        } else if !text.is_empty() && self.addressee().is_some() {
            // 적은 글은 그대로 두고 채팅만 연다.
            self.detail = Detail::Open;
            self.load_history(cx);
        } else if self.purpose() == Purpose::Folder {
            self.find_folders(text);
            self.load_draft_branches(cx);
        } else if self.purpose() == Purpose::Processes {
            self.reset_process_row();
        } else if self.purpose() == Purpose::Bot {
            self.reset_bot_pick();
            self.aim_mention(text);
        } else if self.purpose() == Purpose::Instruct {
            self.file_pick = 0;
        } else if let Some(first) = self.in_reading_order().first().copied()
            && self
                .selected_index()
                .is_none_or(|i| !self.matches(&self.layout.nodes[i]))
        {
            self.select(first, window, cx);
        }
        cx.notify();
    }

    /// 찾는 말에 맞는 세션이 하나도 없으면 그 말은 새로 할 일이다.
    pub(crate) fn is_new_work(&self) -> bool {
        self.purpose() == Purpose::Find
            && !self.query.is_empty()
            && !self.layout.nodes.iter().any(|n| self.matches(n))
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

    pub(crate) fn select(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        let next_addr = self.layout.nodes[index].node.address.clone();
        let prev_addr = self.selected.clone();
        if prev_addr.as_deref() != Some(next_addr.as_str()) {
            // 한 요청에 적은 확인어가 다른 요청에 쓰이지 않게 한다.
            if self.field_in_ask() {
                self.clear_input(window, cx);
            }
            if self.purpose() == Purpose::Instruct
                && let Some(prev) = prev_addr
            {
                let current = self.input.read(cx).text().to_owned();
                if current.is_empty() {
                    self.drafts.remove(&prev);
                } else {
                    self.drafts.insert(prev, current);
                }
            }
            self.works.expanded_tools.clear();
            self.file_pick = 0;
            self.history_cursor = None;
            self.selected = Some(next_addr.clone());
            if self.detail == Detail::Open && self.browsing() {
                // 답할 것이 있으면 적던 글은 답한 뒤에 돌려준다.
                let held = self.purpose() == Purpose::Answer;
                let restored = self.drafts.get(&next_addr).filter(|_| !held);
                let restored = restored.cloned().unwrap_or_default();
                if self.input.read(cx).text() != restored {
                    self.input
                        .update(cx, |input, cx| input.set_text(&restored, window, cx));
                }
            }
        }
        self.reveal(index, window, cx);
        self.load_history(cx);
        cx.notify();
    }

    pub(crate) fn record_sent(&mut self, text: &str) {
        if self.sent_history.last().map(String::as_str) != Some(text) {
            self.sent_history.push(text.to_owned());
            if self.sent_history.len() > 50 {
                let drop = self.sent_history.len() - 50;
                self.sent_history.drain(..drop);
            }
        }
        self.history_cursor = None;
    }

    fn history_prev(&mut self, _: &HistoryPrev, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_browse_history() {
            return;
        }
        let next_idx = match self.history_cursor {
            Some(i) => i.saturating_sub(1),
            None => self.sent_history.len() - 1,
        };
        self.history_cursor = Some(next_idx);
        let text = self.sent_history[next_idx].clone();
        self.input
            .update(cx, |input, cx| input.set_text(&text, window, cx));
        cx.notify();
    }

    fn history_next(&mut self, _: &HistoryNext, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_browse_history() {
            return;
        }
        match self.history_cursor {
            Some(i) if i + 1 < self.sent_history.len() => {
                self.history_cursor = Some(i + 1);
                let text = self.sent_history[i + 1].clone();
                self.input
                    .update(cx, |input, cx| input.set_text(&text, window, cx));
            }
            Some(_) => {
                self.history_cursor = None;
                self.clear_input(window, cx);
            }
            None => {}
        }
        cx.notify();
    }

    fn file_mention_candidates(&mut self, cx: &Context<Self>) -> Vec<(usize, String)> {
        if self.purpose() != Purpose::Instruct {
            return Vec::new();
        }
        let raw = self.input.read(cx).text().to_owned();
        let Some((at_pos, query)) = crate::work::parse_file_mention(&raw) else {
            return Vec::new();
        };
        let Some(cwd) = self
            .selected_node()
            .and_then(|n| n.cwd.as_deref())
            .map(PathBuf::from)
        else {
            return Vec::new();
        };
        let stale = !matches!(
            &self.file_cache,
            Some((cached_cwd, at, _)) if cached_cwd == &cwd && at.elapsed() < Duration::from_secs(5)
        );
        if stale {
            let files = crate::work::scan_workspace_files(&cwd, "", 1000);
            self.file_cache = Some((cwd, Instant::now(), files));
        }
        let files = self
            .file_cache
            .as_ref()
            .map(|(_, _, f)| f.as_slice())
            .unwrap_or(&[]);
        files
            .iter()
            .filter(|rel| query.is_empty() || rel.to_lowercase().contains(&query))
            .take(8)
            .map(|rel| (at_pos, rel.clone()))
            .collect()
    }

    fn complete_file_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let candidates = self.file_mention_candidates(cx);
        let Some((at_pos, rel)) =
            candidates.get(self.file_pick.min(candidates.len().saturating_sub(1)))
        else {
            return false;
        };
        let raw = self.input.read(cx).text().to_owned();
        let prefix = raw.get(..*at_pos).unwrap_or("");
        let next = format!("{prefix}@{rel} ");
        self.file_pick = 0;
        self.input
            .update(cx, |input, cx| input.set_text(&next, window, cx));
        cx.notify();
        true
    }

    fn render_file_mention_popup(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let candidates = self.file_mention_candidates(cx);
        if candidates.is_empty() {
            return None;
        }
        let pick = self.file_pick.min(candidates.len() - 1);
        let rows = candidates
            .into_iter()
            .enumerate()
            .map(|(i, (at_pos, rel))| {
                let label = format!("@{rel}");
                row(theme, i == pick)
                    .id(("file-mention", i))
                    .role(Role::ListBoxOption)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let raw = this.input.read(cx).text().to_owned();
                        let prefix = raw.get(..at_pos).unwrap_or("");
                        let next = format!("{prefix}@{rel} ");
                        this.file_pick = 0;
                        this.input
                            .update(cx, |input, cx| input.set_text(&next, window, cx));
                        cx.notify();
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(label))
            });
        Some(
            popup("file-mentions", "파일 첨부", 420.0, theme)
                .role(Role::ListBox)
                .children(rows),
        )
    }

    fn step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(current) = self.palette {
            let last = self.entries().len().saturating_sub(1);
            self.palette = Some(match step {
                Step::Up => current.saturating_sub(1),
                Step::Down => (current + 1).min(last),
                _ => current,
            });
            self.reveal_entry();
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Folder {
            match step {
                Step::Up => self.step_draft(-1, 0, cx),
                Step::Down => self.step_draft(1, 0, cx),
                Step::Left => self.step_draft(0, -1, cx),
                Step::Right => self.step_draft(0, 1, cx),
            }
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Plan {
            match step {
                Step::Up => self.step_plan(-1, 0),
                Step::Down => self.step_plan(1, 0),
                Step::Left => self.step_plan(0, -1),
                Step::Right => self.step_plan(0, 1),
            }
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Run {
            match step {
                Step::Up => self.step_run(-1, 0, cx),
                Step::Down => self.step_run(1, 0, cx),
                Step::Left => self.step_run(0, -1, cx),
                Step::Right => self.step_run(0, 1, cx),
            }
            return;
        }
        if self.purpose() == Purpose::Runs {
            match step {
                Step::Up => self.step_runs(-1),
                Step::Down => self.step_runs(1),
                Step::Left | Step::Right => {}
            }
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Proofs {
            match step {
                Step::Up => self.step_proofs(-1),
                Step::Down => self.step_proofs(1),
                Step::Left | Step::Right => {}
            }
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Processes {
            match step {
                Step::Up => self.step_processes(-1),
                Step::Down => self.step_processes(1),
                Step::Left | Step::Right => {}
            }
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Bot {
            match step {
                Step::Up => self.step_bot_pick(-1, cx),
                Step::Down => self.step_bot_pick(1, cx),
                Step::Left | Step::Right => {}
            }
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Flows {
            match step {
                Step::Up => self.step_flows(-1, 0, cx),
                Step::Down => self.step_flows(1, 0, cx),
                Step::Left => self.step_flows(0, -1, cx),
                Step::Right => self.step_flows(0, 1, cx),
            }
            return;
        }
        if self.purpose() == Purpose::Inbox {
            match step {
                Step::Up => self.step_inbox(-1, 0, window, cx),
                Step::Down => self.step_inbox(1, 0, window, cx),
                Step::Left => self.step_inbox(0, -1, window, cx),
                Step::Right => self.step_inbox(0, 1, window, cx),
            }
            return;
        }
        if self.purpose() == Purpose::Crew {
            match step {
                Step::Up => self.step_crew(-1, 0, cx),
                Step::Down => self.step_crew(1, 0, cx),
                Step::Left => self.step_crew(0, -1, cx),
                Step::Right => self.step_crew(0, 1, cx),
            }
            return;
        }
        if self.purpose() == Purpose::Menu {
            match step {
                Step::Up => self.step_menu(-1, cx),
                Step::Down => self.step_menu(1, cx),
                Step::Left => {
                    self.leave_menu();
                    cx.notify();
                }
                Step::Right => self.enter_menu(window, cx),
            }
            return;
        }
        if self.purpose() == Purpose::Snooze {
            match step {
                Step::Up => self.step_snooze(-1, cx),
                Step::Down => self.step_snooze(1, cx),
                Step::Left | Step::Right => {}
            }
            return;
        }
        if self.purpose() == Purpose::Tune {
            match step {
                Step::Up => self.step_tune(-1, 0, cx),
                Step::Down => self.step_tune(1, 0, cx),
                Step::Left => self.step_tune(0, -1, cx),
                Step::Right => self.step_tune(0, 1, cx),
            }
            return;
        }
        if self.purpose() == Purpose::Settings {
            match step {
                Step::Up => self.step_settings(-1, 0, cx),
                Step::Down => self.step_settings(1, 0, cx),
                Step::Left => self.step_settings(0, -1, cx),
                Step::Right => self.step_settings(0, 1, cx),
            }
            return;
        }
        if matches!(
            self.purpose(),
            Purpose::Confirm
                | Purpose::Check
                | Purpose::Guide
                | Purpose::Object
                | Purpose::Planning
                | Purpose::EditStep
                | Purpose::EditCheck
        ) {
            return;
        }
        if self.purpose() == Purpose::Instruct {
            let len = self.file_mention_candidates(cx).len();
            if len > 0 && matches!(step, Step::Up | Step::Down) {
                self.file_pick = match step {
                    Step::Up => self.file_pick.saturating_sub(1),
                    Step::Down => (self.file_pick + 1).min(len - 1),
                    _ => self.file_pick,
                };
                cx.notify();
                return;
            }
        }
        if self.choosing() {
            match step {
                Step::Up => self.step_choice(-1, window, cx),
                Step::Down => self.step_choice(1, window, cx),
                Step::Left | Step::Right => false,
            };
            return;
        }
        let walking = self.query.is_empty() || self.purpose() == Purpose::Instruct;
        self.aimed |= walking && self.browsing();
        let next = if walking {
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

    pub(crate) fn open(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.press_menu_now(window, cx);
        } else if let Some(index) = self.palette {
            let entry = self.entries().get(index).copied();
            self.palette = None;
            self.clear_input(window, cx);
            match entry {
                Some(Entry::Command(c)) => window.dispatch_action((c.action)(), cx),
                Some(Entry::Session(index)) => {
                    self.detail = Detail::Open;
                    self.select(index, window, cx);
                }
                None => {}
            }
        } else if self.submit(window, cx) {
            // 입력한 글을 썼으므로 상세를 열지 않는다.
        } else if self.open_map_bot(Leaf::Setup, window, cx) {
            // 봇은 대화가 없으므로 봇 화면을 연다.
        } else if let Some(index) = self.selected_index() {
            self.detail = Detail::Open;
            // 찾던 말이 세션에 보낼 메시지로 남지 않게 한다.
            if self.purpose() != Purpose::Find {
                self.clear_input(window, cx);
            }
            self.load_history(cx);
            self.reveal(index, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        self.works.calm();
        if self.close_diff(cx) {
            return;
        }
        let hints = self.all_hints.take() == Some(self.purpose());
        if hints || self.leave_menu() || self.leave_values() {
            cx.notify();
            return;
        }
        if self.leave_crew_edit(window, cx) {
            return;
        }
        if self.leave_plan(window, cx) {
            return;
        }
        if self.leave_run_edit(window, cx) {
            return;
        }
        if self.leave_flows(window, cx) {
            return;
        }
        // 지우지 않기로 했으면 보던 화면으로 돌아간다.
        if matches!(&self.works.mode, Mode::Confirm(c) if c.act.is_some()) {
            let tree = matches!(&self.works.mode, Mode::Confirm(c) if matches!(c.act, Some(Act::Remove(Gone::Tree(_)))));
            self.works.mode = match tree {
                true => Mode::Inbox,
                false => self.asked_from(),
            };
            self.clear_input(window, cx);
            cx.notify();
            return;
        }
        if self.palette.is_none() && self.in_dialog() {
            // 적던 글이 있어도 취소는 한 번에 닫는다.
            self.works.mode = match self.works.mode {
                Mode::Object(_) => Mode::Inbox,
                _ => Mode::Browse,
            };
            self.clear_input(window, cx);
        } else if self.palette.take().is_some() || !self.query.is_empty() {
            self.clear_input(window, cx);
        } else if self.browsing() && !self.picked.is_empty() {
            self.picked.clear();
        } else if self.leave_draft(window, cx) {
            // 적은 글을 고칠 수 있는 화면으로 돌아갔다.
        } else if self.leave_run() {
            // 작업 목록으로 돌아갔다.
        } else if !self.browsing() {
            let was_processes = self.processes_open();
            self.works.mode = Mode::Browse;
            if was_processes {
                self.clear_processes();
            }
        } else if self.detail == Detail::Open {
            self.detail = Detail::Closing;
            self.aimed = true;
            // 채팅에 가려 있던 지도에서 보던 세션이 보이게 한다.
            if let Some(index) = self.selected_index() {
                self.reveal(index, window, cx);
            }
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
            // 고른 세션을 놓으면 입력한 글은 다시 찾기와 새 작업에 쓴다.
            self.aimed = false;
        }
        cx.notify();
    }

    pub(crate) fn clear_input(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.input.update(cx, |input, cx| input.clear(window, cx));
    }

    fn show_commands(&mut self, _: &ShowCommands, window: &mut Window, cx: &mut Context<Self>) {
        self.works.setting_pick = None;
        // 적은 글과 나눈 계획을 잃지 않게 한다. 쓸 수 있는 키는 아래에 모두 나온다.
        let typing = matches!(
            self.purpose(),
            Purpose::Compose
                | Purpose::Instruct
                | Purpose::Answer
                | Purpose::Processes
                | Purpose::Bot
        ) && !self.input.read(cx).text().trim().is_empty();
        if !self.can_show_commands() || typing {
            return;
        }
        self.palette = Some(0);
        self.palette_scroll = ScrollHandle::new();
        self.works.mode = Mode::Browse;
        self.clear_input(window, cx);
        cx.notify();
    }

    fn next_attention(&mut self, _: &NextAttention, window: &mut Window, cx: &mut Context<Self>) {
        if self.purpose() == Purpose::Folder {
            self.draft_tab(cx);
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Plan {
            self.turn_plan();
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Run {
            self.turn_run(cx);
            return;
        }
        if self.purpose() == Purpose::Crew {
            self.turn_crew(window, cx);
            return;
        }
        if self.purpose() == Purpose::Flows {
            self.turn_history(window, cx);
            return;
        }
        if self.purpose() == Purpose::Processes {
            self.toggle_process_sort(cx);
            return;
        }
        if self.purpose() == Purpose::Bot {
            // 적은 것이 없으면 다음 봇으로 간다.
            if !self.complete_bot_mention(window, cx) && self.query.is_empty() {
                self.show_roster(window, cx);
            }
            return;
        }
        if self.purpose() == Purpose::Instruct && self.complete_file_mention(window, cx) {
            return;
        }
        if self.switch_scope(cx) {
            cx.notify();
            return;
        }
        if !self.browsing() {
            return;
        }
        let nodes = &self.layout.nodes;
        let from = self.selected_index().map_or(0, |i| i + 1);
        let next = (0..nodes.len())
            .map(|i| (from + i) % nodes.len())
            .find(|&i| self.needs_person(&nodes[i].node));
        if let Some(next) = next {
            self.aimed |= self.query.is_empty();
            self.select(next, window, cx);
        }
    }

    fn canvas_size(&self, window: &Window, cx: &Context<Self>) -> (f32, f32) {
        let size = window.viewport_size();
        let detail = if self.side_open() {
            SIDE_PANEL
        } else if self.detail == Detail::Open {
            self.detail_width(window)
        } else {
            0.0
        };
        (
            f32::from(size.width) - SIDE - detail,
            f32::from(size.height) - TOP - self.bottom_height(cx),
        )
    }

    pub(crate) fn detail_width(&self, window: &Window) -> f32 {
        if self.chats() && self.chat_wide {
            f32::from(window.viewport_size().width) - SIDE
        } else if self.chats() {
            CHAT
        } else {
            DETAIL
        }
    }

    /// 적을 것이 없어 아래에 키 안내만 두는 화면인지
    fn bare_bottom(&self) -> bool {
        self.in_crew()
            || self.in_inbox()
            || self.palette.is_none()
                && (self.field_in_ask()
                    // 지난 실행과 아직 열지 않은 제안은 고르기만 한다.
                    || self.purpose() == Purpose::Flows
                        && !self.flows_take_text()
                        && (self.flows.history || self.flows.offer_closed())
                    || matches!(
                        self.purpose(),
                        Purpose::Plan
                            | Purpose::Planning
                            | Purpose::Run
                            | Purpose::Runs
                            | Purpose::Proofs
                    ))
    }

    pub(crate) fn bottom_height(&self, cx: &Context<Self>) -> f32 {
        if self.bare_bottom() {
            return CREW_BOTTOM;
        }
        // 오른쪽 칸에서 고치는 글은 아래 카드의 높이와 상관없다.
        let lines = match self.field_in_flow() {
            true => 1,
            false => self.input.read(cx).line_count().clamp(1, 6),
        };
        BOTTOM + 24.0 * (lines - 1) as f32
    }

    fn graph_content_size(&self) -> (f32, f32) {
        let z = self.zoom;
        let depth = self.layout.nodes.iter().map(|n| n.depth).max().unwrap_or(0);
        let content_width = (depth as f32 * COLUMN + NODE_WIDTH) * z + MARGIN * 2.0;
        let content_height = self.layout.rows * ROW * z + MARGIN * 2.0;
        (content_width, content_height)
    }

    pub(crate) fn can_zoom_graph(&self) -> bool {
        self.browsing()
            && self.has_nodes()
            && !(self.detail == Detail::Open && self.chats() && self.chat_wide)
    }

    fn zoom_in(&mut self, _: &ZoomIn, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_zoom_graph() {
            self.set_zoom((self.zoom + 0.1).min(1.25), window, cx);
        }
    }

    fn zoom_out(&mut self, _: &ZoomOut, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_zoom_graph() {
            self.set_zoom((self.zoom - 0.1).max(0.6), window, cx);
        }
    }

    fn zoom_reset(&mut self, _: &ZoomReset, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_zoom_graph() {
            self.set_zoom(1.0, window, cx);
        }
    }

    pub(crate) fn set_zoom(&mut self, next: f32, window: &Window, cx: &mut Context<Self>) {
        self.zoom = (next * 20.0).round() / 20.0;
        self.zoom = self.zoom.clamp(0.6, 1.25);
        self.scroll_to(self.scroll.x.into(), self.scroll.y.into(), window, cx);
        cx.notify();
    }

    pub(crate) fn fit_graph(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (view_w, view_h) = self.canvas_size(window, cx);
        let depth = self.layout.nodes.iter().map(|n| n.depth).max().unwrap_or(0);
        let raw_w = depth as f32 * COLUMN + NODE_WIDTH + MARGIN * 2.0;
        let raw_h = self.layout.rows * ROW + MARGIN * 2.0;
        if raw_w <= 0.0 || raw_h <= 0.0 || view_w <= 0.0 || view_h <= 0.0 {
            return;
        }
        let fit = (view_w / raw_w).min(view_h / raw_h).clamp(0.6, 1.0);
        self.zoom = (fit * 100.0).floor() / 100.0;
        self.scroll = point(px(0.0), px(0.0));
        cx.notify();
    }

    fn scroll_to(&mut self, x: f32, y: f32, window: &Window, cx: &Context<Self>) {
        let (width, height) = self.canvas_size(window, cx);
        let (content_width, content_height) = self.graph_content_size();
        self.scroll = point(
            px(x.clamp(0.0, (content_width - width).max(0.0))),
            px(y.clamp(0.0, (content_height - height).max(0.0))),
        );
    }

    /// 선택한 노드가 가려지지 않을 만큼만 움직인다.
    pub(crate) fn reveal(&mut self, index: usize, window: &Window, cx: &Context<Self>) {
        let (width, height) = self.canvas_size(window, cx);
        let z = self.zoom;
        let (left, top) = origin_scaled(&self.layout.nodes[index], z);
        let fit = |scroll: f32, start: f32, length: f32, view: f32| {
            scroll
                .min(start - MARGIN)
                .max(start + length + MARGIN - view)
        };
        // 채팅이 지도를 다 가리면 맞출 폭이 없다.
        let x = match width > 0.0 {
            true => fit(self.scroll.x.into(), left, NODE_WIDTH * z, width),
            false => self.scroll.x.into(),
        };
        let y = fit(self.scroll.y.into(), top, NODE_HEIGHT * z, height);
        self.scroll_to(x, y, window, cx);
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(20.0));
        let target = self.scroll - delta;
        self.scroll_to(target.x.into(), target.y.into(), window, cx);
        cx.notify();
    }

    fn on_graph_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drag_pan = Some((event.position, self.scroll));
        cx.notify();
    }

    fn on_graph_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((start_pos, start_scroll)) = self.drag_pan else {
            return;
        };
        if !event.dragging() {
            self.drag_pan = None;
            return;
        }
        let dx: f32 = (event.position.x - start_pos.x).into();
        let dy: f32 = (event.position.y - start_pos.y).into();
        let sx: f32 = start_scroll.x.into();
        let sy: f32 = start_scroll.y.into();
        self.scroll_to(sx - dx, sy - dy, window, cx);
        cx.notify();
    }

    fn on_graph_up(&mut self, _: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.drag_pan.take().is_some() {
            cx.notify();
        }
    }

    fn render_top(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self.metrics.host;
        let host_line = (host.total_memory > 0).then(|| {
            let cpu = format_cpu(host.cpu_percent);
            let mem = format_memory_pair(host.used_memory, host.total_memory);
            let mem_pct = host.memory_percent();
            let diag_note = match &self.diagnosis {
                Diagnosis::Running { .. } => " · 요약 중",
                Diagnosis::Ready { .. } if host.high() => " · 요약됨",
                _ => "",
            };
            let max_sessions = self.works.settings.sessions.max(1);
            let eff_sessions = self.effective_sessions();
            let limit_note = if eff_sessions < max_sessions {
                format!(" · 동시 {eff_sessions}/{max_sessions}")
            } else {
                String::new()
            };
            let text = format!(
                "CPU {cpu} · {mem} ({mem_pct}%) · {}개{diag_note}{limit_note}",
                host.process_count
            );
            let ink = if host.high() {
                theme.attention
            } else {
                theme.muted
            };
            div()
                .id("pc-metrics")
                .flex_none()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|s| s.bg(color(theme.selection)))
                .flex()
                .gap(px(6.0))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("PC {text}")))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_processes(&Processes, window, cx);
                }))
                .child(div().text_color(color(theme.text)).child("PC"))
                .child(div().text_color(color(ink)).child(text))
        });
        div()
            .h(px(TOP))
            .flex_none()
            .px(px(MARGIN))
            .flex()
            .items_center()
            .gap(px(12.0))
            .border_b_1()
            .border_color(color(theme.border))
            .text_size(px(12.0))
            .child(self.render_path(theme))
            .when(self.can_toggle_chat_wide(), |el| {
                el.child(
                    div()
                        .id("chat-wide-toggle")
                        .role(Role::Button)
                        .aria_label("세션 지도와 나란히 보기")
                        .flex_none()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_color(color(theme.muted))
                        .when(!self.chat_wide, |el| el.bg(color(theme.selection)))
                        .hover(|el| el.bg(color(theme.selection)).text_color(color(theme.text)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_chat_wide(&command::ToggleChatWide, window, cx);
                        }))
                        .child("지도와 함께 ⌘⇧F"),
                )
            })
            .children(self.render_run_line(theme))
            .children(host_line)
    }

    /// 메뉴 오른쪽 전체
    fn render_main(
        &mut self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let shell = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_top(theme, cx));
        if let Some(settings) = self.render_settings(theme, cx) {
            // 키를 받는 곳이라 보이지 않아도 그린다.
            let keys = div().h(px(0.0)).overflow_hidden().child(self.input.clone());
            return shell.child(settings).child(keys);
        }
        if let Some(hero) = self.render_hero(theme, cx) {
            return shell
                .child(hero)
                .children(self.over(px(24.0), theme, cx))
                .children(self.render_dialog(theme, cx))
                .children(self.render_palette(theme, cx));
        }
        let side = self.render_side(theme, cx);
        let covered =
            side.is_none() && self.detail != Detail::Closed && self.chats() && self.chat_wide;
        let bottom = self.bottom_height(cx);
        shell
            .child(div().flex_1().min_h_0().flex().map(|el| {
                if let Some(crew) = self.render_crew(theme, cx) {
                    return el.child(crew);
                }
                if let Some(inbox) = self.render_inbox(theme, cx) {
                    return el.child(inbox);
                }
                if let Some(bot) = self.render_bot(theme, cx) {
                    return el.child(bot);
                }
                match self.render_flows(theme, window, cx) {
                    Some(flows) => el.child(flows),
                    None => el
                        .when(!covered, |el| {
                            el.child(self.render_graph(theme, window, cx))
                        })
                        .map(|el| match side {
                            Some(side) => el.child(side),
                            None => el.children(self.render_detail(theme, window, cx)),
                        }),
                }
            }))
            .child(
                div()
                    .h(px(bottom))
                    .flex_none()
                    .px(px(MARGIN))
                    .pt(px(4.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    // 모달·명령 창이 뜬 동안 뒤편에 빈 입력 카드 껍데기가 남지 않게 한다.
                    .when(
                        !(self.palette.is_some() || self.in_dialog() || self.diff_open()),
                        |el| {
                            el.child(div().w_full().max_w(px(crate::frame::COLUMN)).map(|el| {
                                match self.bare_bottom() {
                                    // 키를 받는 곳이라 보이지 않아도 그린다.
                                    true => el
                                        .when(!self.in_crew() && !self.field_lifted(), |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .h(px(0.0))
                                                    .overflow_hidden()
                                                    .child(self.input.clone()),
                                            )
                                        })
                                        .child(self.render_hints(theme, cx)),
                                    false => el.child(self.render_card(theme, cx)),
                                }
                            }))
                        },
                    ),
            )
            .children(self.over(px(bottom + 4.0), theme, cx))
            .children(self.render_dialog(theme, cx))
            .children(self.render_diff_modal(theme, cx))
            .children(self.render_palette(theme, cx))
    }

    /// 지도를 가리지 않게 오른쪽에 두는 계획, 진행, 승인 요청, 확인 기록
    fn render_side(&self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let body = match &self.works.mode {
            Mode::Plan(_) | Mode::Planning { .. } => {
                self.render_plan(theme, cx)?.into_any_element()
            }
            Mode::Run => self.render_run(theme, cx)?.into_any_element(),
            Mode::Runs => self.render_runs(theme, cx)?.into_any_element(),
            Mode::Proofs { .. } => self.render_proofs(theme, cx)?.into_any_element(),
            _ => return None,
        };
        Some(
            div()
                .w(px(SIDE_PANEL))
                .h_full()
                .flex_none()
                .border_l_1()
                .border_color(color(theme.border))
                .child(body)
                .into_any_element(),
        )
    }

    /// 패널을 열거나 고른 것이 바뀌면 지도의 노드와 패널의 줄이 모두 보이게 한다.
    fn follow_side(&mut self, window: &Window, cx: &Context<Self>) {
        let now = self.runs.now();
        let run = self.run_now().map(|r| r.id.clone()).unwrap_or_default();
        let (row, target) = match &self.works.mode {
            Mode::Run => {
                let row = now.map_or(0, |l| l.row);
                (row, format!("{run} {row}"))
            }
            Mode::Runs => (self.runs.place_of_now(), run),
            _ => (0, String::new()),
        };
        let at = self.side_open().then(|| SideAt {
            purpose: self.purpose(),
            target,
            node: self.selected.clone(),
        });
        // 순서가 바뀌었을 뿐이면 손으로 옮겨 둔 자리를 지킨다.
        if at == self.side_at {
            return;
        }
        if let Some(at) = &at {
            let old = self.side_at.as_ref();
            let moved =
                old.is_none_or(|old| (old.purpose, &old.target) != (at.purpose, &at.target));
            if old.is_none_or(|old| old.node != at.node)
                && let Some(index) = self.selected_index()
            {
                self.reveal(index, window, cx);
            }
            if moved {
                self.side_scroll.scroll_to_item(row);
            }
        }
        self.side_at = at;
    }

    pub(crate) fn side_open(&self) -> bool {
        matches!(
            self.works.mode,
            Mode::Plan(_) | Mode::Planning { .. } | Mode::Run | Mode::Runs | Mode::Proofs { .. }
        )
    }

    /// 입력 카드 위에 뜨는 목록과 확인창
    fn over(&mut self, bottom: Pixels, theme: Theme, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let shown: Vec<AnyElement> = [
            self.render_file_mention_popup(theme, cx)
                .map(IntoElement::into_any_element),
            self.render_mention_popup(theme, cx)
                .map(IntoElement::into_any_element),
            self.render_processes(theme, cx)
                .map(IntoElement::into_any_element),
            self.render_tune(theme, cx)
                .map(IntoElement::into_any_element),
            self.render_snooze(theme, cx)
                .map(IntoElement::into_any_element),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!shown.is_empty()).then(|| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(bottom)
                .px(px(MARGIN))
                .flex()
                .flex_col()
                .items_center()
                .children(shown)
        })
    }

    fn render_graph(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (width, height) = self.canvas_size(window, cx);
        let z = self.zoom;
        let selected = self.selected_index();
        let done = self.done_addresses();
        let paths = self.strokes(theme, width, height);
        let (content_width, content_height) = self.graph_content_size();
        let sx: f32 = self.scroll.x.into();
        let sy: f32 = self.scroll.y.into();
        let more_right = content_width - sx > width + 8.0;
        let more_bottom = content_height - sy > height + 8.0;
        let nodes: Vec<_> = self
            .layout
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                let (x, y) = self.on_screen(n);
                x < width && x + NODE_WIDTH * z > 0.0 && y < height && y + NODE_HEIGHT * z > 0.0
            })
            .map(|(i, n)| {
                let is_done = done.contains(&n.node.address);
                self.render_node(i, n, selected == Some(i), is_done, theme, cx)
            })
            .collect();
        let zoom_pct = format!("{}%", (z * 100.0).round() as i32);
        let muted = color(theme.muted);
        let ctrl_btn = |id: &'static str, aria: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .aria_label(aria)
                .h(px(24.0))
                .px(px(7.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(color(theme.text))
                .hover(|el| el.bg(color(theme.selection)))
        };
        let toolbar = self.has_nodes().then(|| {
            div()
                .id("graph-controls")
                .absolute()
                .right(px(16.0))
                .bottom(px(10.0))
                .p(px(3.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(color(theme.border))
                .bg(color(theme.panel).opacity(0.95))
                .shadow_sm()
                .flex()
                .items_center()
                .gap(px(2.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(more_right || more_bottom, |el| {
                    el.child(
                        div()
                            .px(px(6.0))
                            .text_size(px(11.5))
                            .text_color(color(theme.attention))
                            .child(if more_right {
                                "오른쪽에 더 있음"
                            } else {
                                "아래에 더 있음"
                            }),
                    )
                })
                .child(
                    ctrl_btn("graph-zoom-out", "지도 축소")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_zoom(this.zoom - 0.1, window, cx);
                        }))
                        .child("−"),
                )
                .child(
                    ctrl_btn("graph-zoom-reset", "지도 원래 크기")
                        .text_color(muted)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_zoom(1.0, window, cx);
                        }))
                        .child(zoom_pct),
                )
                .child(
                    ctrl_btn("graph-zoom-in", "지도 확대")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_zoom(this.zoom + 0.1, window, cx);
                        }))
                        .child("+"),
                )
                .child(
                    ctrl_btn("graph-fit", "지도 전체 맞추기")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.fit_graph(window, cx);
                        }))
                        .child("맞추기"),
                )
        });
        div()
            .id("graph")
            .role(Role::List)
            .aria_label("세션 관계")
            .relative()
            .flex_1()
            .overflow_hidden()
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_graph_down))
            .on_mouse_move(cx.listener(Self::on_graph_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_graph_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_graph_up))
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
            .children(toolbar)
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
        let (x, y) = origin_scaled(node, self.zoom);
        (x - f32::from(self.scroll.x), y - f32::from(self.scroll.y))
    }

    /// 같은 모양의 선을 한 경로로 묶어 그리기 횟수를 줄인다.
    fn strokes(&self, theme: Theme, width: f32, height: f32) -> Vec<Stroke> {
        let z = self.zoom;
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
        let mut rows: Vec<Vec<f32>> = Vec::new();
        for node in &self.layout.nodes {
            rows.resize_with(rows.len().max(node.depth + 1), Vec::new);
            rows[node.depth].push(self.on_screen(node).1);
        }
        for (link, recent) in self.layout.links.iter().zip(&self.recent) {
            let (from, to) = (&self.layout.nodes[link.from], &self.layout.nodes[link.to]);
            let (a, b) = (self.on_screen(from), self.on_screen(to));
            let outside =
                |a: f32, b: f32, node: f32, view: f32| a.max(b) + node < 0.0 || a.min(b) > view;
            // 같은 열의 선은 노드 오른쪽으로 COLUMN 안에서 휜다.
            if outside(a.0, b.0, COLUMN * z, width) || outside(a.1, b.1, NODE_HEIGHT * z, height) {
                continue;
            }
            let touches = selected.is_some_and(|s| link.from == s || link.to == s);
            let dashed = link.certainty == Certainty::Inferred;
            let flows = !matches!(link.kind, LinkKind::Spawned | LinkKind::Coordinates);
            let recent = *recent || matches!(link.kind, LinkKind::Relays | LinkKind::Asks);
            let style = match (flows, touches) {
                (true, true) => 6,
                (true, false) if recent => 3,
                (true, false) => 2,
                (false, true) => 4 + usize::from(dashed),
                (false, false) => usize::from(dashed),
            };
            let first = curve_scaled(link, from.depth, to.depth, a, b, z);
            let between = from.depth.min(to.depth) + 1..from.depth.max(to.depth);
            if between.is_empty() {
                strokes[style].curves.push(first);
                continue;
            }
            // 사이에 있는 노드 뒤로 지나가지 않게 노드 사이의 빈 줄로 돌아간다.
            // 멀리 있는 노드는 길에 걸리지 않는다.
            let reach = (a.1.min(b.1) - ROW * z * 2.0)..(a.1.max(b.1) + ROW * z * 2.0);
            let columns = &rows[between.clone()];
            let tops: Vec<f32> = columns
                .iter()
                .flatten()
                .copied()
                .filter(|top| reach.contains(top))
                .collect();
            let columns = between.len() as f32;
            strokes[style]
                .curves
                .extend(around_scaled(first, &tops, columns, z));
        }
        strokes
    }

    pub(crate) fn press_node(
        &mut self,
        index: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 확인하는 동안 다른 세션이 대상처럼 보이지 않게 한다.
        if index >= self.layout.nodes.len() || self.asking() {
            return;
        }
        let node = &self.layout.nodes[index].node;
        let (address, run) = (node.address.clone(), is_group(node));
        self.select(index, window, cx);
        if self.bot_open() && !run {
            self.insert_session_mention(&address, window, cx);
        } else if event.modifiers.platform && !run {
            self.toggle_pick_address(&address, cx);
        } else if self.query.is_empty() {
            self.aimed = true;
        }
    }

    /// 그 세션에 할 수 있는 일을 모두 보여준다.
    pub(crate) fn menu_of(
        &mut self,
        index: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index < self.layout.nodes.len() && self.browsing() {
            self.select(index, window, cx);
            self.aimed = true;
            self.open_menu(at, crate::menu::Page::Root, cx);
        }
    }

    /// 멈춘 듯한 세션은 사람을 기다리는 것으로 보인다.
    pub(crate) fn mark_of(&self, node: &graph::Node) -> Progress {
        match self.troubles.contains_key(&node.address) {
            true => Progress::Waiting,
            false => self.progress(node),
        }
    }

    fn render_node(
        &self,
        index: usize,
        placed: &Placed,
        selected: bool,
        is_done: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let node = &placed.node;
        let (x, y) = self.on_screen(placed);
        let run = node.agent == "orca-run";
        let folder = self.place_name(node).unwrap_or_default();
        let vital = self.vital(node);
        let progress = self.mark_of(node);
        let model = vital.model.as_deref().map(short_model).unwrap_or_default();
        let model = model.to_owned();
        let effort = vital.effort.clone().unwrap_or_default();
        let mut facts: Vec<String> = Vec::new();
        if !folder.is_empty() {
            facts.push(folder.to_owned());
        }
        if placed.ended > 0 {
            facts.push(format!("끝남 {}", placed.ended));
        }
        let percent = vital.usage.and_then(|u| u.percent());
        let proc_metrics = self.metrics.sessions.get(&node.address).copied();
        let status = self.progress_label(node);
        let (talk, talk_spoken) = self.talk_badge(&node.address).unzip();
        let spoken = [
            talk_spoken.unwrap_or_default(),
            service(&node.agent).to_owned(),
            model.clone(),
            effort.clone(),
            proc_metrics
                .map(|m| {
                    let mut text = format!(
                        "CPU {}, 메모리 {}",
                        format_cpu(m.cpu_percent),
                        format_bytes(m.memory_bytes)
                    );
                    if m.start_time > 0 || m.run_time > 0 {
                        text.push_str(&format!(", {}", format_since(m.start_time, m.run_time)));
                    }
                    text
                })
                .unwrap_or_default(),
            percent
                .map(|p| format!("컨텍스트 {p}%"))
                .unwrap_or_default(),
            facts.join(", "),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
        let talks = talk.is_some();
        let line = match talks {
            true => String::new(),
            false => facts.join("  "),
        };
        // 횟수가 잘리지 않게, 소통이 있으면 상태를 줄여 적고 모자라면 상태를 자른다.
        let brief = match status.rsplit_once(", ") {
            Some((_, last)) if talks => last.to_owned(),
            _ => status.clone(),
        };
        let label = one_line(&node.label);
        let dim = if self.matches(placed) { 1.0 } else { 0.3 };
        let id = SharedString::from(format!("node-{}", node.address));
        let status_ink = match progress {
            Progress::Waiting | Progress::Doubtful => theme.attention,
            Progress::Failed => theme.danger,
            Progress::Working | Progress::Passed => theme.active,
            _ => theme.muted,
        };
        let picked = self.picked.contains(&node.address);
        // 저절로 골라진 세션은 테두리만 두어, 입력한 글이 그리로 가지 않음을 보인다.
        let held = selected && (self.aimed || self.detail == Detail::Open);
        let border_color = if picked {
            color(theme.attention)
        } else if held {
            color(theme.text)
        } else if selected {
            color(theme.line)
        } else if is_done {
            color(theme.active).opacity(0.45)
        } else {
            color(theme.border)
        };
        let bg_color = if held {
            color(theme.selection)
        } else if is_done {
            color(theme.done)
        } else {
            color(theme.panel)
        };
        let z = self.zoom;
        let compact = z < 0.85;
        div()
            .id(id.clone())
            .debug_selector({
                let name = id.to_string();
                move || name
            })
            .role(Role::ListItem)
            .aria_label(SharedString::from(format!(
                "{}{label}, {status}, {spoken}",
                if picked { "선택됨, " } else { "" }
            )))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(NODE_WIDTH * z))
            .h(px(NODE_HEIGHT * z))
            .px(px(if compact { 7.0 } else { 10.0 }))
            .rounded(px(10.0 * z))
            .border_1()
            .border_color(border_color)
            .bg(bg_color)
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(if compact { 7.0 } else { 10.0 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.press_node(index, event, window, cx);
                    // 계획이나 작업을 보는 중이면 그것을 시작하거나 여는 일이 된다.
                    let opens = !this.asking() && !this.side_open();
                    if event.click_count == 2 && !event.modifiers.platform && opens {
                        this.open(&Open, window, cx);
                    }
                }),
            )
            // 오른쪽 클릭은 그 세션에 할 수 있는 일을 모두 보여준다.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.menu_of(index, event.position, window, cx)
                }),
            )
            .child(self.render_node_icon(node, (24.0 * z).clamp(16.0, 26.0), theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(color(theme.muted))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .line_height(px(18.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                                    .text_color(color(if run { theme.muted } else { theme.text }))
                                    .child(label),
                            )
                            .when(picked, |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(color(theme.attention))
                                        .child("선택"),
                                )
                            })
                            .child(mark(progress, &node.state, self.glow, theme)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().min_w_0().truncate().child(if run {
                                String::new()
                            } else if model.is_empty() {
                                service(&node.agent).to_owned()
                            } else {
                                model
                            }))
                            .child(div().flex_none().child(effort))
                            .children(proc_metrics.map(|m| {
                                div()
                                    .ml_auto()
                                    .flex_none()
                                    .text_color(color(if m.high() {
                                        theme.attention
                                    } else {
                                        theme.muted
                                    }))
                                    .child(format!(
                                        "{} · {}",
                                        format_cpu(m.cpu_percent),
                                        format_bytes(m.memory_bytes)
                                    ))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .map(|el| match talks {
                                        true => el.min_w_0().truncate(),
                                        false => el.flex_none(),
                                    })
                                    .text_color(color(status_ink))
                                    .child(brief),
                            )
                            .children(talk.map(|text| div().flex_none().child(text)))
                            .children(proc_metrics.filter(|m| m.run_time > 0 && !talks).map(|m| {
                                div()
                                    .flex_none()
                                    .text_color(color(theme.muted))
                                    .child(format_duration(m.run_time))
                            }))
                            // 자리가 좁아 소통이 있으면 폴더 대신 보인다.
                            .child(div().flex_1().min_w_0().truncate().child(line))
                            .children(percent.map(|p| gauge(p, 20.0, theme))),
                    ),
            )
            .with_animation(
                id,
                Animation::new(ENTER).with_easing(ease_out_quint()),
                move |el, t| el.opacity(t * dim),
            )
    }

    fn render_detail(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.detail == Detail::Closed {
            return None;
        }
        let index = self.selected_index()?;
        let placed = &self.layout.nodes[index];
        let node = &placed.node;
        let trouble = self.troubles.get(&node.address);
        let mut facts = vec![
            (
                "상태",
                trouble.map_or_else(|| state_label(&node.state).to_owned(), Trouble::advice),
            ),
            ("종류", node.agent.clone()),
        ];
        let vital = self.vital(node);
        facts.extend(vital.model.map(|model| ("모델", model)));
        facts.extend(vital.effort.map(|effort| ("effort", effort)));
        if let Some(usage) = vital.usage {
            let percent = usage.percent().map(|p| format!("{p}%  "));
            facts.push(("컨텍스트", percent.unwrap_or_default() + &usage_text(usage)));
        }
        if let Some(cwd) = &node.cwd {
            facts.push(("폴더", cwd.clone()));
        }
        if let Some(pid) = node.pid {
            facts.push(("PID", pid.to_string()));
        }
        if let Some(m) = self.metrics.sessions.get(&node.address) {
            facts.push((
                "자원",
                format!(
                    "CPU {} · 메모리 {} (프로세스 {}개)",
                    format_cpu(m.cpu_percent),
                    format_bytes(m.memory_bytes),
                    m.process_count
                ),
            ));
            if m.start_time > 0 || m.run_time > 0 {
                facts.push(("시작", format_since(m.start_time, m.run_time)));
            }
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
                (LinkKind::Asks, true) => "답 기다림".into(),
                (LinkKind::Asks, false) => "질문 받음".into(),
                (LinkKind::Spawned, true) => "띄움".into(),
                (LinkKind::Spawned, false) => "띄운 쪽".into(),
                (LinkKind::Coordinates, true) => "조정함".into(),
                (LinkKind::Coordinates, false) => "조정자".into(),
                (LinkKind::Relays, true) => "결과 보냄".into(),
                (LinkKind::Relays, false) => "결과 받음".into(),
            };
            let mut note = link.last_at.as_deref().and_then(ago).unwrap_or_default();
            if link.certainty == Certainty::Inferred {
                note = "추정".into();
            }
            let ink = match link.kind {
                LinkKind::Messaged => theme.message,
                LinkKind::Asks => theme.attention,
                _ => theme.muted,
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

        let talks = match self.chats() {
            true => None,
            false => self.render_talks(node, theme, cx),
        };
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
        let width = self.detail_width(window);
        let shell = div()
            .id("detail")
            .role(Role::Group)
            .aria_label("세션 상세")
            .w(px(width))
            .h_full()
            .flex_none()
            .relative()
            .when(!(self.chats() && self.chat_wide), |el| {
                el.border_l_1().border_color(color(theme.border))
            })
            .text_size(px(13.0));
        let body =
            match self.chats() {
                true => shell.child(
                    self.render_chat(
                        node,
                        relations
                            .map(IntoElement::into_any_element)
                            .take(4)
                            .collect(),
                        theme,
                        cx,
                    ),
                ),
                false => shell
                    .overflow_y_scroll()
                    .p(px(20.0))
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(
                        div()
                            .text_size(px(16.0))
                            .line_height(px(21.0))
                            .font_weight(FontWeight::MEDIUM)
                            .child(one_line(&node.label)),
                    )
                    .when(tone(&node.state) == Tone::Attention && trouble.is_none(), |el| {
                        el.child(
                            div()
                                .px(px(12.0))
                                .py(px(9.0))
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(color(theme.attention))
                                .child("이 세션이 답을 기다립니다. 이 앱에서 띄우지 않아 여기서는 답할 수 없습니다. 세션을 띄운 터미널이나 앱에서 답하세요."),
                        )
                    })
                    .child(div().flex().flex_col().children(facts.into_iter().map(
                        |(name, value)| {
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
                        },
                    )))
                    .children(talks)
                    .child(div().flex().flex_col().children(relations)),
            };
        Some(body.with_animation(animation.0, animation.1, move |el, t| {
            let shown = if closing { 1.0 - t } else { t };
            el.opacity(shown).left(px(12.0 * (1.0 - shown)))
        }))
    }

    pub(crate) fn render_icon(&self, agent: &str, size: f32, theme: Theme) -> AnyElement {
        if agent == "orca-run" {
            return div().flex_none().w(px(0.0)).into_any_element();
        }
        if agent == "bot" {
            return icon(Icon::Bot, size - 4.0, theme.message).into_any_element();
        }
        let service = service(agent);
        if let Some(path) = self.icons.get(service) {
            return img(path.clone())
                .flex_none()
                .size(px(size))
                .into_any_element();
        }
        // claude와 codex는 첫 글자가 같다.
        let letters = match service {
            "claude" => "Cl".into(),
            "codex" => "Cx".into(),
            "agy" => "Ag".into(),
            other => other.chars().take(1).collect::<String>().to_uppercase(),
        };
        div()
            .flex_none()
            .size(px(size))
            .rounded(px(6.0))
            .bg(color(theme.selection))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px((size * 0.56).min(12.0)))
            .line_height(px(size))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(theme.text))
            .child(letters)
            .into_any_element()
    }

    /// 대화로 보여줄 수 있는 세션인지
    pub(crate) fn chats(&self) -> bool {
        self.selected_work().is_some() || self.readable().is_some()
    }

    /// 고른 줄이 보이게 목록을 움직인다.
    fn reveal_entry(&self) {
        let Some(at) = self.palette else { return };
        let entries = self.entries();
        // 묶음이 바뀔 때마다 이름표가 한 줄씩 끼어 있다.
        let titles = entries
            .iter()
            .take(at + 1)
            .map(Entry::group)
            .collect::<Vec<_>>()
            .chunk_by(|a, b| a == b)
            .count();
        self.palette_scroll.scroll_to_item(at + titles);
    }

    /// 본문 위쪽 가운데에 뜨는 명령 창
    fn render_palette(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let current = self.palette?;
        let entries = self.entries();
        let empty = entries.is_empty();
        let muted = color(theme.muted);
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last = None;
        for (i, entry) in entries.into_iter().enumerate() {
            let group = entry.group();
            if last != Some(group) {
                last = Some(group);
                let name = self.selected_node().filter(|_| group == "이 세션");
                rows.push(
                    div()
                        .flex()
                        .flex_none()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .pt(px(if i == 0 { 4.0 } else { 12.0 }))
                        .pb(px(4.0))
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .text_color(muted)
                        .child(div().flex_none().child(group))
                        .children(
                            name.map(|n| div().min_w_0().truncate().child(one_line(&n.label))),
                        )
                        .into_any_element(),
                );
            }
            let line = div()
                .id(("entry", i))
                .role(Role::ListBoxOption)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.0))
                .h(px(34.0))
                .px(px(12.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .when(i == current, |el| el.bg(color(theme.selection)))
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.palette = Some(i);
                    this.open(&Open, window, cx);
                }));
            rows.push(match entry {
                Entry::Command(c) => {
                    let key = command::key_label(c.key);
                    line.aria_label(SharedString::from(format!("{} {key}", c.label)))
                        .debug_selector(|| format!("command-{}", c.key))
                        .child(div().flex_1().child(c.label))
                        .child(
                            div()
                                .px(px(6.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(color(theme.border))
                                .bg(color(theme.background))
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(muted)
                                .child(key),
                        )
                        .into_any_element()
                }
                Entry::Session(index) => {
                    let node = &self.layout.nodes[index].node;
                    let folder = self.place_name(node).unwrap_or_default();
                    let label = one_line(&node.label);
                    line.aria_label(SharedString::from(label.clone()))
                        .child(self.render_node_icon(node, 16.0, theme))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.0))
                                .text_color(muted)
                                .child(folder),
                        )
                        .child(mark(self.mark_of(node), &node.state, self.glow, theme))
                        .into_any_element()
                }
            });
        }
        let panel = popup("commands", "명령 찾기", 580.0, theme)
            .p_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(18.0))
                    .py(px(13.0))
                    .border_b_1()
                    .border_color(color(theme.border))
                    .text_size(px(16.0))
                    .line_height(px(24.0))
                    .child(icon(Icon::Search, 16.0, theme.muted))
                    .child(div().flex_1().min_w_0().child(self.input.clone())),
            )
            .child(
                div()
                    .id("entries")
                    .role(Role::ListBox)
                    .aria_label("명령과 세션")
                    .max_h(px(420.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.palette_scroll)
                    .p(px(6.0))
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(empty, |el| {
                        el.child(
                            div()
                                .px(px(12.0))
                                .py(px(8.0))
                                .text_color(muted)
                                .child("맞는 명령이나 세션이 없음"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .px(px(18.0))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(color(theme.border))
                    .child(self.render_hints(theme, cx)),
            );
        Some(
            div()
                .id("commands-behind")
                .absolute()
                .inset_0()
                .occlude()
                .bg(gpui::black().opacity(0.22))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.dismiss(&Dismiss, window, cx)),
                )
                .px(px(MARGIN))
                .pt(px(84.0))
                .flex()
                .flex_col()
                .items_center()
                .child(panel)
                .with_animation(
                    "commands-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }

    /// 지금 누를 수 있는 키. 마우스로 눌러도 같은 일을 한다.
    fn hints(&self) -> Vec<(String, &'static str, Option<ActionOf>)> {
        let open: Option<ActionOf> = Some(|| Box::new(Open));
        let close: (String, &str, Option<ActionOf>) =
            ("esc".into(), "취소", Some(|| Box::new(Dismiss)));
        let enter = |label| ("↩".to_owned(), label, open);
        let arrows = |keys: &str, label| (keys.to_owned(), label, None);
        match self.purpose() {
            Purpose::Command => return vec![arrows("↑↓", "이동"), enter("실행"), close],
            Purpose::Compose => return vec![enter("폴더와 모델 고르기"), close],
            Purpose::Folder => return self.draft_hints(),
            Purpose::Connect => {
                let label = if self.connected_to_selected() {
                    "연결 해제"
                } else {
                    "연결"
                };
                return vec![arrows("↑↓←→", "세션 고르기"), enter(label), close];
            }
            Purpose::Confirm => {
                let mut hints = Vec::new();
                if !self.empty_clean() {
                    hints.push(enter("진행"));
                }
                if let Some(label) = self.other_scope() {
                    let switch: Option<ActionOf> = Some(|| Box::new(NextAttention));
                    hints.push(("tab".into(), label, switch));
                }
                hints.push(close);
                return hints;
            }
            Purpose::Check => return vec![enter("실행"), close],
            Purpose::Guide => return vec![enter("저장"), close],
            Purpose::Object => return vec![enter("다시 고치기"), close],
            Purpose::Inbox => {
                let (yes, no): (ActionOf, ActionOf) = (
                    || Box::new(crate::command::Approve),
                    || Box::new(crate::command::Deny),
                );
                if self.choosing() {
                    return vec![
                        arrows("↑↓", "고르기"),
                        enter("정하기"),
                        ("⌘Y".into(), crate::choose::SEND, Some(yes)),
                        ("⌘⇧Y".into(), crate::choose::SKIP, Some(no)),
                        arrows("←→", "단추"),
                        ("esc".into(), "닫기", Some(|| Box::new(Dismiss))),
                    ];
                }
                return vec![
                    ("⌘Y".into(), "허용", Some(yes)),
                    ("⌘⇧Y".into(), "거부", Some(no)),
                    enter("누르기"),
                    arrows("↑↓", "요청"),
                    arrows("←→", "단추"),
                    ("esc".into(), "닫기", Some(|| Box::new(Dismiss))),
                ];
            }
            Purpose::Crew if self.crew_editing() => {
                return vec![enter("저장"), close];
            }
            Purpose::Crew => {
                return vec![
                    arrows("↑↓", "항목"),
                    arrows(
                        "←→",
                        match self.crew.leaf {
                            crate::desk::Leaf::Setup => "바꾸기",
                            crate::desk::Leaf::Activity => "추려 보기",
                            _ => "단추",
                        },
                    ),
                    enter(if self.in_roster() {
                        "열기"
                    } else {
                        "누르기"
                    }),
                    (
                        "tab".into(),
                        if self.in_roster() {
                            "전체에 묻기"
                        } else {
                            "일·기억·활동·설정"
                        },
                        Some(|| Box::new(NextAttention)),
                    ),
                    ("esc".into(), "뒤로", Some(|| Box::new(Dismiss))),
                ];
            }
            Purpose::Planning => return vec![close],
            Purpose::EditStep | Purpose::EditCheck => return vec![enter("고치기"), close],
            Purpose::Plan => return self.plan_hints(),
            Purpose::Run => return self.run_hints(),
            Purpose::Runs => return self.runs_hints(),
            Purpose::Flows => return self.flows_hints(),
            Purpose::Proofs => {
                let erase: Option<ActionOf> = Some(|| Box::new(Delete));
                return vec![
                    arrows("↑↓", "고르기"),
                    ("⌘⌫".into(), "모두 지우기", erase),
                    ("esc".into(), "닫기", Some(|| Box::new(Dismiss))),
                ];
            }
            Purpose::Processes => {
                let sort: Option<ActionOf> = Some(|| Box::new(NextAttention));
                if self.builds_open() {
                    return vec![
                        arrows("↑↓", "이동"),
                        ("tab".into(), "CPU 순", sort),
                        enter("지우기"),
                        ("esc".into(), "닫기", Some(|| Box::new(Dismiss))),
                    ];
                }
                let next = match self.process_sort() {
                    Some(ProcessSort::Cpu) => "메모리 순",
                    _ => "빌드 결과",
                };
                let mut hints = vec![arrows("↑↓", "이동"), ("tab".into(), next, sort)];
                if self.selected_process_has_session() {
                    hints.push(enter("세션으로"));
                }
                hints.push(("esc".into(), "닫기", Some(|| Box::new(Dismiss))));
                return hints;
            }
            Purpose::Bot => {
                return vec![
                    arrows("↑↓", "세션 고르기"),
                    (
                        "tab".into(),
                        if self.query.is_empty() {
                            "봇 목록"
                        } else {
                            "자동완성"
                        },
                        Some(|| Box::new(NextAttention)),
                    ),
                    enter("보내기"),
                    close,
                ];
            }
            Purpose::Tune => {
                let turn = arrows("←→", "바꾸기");
                return vec![arrows("↑↓", "항목"), turn, enter("적용"), close];
            }
            Purpose::Menu => {
                return vec![
                    arrows("↑↓", "고르기"),
                    arrows("←→", "앞, 안쪽"),
                    enter("선택"),
                    close,
                ];
            }
            Purpose::Snooze => {
                return vec![arrows("↑↓", "때"), enter("미루기"), close];
            }
            Purpose::Settings => {
                return vec![arrows("↑↓", "항목"), arrows("←→", "바꾸기"), close];
            }
            Purpose::Answer if self.choosing() => {
                return vec![
                    arrows("↑↓", "고르기"),
                    enter("정하기"),
                    (
                        "⌘Y".into(),
                        crate::choose::SEND,
                        Some(|| Box::new(crate::command::Approve)),
                    ),
                    (
                        "⌘⇧Y".into(),
                        crate::choose::SKIP,
                        Some(|| Box::new(crate::command::Deny)),
                    ),
                    ("esc".into(), "닫기", Some(|| Box::new(Dismiss))),
                ];
            }
            Purpose::Find | Purpose::Answer | Purpose::Instruct => {}
        }
        let mut hints = Vec::new();
        if self.purpose() == Purpose::Find && !self.picked.is_empty() {
            if self.can_finish() {
                hints.push((
                    "⌘E".into(),
                    "선택 끝내기",
                    Some((|| Box::new(Finish)) as ActionOf),
                ));
            }
            if self.can_delete() {
                hints.push((
                    "⌘⌫".into(),
                    "선택 삭제",
                    Some((|| Box::new(Delete)) as ActionOf),
                ));
            }
            hints.push((
                "esc".into(),
                "선택 해제",
                Some((|| Box::new(Dismiss)) as ActionOf),
            ));
            return hints;
        }
        if self.is_new_work() {
            hints.push(enter("새 작업으로 시작"));
        } else if self.purpose() == Purpose::Instruct && !self.query.is_empty() {
            hints.push(enter("보내기"));
        }
        // 방향키는 하나로 묶어 보여준다. 전체 폭 채팅에서는 그래프 이동 화살표 안내를 빼 혼란을 줄인다.
        let is_arrow = |c: &&command::Command| ["up", "down", "left", "right"].contains(&c.key);
        let usable = || COMMANDS.iter().filter(|c| (c.when)(self));
        let full_chat = self.detail == Detail::Open && self.chats() && self.chat_wide;
        if !full_chat {
            let keys: String = usable()
                .filter(is_arrow)
                .map(|c| command::key_label(c.key))
                .collect();
            if !keys.is_empty() {
                hints.push((keys, "이동", None));
            }
        }
        // 지우기와 연결은 ⌘K 목록에만 두어 한 줄에 들어가게 한다.
        // 왼쪽 메뉴에 늘 보이는 키와 지도 배율 키도 뺀다.
        let mut hidden = vec![
            "cmd-n",
            "cmd-k",
            "cmd-i",
            "cmd-b",
            "cmd-,",
            "cmd-r",
            "cmd-q",
            "cmd-l",
            "cmd-d",
            "cmd-j",
            "cmd-u",
            "cmd-shift-h",
            "cmd-shift-l",
            "cmd-shift-f",
            "cmd-=",
            "cmd--",
            "cmd-0",
            "alt-up",
            "alt-down",
            "cmd-backspace",
        ];
        if self.detail == Detail::Open {
            hidden.push("cmd-shift-e");
        }
        if self.purpose() == Purpose::Instruct {
            hints.push(("⇧↩".into(), "줄바꿈", None));
        }
        hints.extend(
            usable()
                .filter(|c| !is_arrow(c) && !hidden.contains(&c.key))
                .filter(|c| c.key != "enter" || !self.is_new_work())
                .map(|c| {
                    let release = c.key == "escape" && self.addressee().is_some();
                    let label = if release {
                        "놓고 세션 찾기"
                    } else {
                        c.label
                    };
                    (command::key_label(c.key), label, Some(c.action))
                }),
        );
        hints
    }

    pub(crate) fn render_hints(
        &self,
        theme: Theme,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        // 고치던 칸의 문제는 그 칸 아래에 적는다.
        let warning = self.works.warning.clone();
        let warning = warning.filter(|_| self.field_warning().is_none());
        let picked_badge = (self.browsing() && !self.picked.is_empty())
            .then(|| format!("선택 {}개", self.picked.len()));
        let target_badge = self.bot_open().then(|| match self.mention_state(cx) {
            MentionState::Target { tag, .. } => (format!("→ @{tag}로 전송"), theme.message),
            MentionState::Picking { .. } => ("@세션 고르는 중".into(), theme.message),
            MentionState::None => ("→ Jihwi".into(), theme.muted),
        });
        let hints = self.hints();
        let folds = hints.len() > HINTS;
        let all = (folds && self.all_hints == Some(self.purpose())).then(|| {
            let rows = hints.iter().enumerate();
            let rows = rows.map(|(i, (key, label, action))| {
                let action = *action;
                div()
                    .id(("all-hint", i))
                    .debug_selector(|| format!("all-hint-{key}"))
                    .flex()
                    .gap(px(12.0))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .child(
                        div()
                            .w(px(56.0))
                            .flex_none()
                            .text_color(color(theme.muted))
                            .child(key.clone()),
                    )
                    .child(*label)
                    .when_some(action, |el, action| {
                        el.role(Role::Button)
                            .aria_label(*label)
                            .cursor_pointer()
                            .hover(|el| el.bg(color(theme.selection)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.all_hints = None;
                                window.dispatch_action(action(), cx);
                                cx.notify();
                            }))
                    })
            });
            let list = div()
                .id("all-hints")
                .debug_selector(|| "all-hints".into())
                .occlude()
                .min_w(px(220.0))
                .p(px(4.0))
                .bg(color(theme.panel))
                .border_1()
                .border_color(color(theme.border))
                .rounded(px(10.0))
                .shadow_lg()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(color(theme.text))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.all_hints = None;
                    cx.notify();
                }))
                .children(rows);
            // 단추를 덮어, 바깥을 눌러 닫힌 뒤에 같은 누름으로 다시 열리지 않게 한다.
            div().absolute().left_0().bottom_0().child(
                deferred(
                    anchored()
                        .anchor(Anchor::BottomLeft)
                        .snap_to_window_with_margin(px(8.0))
                        .child(list),
                )
                .with_priority(1),
            )
        });
        let hints = few_hints(hints)
            .into_iter()
            .enumerate()
            .map(|(i, (key, label, action))| {
                div()
                    .id(("hint", i))
                    .flex()
                    .flex_none()
                    .gap(px(6.0))
                    .child(key)
                    .child(label)
                    .when_some(action, |el, action| {
                        el.role(Role::Button)
                            .aria_label(label)
                            .hover(|el| el.text_color(color(theme.text)))
                            .on_click(move |_, window, cx| window.dispatch_action(action(), cx))
                    })
            });
        let line = div()
            .min_w_0()
            // 다 들어가지 않는 안내는 다음 줄로 밀려 통째로 숨는다.
            .h(px(20.0))
            .line_height(px(20.0))
            .flex()
            .flex_wrap()
            .gap_x(px(16.0))
            .overflow_hidden()
            .text_size(px(12.0))
            .text_color(color(theme.muted))
            .children(picked_badge.map(|text| {
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(theme.attention))
                    .child(text)
            }))
            .children(target_badge.map(|(text, ink)| {
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(ink))
                    .child(text)
            }))
            .children(warning.map(|text| {
                let url = text.split_whitespace().find(|w| w.starts_with("https://"));
                let url = url.map(str::to_owned);
                div()
                    .id("line-warning")
                    .debug_selector(|| "line-warning".into())
                    .flex_none()
                    .max_w(px(640.0))
                    .truncate()
                    .text_color(color(text.ink(theme)))
                    .child(one_line(&text))
                    .when_some(url, |el, url| {
                        el.role(Role::Link)
                            .aria_label(SharedString::from(url.clone()))
                            .cursor_pointer()
                            .text_color(color(theme.message))
                            .hover(|el| el.underline())
                            .on_click(move |_, _, cx| cx.open_url(&url))
                    })
            }))
            .children(hints);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.0))
            .text_size(px(12.0))
            .text_color(color(theme.muted))
            .child(line)
            .when(folds, |el| {
                el.child(
                    div()
                        .id("hints-more")
                        .debug_selector(|| "hints-more".into())
                        .role(Role::Button)
                        .aria_label("쓸 수 있는 키 모두 보기")
                        .flex_none()
                        .px(px(4.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|el| el.bg(color(theme.selection)).text_color(color(theme.text)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.all_hints = Some(this.purpose());
                            cx.notify();
                        }))
                        .relative()
                        .child("모든 키")
                        .children(all),
                )
            })
    }
}

/// 오른쪽 패널에서 고른 것
#[derive(PartialEq)]
struct SideAt {
    purpose: Purpose,
    /// 작업과 단계, 또는 세션
    target: String,
    /// 지도에서 고른 노드
    node: Option<String>,
}

/// 늘 보일 안내. `↩`와 화살표가 아닌 것을 먼저 고르고 원래 순서로 둔다.
fn few_hints<T>(mut hints: Vec<(String, &'static str, T)>) -> Vec<(String, &'static str, T)> {
    let weight = |key: &str| match key {
        "↩" | "⌘." | "⌘Y" | "⌘⇧Y" => 0,
        "esc" => 2,
        // 버리거나 지우는 일은 먼저 권하지 않는다.
        "⌘⌫" => 4,
        key if key.chars().all(|c| "↑↓←→".contains(c)) => 3,
        _ => 1,
    };
    while hints.len() > HINTS {
        let worst = (0..hints.len()).max_by_key(|&i| (weight(&hints[i].0), i));
        hints.remove(worst.unwrap_or_default());
    }
    hints
}

pub(crate) type ActionOf = fn() -> Box<dyn gpui::Action>;

/// 입력줄 바로 위에 뜨는 목록
pub(crate) fn popup(
    id: &'static str,
    label: &'static str,
    width: f32,
    theme: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .aria_label(label)
        .occlude()
        .flex_none()
        .w(px(width))
        .max_w_full()
        .p(px(6.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(color(theme.border))
        .shadow_lg()
        .bg(color(theme.panel))
        .text_size(px(13.0))
}

/// 오른쪽 패널의 틀. 목록이 남은 높이를 쓰고 그 안에서 스크롤한다.
pub(crate) fn side_panel(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .aria_label(label)
        .size_full()
        .min_h_0()
        .flex()
        .flex_col()
        .p(px(10.0))
        .text_size(px(13.0))
}

pub(crate) fn row(theme: Theme, current: bool) -> gpui::Div {
    div()
        .flex()
        .gap(px(10.0))
        .px(px(10.0))
        .line_height(px(28.0))
        .rounded(px(7.0))
        .when(current, |el| el.bg(color(theme.selection)))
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
        self.note_shown(window, cx);
        self.note_choice();
        self.settle_menu();
        self.follow_side(window, cx);
        if std::mem::take(&mut self.flows.stale) {
            self.clear_input(window, cx);
        }
        let placeholder = self.placeholder();
        let show_cursor = self.accepts_text();
        let multiline = matches!(
            self.purpose(),
            Purpose::Instruct | Purpose::Compose | Purpose::Bot | Purpose::Guide | Purpose::Object
        ) || self.flows_take_lines()
            || self.crew_takes_lines();
        self.input.update(cx, |input, _| {
            input.dress(placeholder, theme);
            input.set_show_cursor(show_cursor);
            input.set_multiline(multiline);
        });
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
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::zoom_reset))
            .on_action(cx.listener(Self::open))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::next_attention))
            .on_action(cx.listener(Self::show_commands))
            .on_action(cx.listener(Self::new_work))
            .on_action(cx.listener(Self::pick_folder))
            .on_action(cx.listener(Self::pick_model_panel))
            .on_action(cx.listener(Self::pick_branch_panel))
            .on_action(cx.listener(Self::pick_site_panel))
            .on_action(cx.listener(Self::pick_method_panel))
            .on_action(cx.listener(Self::show_more))
            .on_action(cx.listener(Self::pick_grant_panel))
            .on_action(cx.listener(Self::open_snooze))
            .on_action(cx.listener(Self::toggle_chat_wide))
            .on_action(cx.listener(Self::history_prev))
            .on_action(cx.listener(Self::history_next))
            .on_action(cx.listener(Self::plan_work))
            .on_action(cx.listener(Self::approve))
            .on_action(cx.listener(Self::deny))
            .on_action(cx.listener(Self::interrupt))
            .on_action(cx.listener(Self::open_inbox))
            .on_action(cx.listener(Self::open_proofs))
            .on_action(cx.listener(Self::open_processes))
            .on_action(cx.listener(Self::open_bot))
            .on_action(cx.listener(Self::open_crew))
            .on_action(cx.listener(Self::open_flows))
            .on_action(cx.listener(Self::export_skill))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::wire))
            .on_action(cx.listener(Self::connect))
            .on_action(cx.listener(Self::toggle_pick))
            .on_action(cx.listener(Self::switch_session))
            .on_action(cx.listener(Self::verify))
            .on_action(cx.listener(Self::clean_up))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::finish))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::quit))
            .size_full()
            .flex()
            .font_family(".SystemUIFont")
            .bg(color(theme.background))
            .text_color(color(theme.text))
            .child(self.render_sidebar(theme, cx))
            .child(self.render_main(theme, window, cx))
            .children(self.render_menu(theme, window, cx))
    }
}

pub(crate) struct Stroke {
    hex: u32,
    opacity: f32,
    width: f32,
    dashed: bool,
    pub curves: Vec<[Point<Pixels>; 4]>,
}

impl Stroke {
    pub fn new(hex: u32, opacity: f32, width: f32, dashed: bool) -> Self {
        Self {
            hex,
            opacity,
            width,
            dashed,
            curves: Vec::new(),
        }
    }

    pub fn paint(self, origin: Point<Pixels>, window: &mut Window) {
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

fn origin_scaled(node: &Placed, zoom: f32) -> (f32, f32) {
    (
        MARGIN - 10.0 + node.depth as f32 * COLUMN * zoom,
        MARGIN / 2.0 + node.row * ROW * zoom,
    )
}

/// 다른 열은 S자로 잇고, 같은 열은 오른쪽으로 휘게 잇는다.
fn curve_scaled(
    link: &Link,
    from_depth: usize,
    to_depth: usize,
    a: (f32, f32),
    b: (f32, f32),
    zoom: f32,
) -> [Point<Pixels>; 4] {
    // 메시지 선은 같은 두 노드의 계층 선과 겹치지 않게 조금 내린다.
    let shift = if matches!(link.kind, LinkKind::Messaged | LinkKind::Asks) {
        6.0 * zoom
    } else {
        0.0
    };
    let middle = (NODE_HEIGHT * zoom) / 2.0 + shift;
    let p = |x: f32, y: f32| point(px(x), px(y));
    let (ay, by) = (a.1 + middle, b.1 + middle);
    let node_w = NODE_WIDTH * zoom;
    if from_depth == to_depth {
        let edge = a.0 + node_w;
        let bend = edge + 18.0 * zoom + ((ay - by).abs() * 0.12).min(36.0 * zoom);
        return [p(edge, ay), p(bend, ay), p(bend, by), p(edge, by)];
    }
    let (start, end) = if from_depth < to_depth {
        (a.0 + node_w, b.0)
    } else {
        (a.0, b.0 + node_w)
    };
    let half = (start + end) / 2.0;
    [p(start, ay), p(half, ay), p(half, by), p(end, by)]
}

/// 여러 열을 건너는 선을 `tops`에 있는 노드들 사이로 지나게 나눈다.
fn around_scaled(
    [start, .., end]: [Point<Pixels>; 4],
    tops: &[f32],
    columns: f32,
    zoom: f32,
) -> [[Point<Pixels>; 4]; 3] {
    let row = ROW * zoom;
    let node_h = NODE_HEIGHT * zoom;
    let node_w = NODE_WIDTH * zoom;
    let col = COLUMN * zoom;
    let gap = row - node_h;
    let (left, right) = match start.x < end.x {
        true => (start, end),
        false => (end, start),
    };
    let (from, to) = (f32::from(left.y), f32::from(right.y));
    let free = |y: f32| {
        let mut tops = tops.iter();
        !tops.any(|top| y > top - gap / 3.0 && y < top + node_h + gap / 3.0)
    };
    let beside = tops
        .iter()
        .flat_map(|top| [top - gap / 2.0, top + node_h + gap / 2.0]);
    let far = |y: f32| (y - from).abs() + (y - to).abs();
    let lane = [from, to]
        .into_iter()
        .chain(beside)
        .filter(|y| free(*y))
        .min_by(|a, b| far(*a).total_cmp(&far(*b)))
        .unwrap_or(to);
    let near = left.x + px(col - node_w);
    let away = near + px(col * columns - (col - node_w));
    let bend = |a: Point<Pixels>, b: Point<Pixels>| {
        let half = (a.x + b.x) / 2.0;
        [a, point(half, a.y), point(half, b.y), b]
    };
    let (enter, leave) = (point(near, px(lane)), point(away, px(lane)));
    [bend(left, enter), bend(enter, leave), bend(leave, right)]
}

#[cfg(test)]
fn around(pts: [Point<Pixels>; 4], tops: &[f32], columns: f32) -> [[Point<Pixels>; 4]; 3] {
    around_scaled(pts, tops, columns, 1.0)
}

/// 상태를 색과 모양으로 함께 구분한다.
/// 에이전트 이름에서 서비스를 고른다. 하위 에이전트도 같은 서비스다.
pub(crate) fn service(agent: &str) -> &str {
    match agent.trim_end_matches("-sub") {
        "orca-run" => "작업 묶음",
        "bot" => "봇",
        other => other,
    }
}

/// 컨텍스트가 찬 정도. 색만으로 구분하지 않도록 숫자를 함께 적는다.
pub(crate) fn gauge(percent: u64, width: f32, theme: Theme) -> impl IntoElement + use<> {
    let ink = if percent >= 80 {
        theme.attention
    } else {
        theme.muted
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .text_color(color(ink))
        .child(
            div()
                .w(px(width))
                .h(px(4.0))
                .rounded_full()
                .bg(color(theme.line))
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(px(width * percent as f32 / 100.0))
                        .bg(color(ink)),
                ),
        )
        .child(format!("{percent}%"))
}

pub(crate) fn mark(
    progress: Progress,
    state: &str,
    glow: f32,
    theme: Theme,
) -> impl IntoElement + use<> {
    let base = div().flex_none();
    let sign = |text: &'static str, ink| {
        div()
            .flex_none()
            .text_size(px(12.0))
            .text_color(color(ink))
            .child(text)
    };
    match progress {
        Progress::Waiting => base
            .size(px(9.0))
            .rounded(px(1.5))
            .bg(color(theme.attention)),
        Progress::Working => base
            .size(px(9.0))
            .rounded_full()
            .bg(color(theme.active))
            .opacity(glow),
        Progress::Passed => sign("✓", theme.active),
        Progress::Doubtful => sign("!", theme.attention).font_weight(FontWeight::BOLD),
        Progress::Failed => sign("✕", theme.danger),
        Progress::Checking => sign("…", theme.muted),
        Progress::Answered => sign("?", theme.text),
        Progress::Other if state == "run" => base.w(px(8.0)).h(px(2.0)).bg(color(theme.muted)),
        Progress::Other if tone(state) == Tone::Idle => base
            .size(px(8.0))
            .rounded_full()
            .border_1()
            .border_color(color(theme.muted)),
        Progress::Other => base
            .size(px(4.0))
            .mx(px(2.0))
            .rounded_full()
            .bg(color(theme.muted)),
    }
}

/// 사인 곡선이라 밝기의 끝에서도 갑자기 꺾이지 않는다.
fn glow(elapsed: Duration) -> f32 {
    let turn = elapsed.as_secs_f32() / BREATH.as_secs_f32();
    let wave = (turn * std::f32::consts::TAU).cos() * 0.5 + 0.5;
    DIMMEST + (1.0 - DIMMEST) * wave
}

pub(crate) fn one_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn few_hints_keep_what_matters() {
        let all = ["↑↓", "←→", "tab", "⌘T", "⌘.", "↩", "esc"];
        let keys = |list: &[&str]| -> Vec<String> {
            let hints = list.iter().map(|k| (k.to_string(), "", ())).collect();
            few_hints(hints).into_iter().map(|h| h.0).collect()
        };
        assert_eq!(keys(&all), ["tab", "⌘.", "↩"]);
        assert_eq!(keys(&["↑↓", "↩", "esc"]), ["↑↓", "↩", "esc"]);
    }

    #[test]
    fn a_line_over_columns_goes_between_nodes() {
        let p = |x: f32, y: f32| point(px(x), px(y));
        // 가운데 열에 노드 둘이 위아래로 붙어 있고, 그 뒤를 지나려 한다.
        let tops = [0.0, ROW];
        let (from, to) = (p(NODE_WIDTH, 30.0), p(COLUMN * 2.0, ROW + 30.0));
        for ends in [[from, to], [to, from]] {
            let [a, b, c] = around([ends[0], from, to, ends[1]], &tops, 1.0);
            assert_eq!((a[0], c[3]), (from, to), "양끝은 그대로다");
            assert_eq!((a[3], b[3]), (b[0], c[0]), "끊기지 않는다");
            let lane = f32::from(b[0].y);
            assert_eq!(b[0].y, b[3].y);
            assert!(
                lane > NODE_HEIGHT && lane < ROW,
                "노드 사이로 지난다: {lane}"
            );
            assert_eq!(b[0].x, px(COLUMN));
            assert_eq!(b[3].x, px(COLUMN + NODE_WIDTH));
        }
        let [_, clear, _] = around([from, from, to, to], &[300.0], 1.0);
        assert_eq!(clear[0].y, from.y, "비어 있으면 곧게 간다");
    }

    #[test]
    fn working_light_changes_gently_and_never_goes_out() {
        let mut last = glow(Duration::ZERO);
        for step in 1..200 {
            let now = glow(BREATH_STEP * step);
            assert!((now - last).abs() < 0.05, "한 번에 크게 바뀌지 않는다");
            assert!((DIMMEST..=1.0).contains(&now));
            last = now;
        }
    }
}
