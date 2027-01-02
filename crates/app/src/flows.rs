//! 워크플로우를 발동하고, 끝맺고, 화면에서 고치는 일. 단계의 실행은 `core::run`이 한다.

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use anyhow::{Context as _, Result};
use futures::{StreamExt, channel::mpsc};
use gpui::{AppContext as _, ClipboardItem, Context, ScrollHandle, TaskExt, Window};
use jiff::Zoned;
use jihwi_core::{
    cron::Cron,
    edit::Field,
    flowlog::Entry,
    github::Gh,
    hook::{self, Auth, Delivery, Hook, Hooks, Server},
    plan::Kind,
    planner::{Request, Tell},
    rehearse::{Rehearsal, rehearse, sends_out},
    routing::{Duty, Need},
    run::{Merging, Origin, Phase, Run},
    session::Ask,
    workflow::{self, Bot, Drafted, Fire, Library, MAX_DEPTH, Trigger, Workflow},
    worktree,
};

use crate::{
    alert::Alert,
    command::{Flows as OpenFlows, Skill},
    flow_edit::Act,
    flow_make::{Way, kind_placeholder},
    flow_tune::Start,
    issues::Lookout,
    notify::Told,
    progress::short_model,
    run::{End, Place},
    view::{Detail, Jihwi},
    work::{Confirm, Mode, Purpose, shorten},
};

/// 해석하지 못한 워크플로우나 봇 파일을 알리는 말
const UNREAD: &str = "읽지 못한 파일";

/// 사람이 앱에서 직접 시작함
pub(crate) const BY_HAND: &str = "직접 시작";
/// 끝맺지 않은 실행이 이만큼 쌓이면 더 시작하지 않는다.
pub(crate) const OPEN_RUNS: usize = 5;
const SHOWN: usize = 50;

/// 미리 돌려 본 워크플로우, 그때 쓸 수 있던 모델의 수, 결과
type Rehearsed = (Workflow, usize, Result<Rehearsal, String>);

/// 우리말로 워크플로우를 만들거나 고치는 일. 테스트에서는 가짜로 바꾼다.
pub type DraftTask = Arc<
    dyn Fn(
            &Request,
            Option<&Workflow>,
            &[Workflow],
            &[Bot],
            &jihwi_core::routing::Rules,
            &AtomicBool,
            Tell,
        ) -> Result<Drafted>
        + Send
        + Sync,
>;

/// 모델이 그리는 중인 일
pub(crate) struct Thinking {
    pub stop: Arc<AtomicBool>,
    /// 새로 그리는지. 아니면 보고 있던 것을 고친다.
    pub new: bool,
    pub task: String,
    pub model: String,
    pub began: Instant,
    /// 지금까지 한 일과 그때
    pub news: Vec<(Instant, String)>,
}

const MAX_NEWS: usize = 200;

/// 입력줄에 쓰는 글의 쓰임
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Want {
    /// 고른 것을 고칠 말
    #[default]
    Edit,
    /// 새 워크플로우의 이름이나 설명
    New,
    /// 시작할 때 넘길 글
    Input,
    /// 서명을 확인할 비밀값
    Secret,
    /// 이슈를 찾을 라벨
    Label,
    /// 워크플로우의 이름
    Name,
    /// 지난 실행을 이 단계부터 다시
    Again(usize),
    /// 더할 단계. `root`면 앞 단계 없이 둔다.
    Step { root: bool, kind: Kind },
    /// 고른 단계의 칸에 넣을 글
    Field(Field),
}

impl Want {
    pub fn first_step() -> Self {
        Self::Step {
            root: true,
            kind: Kind::Agent,
        }
    }
}

/// 켜진 일정을 바꾸면 이만큼(초) 지난 뒤부터 시작한다.
const SETTLE: i64 = 60;
const DROPPED: &str = "사람이 버림";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Item {
    /// 다른 에이전트가 보낸 제안
    Offer(usize),
    Flow(usize),
}

/// 가운데에서 고를 수 있는 것
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    Name,
    Auto,
    Merge,
    /// 이 워크플로우를 쓸 봇
    Bots,
    Trigger(usize),
    /// 시작하는 때를 더할 자리
    Add,
    Node(usize),
}

/// 지우기 전에 확인받을 것
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gone {
    Flow(String),
    Bot(String),
    /// 끝낸 세션의 합치지 않은 worktree
    Tree(std::path::PathBuf),
}

pub(crate) struct Flows {
    rehearsed: RefCell<Option<Rehearsed>>,
    /// 고른 워크플로우의 앞 버전. 새것부터
    pub kept: Vec<Workflow>,
    kept_of: Option<(String, u32)>,
    library: Option<Library>,
    stamp: Option<u64>,
    pub list: Vec<Workflow>,
    pub bots: Vec<Bot>,
    pub broken: Vec<String>,
    hooks: Hooks,
    /// 비밀값을 정한 워크플로우. 꺼진 것도 든다.
    secrets: BTreeSet<String>,
    server: Option<Server>,
    port: Option<u16>,
    pub hook_error: Option<String>,
    deliver: Option<mpsc::UnboundedSender<Delivery>>,
    pub(crate) queue: VecDeque<(Option<i64>, Fire)>,
    /// 모델 목록을 읽기 전에는 배치할 수 없다.
    pub ready: bool,
    pub gh: Gh,
    /// 워크플로우마다 이슈를 마지막으로 읽은 결과
    pub lookouts: HashMap<String, Lookout>,
    /// 작업마다 PR을 읽는 일
    pub glances: HashMap<String, crate::pulls::Glance>,
    draft: DraftTask,
    pub want: Want,
    pub way: Way,
    pub history: bool,
    pub side: usize,
    pub spot: Option<usize>,
    pub entry: usize,
    pub entries: Vec<Entry>,
    past: Option<Run>,
    pub proposal: Option<Drafted>,
    /// 연 제안이 밖에서 온 것이면 그 이름
    pub offered: Option<String>,
    pub offers: Vec<(String, Drafted)>,
    /// 단계의 칸을 고르는 중이면 그 자리
    pub field: Option<usize>,
    /// 적던 자리가 사라져 입력칸에 남은 글을 비워야 하는지
    pub stale: bool,
    /// 새로 켜졌거나 바뀌어 지금부터 세야 하는 일정과, 고르는 중일 수 있는지
    fresh: Vec<(String, bool)>,
    /// 도는 중에 바뀐 일정과 바뀐 때(초). 다 고를 때까지 시작하지 않는다.
    held: HashMap<String, i64>,
    /// 다음 단계를 고르는 중이면 앞 단계의 key
    pub linking: Option<String>,
    /// 바꾸기 전과 바꾼 뒤
    pub undo: Vec<(Workflow, Workflow)>,
    pub thinking: Option<Thinking>,
    pub told: Told,
    pub scroll: ScrollHandle,
    /// 오른쪽 패널
    pub detail: ScrollHandle,
}

impl Default for Flows {
    fn default() -> Self {
        Self {
            library: None,
            stamp: None,
            list: Vec::new(),
            bots: Vec::new(),
            broken: Vec::new(),
            hooks: Hooks::default(),
            secrets: BTreeSet::new(),
            server: None,
            port: None,
            hook_error: None,
            deliver: None,
            queue: VecDeque::new(),
            rehearsed: RefCell::default(),
            kept: Vec::new(),
            kept_of: None,
            ready: false,
            gh: Gh::default(),
            lookouts: HashMap::new(),
            glances: HashMap::new(),
            draft: Arc::new(workflow::draft),
            want: Want::Edit,
            way: Way::default(),
            history: false,
            side: 0,
            spot: None,
            entry: 0,
            entries: Vec::new(),
            past: None,
            proposal: None,
            offered: None,
            offers: Vec::new(),
            field: None,
            stale: false,
            fresh: Vec::new(),
            held: HashMap::new(),
            linking: None,
            undo: Vec::new(),
            thinking: None,
            told: Told::default(),
            scroll: ScrollHandle::new(),
            detail: ScrollHandle::new(),
        }
    }
}

impl Flows {
    pub fn items(&self) -> Vec<Item> {
        let offers = (0..self.offers.len()).map(Item::Offer);
        offers.chain((0..self.list.len()).map(Item::Flow)).collect()
    }

    /// 밖에서 온 제안을 골랐지만 아직 열지 않았는지
    pub(crate) fn offer_closed(&self) -> bool {
        self.proposal.is_none() && matches!(self.item(), Some(Item::Offer(_)))
    }

    pub fn item(&self) -> Option<Item> {
        self.items().get(self.side).copied()
    }

    /// 지금 보는 워크플로우. 저장하기 전의 제안이 있으면 그것
    pub fn flow(&self) -> Option<&Workflow> {
        if let Some(proposal) = &self.proposal {
            return Some(&proposal.flow);
        }
        match self.item()? {
            Item::Flow(i) => self.list.get(i),
            Item::Offer(_) => None,
        }
    }

    pub(crate) fn flow_id(&self) -> Result<String> {
        let flow = self.flow().context("고른 워크플로우가 없음")?;
        Ok(flow.id.clone())
    }

    /// 시작하는 때를 사람이 읽을 말로. 앞의 워크플로우는 ID 대신 이름을 쓴다.
    pub fn when(&self, trigger: &Trigger) -> String {
        let text = trigger.describe();
        let Trigger::After { workflow, .. } = trigger else {
            return text;
        };
        let found = self.list.iter().find(|f| f.id == *workflow);
        found.map_or(text.clone(), |f| {
            text.replacen(workflow.as_str(), &f.name, 1)
        })
    }

    pub fn memory(&self, bot: &str) -> String {
        let library = self.library.as_ref();
        library.map(|l| l.memory(bot)).unwrap_or_default()
    }

    /// 목록이 바뀌어도 같은 것을 찾을 이름
    fn name_of(&self, item: Item) -> (u8, String) {
        match item {
            Item::Offer(i) => (0, self.offers[i].0.clone()),
            Item::Flow(i) => (1, self.list[i].id.clone()),
        }
    }

    pub fn has_secret(&self, id: &str) -> bool {
        self.secrets.contains(id)
    }

    pub fn url(&self, id: &str) -> String {
        let port = self.server.as_ref().map_or(hook::PORT, Server::port);
        format!("http://127.0.0.1:{port}/hook/{id}")
    }

    pub fn name(&self, id: &str) -> String {
        let flow = self.list.iter().find(|f| f.id == id);
        flow.map_or_else(|| id.to_owned(), |f| f.name.clone())
    }

    pub(crate) fn library(&self) -> Result<&Library> {
        self.library.as_ref().context("워크플로우 폴더를 열지 않음")
    }

    pub(crate) fn select(&mut self, find: impl Fn(&Self, Item) -> bool) {
        let items = self.items();
        if let Some(at) = items.iter().position(|i| find(self, *i)) {
            self.side = at;
        }
        self.side = self.side.min(items.len().saturating_sub(1));
    }

    pub(crate) fn select_flow(&mut self, id: &str) {
        self.select(|f, item| matches!(item, Item::Flow(i) if f.list[i].id == id));
    }
}

impl Jihwi {
    /// `port`가 없으면 웹훅을 듣지 않는다.
    pub fn load_flows(&mut self, root: PathBuf, port: Option<u16>, cx: &mut Context<Self>) {
        self.flows.library = Some(Library::new(root));
        self.flows.port = port;
        let (deliver, mut delivered) = mpsc::unbounded();
        self.flows.deliver = Some(deliver);
        cx.spawn(async move |this, cx| {
            while let Some(delivery) = delivered.next().await {
                let done = this.update(cx, |this, cx| this.delivered(delivery, cx));
                if done.is_err() {
                    break;
                }
            }
        })
        .detach();
        if let Some(journal) = &self.runs.journal {
            match journal.fires() {
                Ok(fires) => {
                    let fires = fires.into_iter().map(|(id, fire)| (Some(id), fire));
                    self.flows.queue = fires.collect();
                }
                Err(e) => {
                    self.works.warning =
                        Some(Alert::failed(format!("기다리던 발동을 읽지 못함. {e:#}")))
                }
            }
        }
        self.reload_flows();
    }

    /// 시험에서 가짜 `gh`를 쓴다.
    pub fn replace_gh(&mut self, gh: Gh) {
        self.flows.gh = gh;
    }

    pub fn replace_draft(&mut self, draft: DraftTask) {
        self.flows.draft = draft;
    }

    /// 읽은 워크플로우
    pub fn workflows(&self) -> &[Workflow] {
        &self.flows.list
    }

    /// 화면에 보이는 실행
    pub fn shown_flow_run(&self) -> Option<&Run> {
        let entry = self.flows.entries.get(self.flows.entry)?;
        let mut live = self.all_runs();
        live.find(|r| r.id == entry.id).or(self.flows.past.as_ref())
    }

    pub(crate) fn reload_flows(&mut self) {
        let Some(library) = &self.flows.library else {
            return;
        };
        let stamp = library.stamp();
        if self.flows.stamp == Some(stamp) {
            return;
        }
        let first = self.flows.stamp.is_none();
        let shown = self.flows.item().map(|item| self.flows.name_of(item));
        let step = self.picked_step().zip(self.flows.flow());
        let step = step.map(|(at, f)| f.steps[at].key.clone());
        let (list, mut broken) = library.flows();
        let (bots, more) = library.bots();
        broken.extend(more);
        let (offers, stale) = library.proposals();
        let stale = stale.into_iter();
        broken.extend(stale.map(|(name, why)| format!("제안 {name}: {why}")));
        let new = offers.iter().find(|(name, _)| {
            let known = self.flows.offers.iter().any(|(old, _)| old == name);
            !known && self.flows.offered.as_ref() != Some(name)
        });
        if let Some((_, made)) = new {
            self.works.warning = Some(
                format!(
                    "워크플로우 제안이 옴: {}. ⌘I에서 볼 수 있음",
                    made.flow.name
                )
                .into(),
            );
        }
        self.flows.offers = offers;
        self.flows.stamp = Some(stamp);
        let old = std::mem::replace(&mut self.flows.list, list);
        if !first {
            self.follow_changes(&old);
        }
        self.flows.bots = bots;
        if !broken.is_empty() && (first || broken != self.flows.broken) {
            self.works.warning = Some(Alert::failed(format!("{UNREAD}: {}", broken.join(". "))));
        }
        // 고친 파일을 아직 못 읽는 것처럼 보이지 않게 지난 알림을 거둔다.
        let told = |w: &Alert| w.starts_with(UNREAD);
        if broken.is_empty() && self.works.warning.as_ref().is_some_and(told) {
            self.works.warning = None;
        }
        self.flows.broken = broken;
        if let Some(shown) = shown {
            self.flows.select(|f, item| f.name_of(item) == shown);
            let now = self.flows.item().map(|item| self.flows.name_of(item));
            // 고치던 것이 사라졌으면 옆의 것에 저장하지 않는다.
            let gone = now.as_ref() != Some(&shown) && self.flows.proposal.is_none();
            if gone && !matches!(self.flows.want, Want::Edit | Want::New) {
                self.lose_place();
            }
        }
        // 파일이 밖에서 바뀌어 단계의 자리가 달라졌어도 고르던 단계를 따라간다.
        if let Some(key) = step.filter(|_| self.flows.proposal.is_none()) {
            let at = self.flows.flow().and_then(|f| f.place(&key));
            let spot = at.and_then(|at| self.spots().iter().position(|s| *s == Spot::Node(at)));
            if spot.is_none() {
                self.lose_place();
            }
            self.flows.spot = spot;
        }
        let lost = match self.flows.want {
            Want::Secret => !self.secret_here(),
            Want::Label => !self.issue_here(),
            _ => false,
        };
        if lost {
            self.lose_place();
        }
        self.listen();
    }

    /// 적던 자리가 없어졌다. 그 글이 다른 곳에 가지 않게 비운다.
    pub(crate) fn lose_place(&mut self) {
        self.flows.stale |= self.flows.want != Want::Edit && self.in_flows();
        self.flows.field = None;
        self.flows.linking = None;
        self.flows.want = Want::Edit;
    }

    /// 비밀값을 적을 웹훅을 골랐는지
    pub(crate) fn secret_here(&self) -> bool {
        let trigger = match self.spot() {
            Some(Spot::Trigger(at)) => self.flows.flow().and_then(|f| f.triggers.get(at)),
            _ => None,
        };
        self.flows.proposal.is_none() && matches!(trigger, Some(Trigger::Webhook { .. }))
    }

    /// 파일이 바뀌면 예전 보내는 쪽의 비밀값을 지우고, 새로 켜진 일정은 지금부터 센다.
    fn follow_changes(&mut self, old: &[Workflow]) {
        let auth = |flow: &Workflow| match flow.webhook() {
            Some(Trigger::Webhook { auth, .. }) => Some(*auth),
            _ => None,
        };
        let mut fresh = Vec::new();
        let mut stale = Vec::new();
        for flow in &self.flows.list {
            let was = old.iter().find(|f| f.id == flow.id);
            let sender = was.and_then(auth);
            if sender.is_some() && sender != auth(flow) {
                stale.push(flow.id.clone());
            }
            for trigger in flow.triggers.iter().filter(|_| flow.enabled) {
                let Trigger::Schedule { cron, on: true, .. } = trigger else {
                    continue;
                };
                let same =
                    |t: &&Trigger| matches!(t, Trigger::Schedule { cron: c, .. } if c == cron);
                let was = was.filter(|f| f.enabled);
                let known: Vec<_> = was.iter().flat_map(|f| &f.triggers).filter(same).collect();
                if !known.iter().any(|t| t.on()) {
                    let turning = was.is_some() && known.is_empty();
                    fresh.push((format!("cron:{}:{cron}", flow.id), turning));
                }
            }
        }
        self.flows.fresh.extend(fresh);
        if let Some(library) = &self.flows.library {
            for id in stale {
                if let Err(e) = library.drop_secret(&id) {
                    self.works.warning =
                        Some(Alert::failed(format!("예전 비밀값을 지우지 못함. {e:#}")));
                }
            }
        }
    }

    /// 켜진 웹훅이 있을 때만 포트를 연다.
    pub(crate) fn listen(&mut self) {
        let Some(library) = &self.flows.library else {
            return;
        };
        let secrets = library.secrets();
        let on = self.flows.list.iter().filter(|f| f.enabled);
        let hooks = on.filter_map(|flow| match flow.webhook()? {
            Trigger::Webhook { auth, on: true, .. } => {
                let secret = secrets.get(&flow.id)?.clone();
                Some((
                    flow.id.clone(),
                    Hook {
                        auth: *auth,
                        secret,
                    },
                ))
            }
            _ => None,
        });
        let hooks: std::collections::HashMap<_, _> = hooks.collect();
        self.flows.secrets = secrets.keys().cloned().collect();
        let any = !hooks.is_empty();
        *self
            .flows
            .hooks
            .write()
            .unwrap_or_else(PoisonError::into_inner) = hooks;
        if !any {
            self.flows.server = None;
            self.flows.hook_error = None;
            return;
        }
        let (Some(port), Some(deliver), None) =
            (self.flows.port, &self.flows.deliver, &self.flows.server)
        else {
            return;
        };
        let deliver = deliver.clone();
        let send = move |delivery| deliver.unbounded_send(delivery).is_ok();
        match Server::start(port, self.flows.hooks.clone(), send) {
            Ok(server) => {
                self.flows.server = Some(server);
                self.flows.hook_error = None;
            }
            Err(e) => {
                let error = format!("{e:#}");
                if self.flows.hook_error.as_ref() != Some(&error) {
                    self.works.warning = Some(Alert::failed(error.clone()));
                }
                self.flows.hook_error = Some(error);
            }
        }
    }

    /// 확인을 마친 웹훅. 조건에 맞고 처음 온 것만 시작한다.
    pub fn delivered(&mut self, delivery: Delivery, cx: &mut Context<Self>) {
        let flow = self.flows.list.iter().find(|f| f.id == delivery.workflow);
        let Some(Trigger::Webhook {
            only,
            key,
            cooldown,
            on: true,
            ..
        }) = flow.filter(|f| f.enabled).and_then(Workflow::webhook)
        else {
            return;
        };
        let id = delivery.workflow.clone();
        if !hook::passes(only, &delivery) {
            self.note_flow(&id, "조건에 맞지 않는 웹훅을 넘김");
            return;
        }
        let now = jiff::Timestamp::now().as_second();
        let mut marks = Vec::new();
        if let Some(seen) = &delivery.id {
            marks.push((format!("seen:{id}:{seen}"), 7 * 24 * 60 * 60));
        }
        if !key.is_empty()
            && let Some(group) = hook::group(key, &delivery)
        {
            marks.push((format!("same:{id}:{group}"), i64::from(*cooldown) * 60));
        }
        if let Some(journal) = &self.runs.journal {
            let recent = |(mark, wait): &(String, i64)| {
                let at = journal.mark(mark).ok().flatten();
                at.is_some_and(|at| now - at < *wait)
            };
            if marks.iter().any(recent) {
                self.note_flow(&id, "이미 처리한 웹훅이라 시작하지 않음");
                return;
            }
            for (mark, _) in &marks {
                if let Err(e) = journal.set_mark(mark, now) {
                    self.works.warning =
                        Some(Alert::failed(format!("웹훅을 적어 두지 못함. {e:#}")));
                }
            }
        }
        self.enqueue(Fire {
            workflow: id,
            trigger: "웹훅".into(),
            input: hook::digest(&delivery),
            external: true,
            ..Fire::default()
        })
        .ok();
        self.start_flows(cx);
        cx.notify();
    }

    pub(crate) fn note_flow(&self, id: &str, summary: &str) {
        self.runs
            .record_event("workflow", "scheduler", id, summary, "");
    }

    /// 시작하지 않기로 한 이유를 남기고 부른 쪽에도 알린다.
    fn refuse(&mut self, fire: &Fire, reason: &str) -> Result<()> {
        self.note_flow(&fire.workflow, reason);
        self.works.warning = Some(format!("{}: {reason}", fire.workflow).into());
        if let (Some(name), Some(library)) = (&fire.reply, &self.flows.library) {
            let state = serde_json::json!({"state": "refused", "reason": reason});
            library.reply(name, &state).ok();
        }
        Err(anyhow::anyhow!("{}: {reason}", fire.workflow))
    }

    /// 시작할 차례를 기다리게 한다. 받지 않으면 이유를 남기고 돌려준다.
    /// 오늘 저절로 시작할 수 있는 횟수가 남았는지
    pub(crate) fn flow_quota(&self, flow: &Workflow) -> bool {
        let Some(journal) = &self.runs.journal else {
            return true;
        };
        let now = jiff::Timestamp::now().as_second();
        let started = journal.fired_today(&flow.id, now).unwrap_or(flow.per_day);
        let queued = self.flows.queue.iter();
        let queued = queued.filter(|(_, f)| f.workflow == flow.id).count();
        started as usize + queued < flow.per_day as usize
    }

    pub(crate) fn enqueue(&mut self, fire: Fire) -> Result<()> {
        let by_hand = fire.trigger == BY_HAND;
        let Some(flow) = self.flows.list.iter().find(|f| f.id == fire.workflow) else {
            return self.refuse(&fire, "없는 워크플로우");
        };
        if !flow.enabled && !by_hand {
            return self.refuse(&fire, "꺼져 있어 시작하지 않음. 앱에서 켜야 함");
        }
        if fire.depth > MAX_DEPTH {
            return self.refuse(&fire, "워크플로우가 너무 깊이 이어져 시작하지 않음");
        }
        if !by_hand && !self.flow_quota(flow) {
            let why = format!("하루 상한 {}번을 다 써서 시작하지 않음", flow.per_day);
            return self.refuse(&fire, &why);
        }
        let journal = self.runs.journal.as_ref();
        let id = journal.and_then(|j| j.push_fire(&fire).ok());
        self.flows.queue.push_back((id, fire));
        Ok(())
    }

    /// 1초마다 부른다. 바뀐 파일, 때가 된 일정, 스킬의 요청, 끝난 실행을 차례로 살핀다.
    pub fn flow_tick(&mut self, now: &Zoned, cx: &mut Context<Self>) {
        self.ground_tick(cx);
        if self.flows.library.is_none() {
            return;
        }
        self.reload_flows();
        if self.flows.server.is_none() && self.flows.hook_error.is_some() {
            self.listen();
        }
        self.fire_schedules(now);
        self.watch_issues(cx);
        self.watch_pulls(cx);
        self.errand_tick(now, cx);
        self.build_tick(now.timestamp().as_second(), cx);
        self.read_candidates();
        self.sync_bots(cx);
        if let Ok(library) = self.flows.library() {
            let (fires, broken) = library.take_inbox();
            for reason in broken {
                self.works.warning = Some(Alert::failed(reason));
            }
            for fire in fires {
                self.enqueue(fire).ok();
            }
        }
        self.start_flows(cx);
        self.settle_flows(cx);
        self.tell_runs(cx);
        if matches!(self.works.mode, Mode::Flows) {
            self.load_entries();
            cx.notify();
        }
    }

    /// 때가 됐으면 시작했어야 할 시각(초)과 늦었는지. 한 번 알린 때는 다시 알리지 않는다.
    pub(crate) fn due(&self, mark: &str, cron: &str, now: &Zoned) -> Option<(i64, bool)> {
        let journal = self.runs.journal.as_ref()?;
        let second = now.timestamp().as_second();
        // 처음 본 일정은 지금부터 센다. 켜자마자 지난 것을 돌리지 않는다.
        let Ok(Some(last)) = journal.mark(mark) else {
            journal.set_mark(mark, second).ok();
            return None;
        };
        let last = jiff::Timestamp::from_second(last).ok()?;
        let last = last.to_zoned(now.time_zone().clone());
        let next = Cron::parse(cron).ok()?.next(&last).filter(|n| n <= now)?;
        // 적지 못하면 1초마다 되풀이하게 되므로 시작하지 않는다.
        journal.set_mark(mark, second).ok()?;
        let next = next.timestamp().as_second();
        Some((next, second - next > 60))
    }

    fn fire_schedules(&mut self, now: &Zoned) {
        let second = now.timestamp().as_second();
        for (mark, turning) in std::mem::take(&mut self.flows.fresh) {
            if let Some(journal) = &self.runs.journal {
                journal.set_mark(&mark, second).ok();
            }
            if turning {
                self.flows.held.insert(mark, second);
            }
        }
        self.flows.held.retain(|_, at| second - *at < SETTLE);
        let (mut due, mut passed) = (Vec::new(), Vec::new());
        for flow in self.flows.list.iter().filter(|f| f.enabled) {
            for trigger in &flow.triggers {
                let Trigger::Schedule {
                    cron,
                    on: true,
                    late: catch,
                } = trigger
                else {
                    continue;
                };
                let mark = format!("cron:{}:{cron}", flow.id);
                if self.flows.held.contains_key(&mark) {
                    continue;
                }
                let Some((_, late)) = self.due(&mark, cron, now) else {
                    continue;
                };
                if self.works.settings.hold {
                    passed.push((flow.id.clone(), "멈춰 두어 이번 차례를 거름"));
                } else if late && !catch {
                    passed.push((flow.id.clone(), "앱이 꺼져 있던 동안의 차례를 거름"));
                } else {
                    due.push((flow.id.clone(), late));
                }
            }
        }
        for (id, why) in passed {
            self.note_flow(&id, why);
        }
        for (id, late) in due {
            // 앞의 것이 아직 돌면 이번 차례는 거른다. 쌓아 두면 밀린 일이 한꺼번에 돈다.
            let waiting = self.flows.queue.iter().any(|(_, f)| f.workflow == id);
            if waiting || self.flow_busy(&id) {
                self.note_flow(&id, "앞의 실행이 끝나지 않아 이번 차례를 거름");
                continue;
            }
            self.enqueue(Fire {
                workflow: id,
                trigger: if late {
                    "정기 시간(늦게)"
                } else {
                    "정기 시간"
                }
                .into(),
                ..Fire::default()
            })
            .ok();
        }
    }

    /// 끝맺지 않은 실행인지
    pub(crate) fn is_live(&self, id: &str) -> bool {
        self.all_runs().any(|r| r.id == id)
    }

    pub(crate) fn runs_of(&self, id: &str) -> impl Iterator<Item = &Run> {
        let ours = move |r: &&Run| r.origin.as_ref().is_some_and(|o| o.workflow == id);
        self.all_runs().filter(ours)
    }

    /// 올린 PR만 지켜보는 실행은 폴더와 세션을 쓰지 않아 세지 않는다.
    pub(crate) fn open_runs_of(&self, id: &str) -> usize {
        self.runs_of(id).filter(|r| !r.resting()).count()
    }

    /// 사람을 기다리는 실행은 다음 실행을 막지 않는다.
    pub(crate) fn flow_busy(&self, id: &str) -> bool {
        self.runs_of(id).any(|r| r.active() || r.waits_for_room())
    }

    pub(crate) fn start_flows(&mut self, cx: &mut Context<Self>) {
        if self.runs.busy || !self.flows.ready {
            return;
        }
        let hold = self.works.settings.hold;
        let free = |(_, fire): &(Option<i64>, Fire)| {
            let flow = self.flows.list.iter().find(|f| f.id == fire.workflow);
            // 저장소가 아니면 나눌 폴더가 없으므로 앞 작업이 끝나기를 기다린다.
            let taken = flow.is_some_and(|f| {
                worktree::root_of(&f.folder).is_none() && self.busy_in(&f.folder).is_some()
            });
            !taken
                && !self.flow_busy(&fire.workflow)
                && (!hold || fire.pressed || fire.trigger == BY_HAND)
        };
        let Some(at) = self.flows.queue.iter().position(free) else {
            return;
        };
        let Some((id, fire)) = self.flows.queue.remove(at) else {
            return;
        };
        if let (Some(id), Some(journal)) = (id, &self.runs.journal) {
            journal.drop_fire(id).ok();
        }
        if let Err(e) = self.begin_flow(&fire, cx) {
            self.refuse(&fire, &format!("{e:#}")).ok();
            let level = Alert::from_error(&e);
            self.works.warning = Some(level.reword(format!("{}: {e:#}", fire.workflow)));
            if let Some(address) = &fire.back {
                self.handler_failed(address, &format!("{e:#}"), cx);
            }
        }
    }

    fn begin_flow(&mut self, fire: &Fire, cx: &mut Context<Self>) -> Result<()> {
        let flow = self.flows.list.iter().find(|f| f.id == fire.workflow);
        let flow = flow.context("없는 워크플로우")?;
        anyhow::ensure!(
            self.open_runs_of(&flow.id) < OPEN_RUNS,
            "끝맺지 않은 실행이 {OPEN_RUNS}개라 시작하지 않음. ⌘P에서 합치거나 버리세요"
        );
        anyhow::ensure!(
            flow.folder.is_dir(),
            "폴더가 없음: {}",
            flow.folder.display()
        );
        let bots = self.flows.bots.iter();
        let bots: Vec<_> = bots
            .map(|b| (b.clone(), self.flows.memory(&b.id)))
            .collect();
        let plan = flow.plan(
            fire,
            &bots,
            &self.works.rules,
            &self.usable_models(),
            &self.budget_states(),
        )?;
        let number = match &self.runs.journal {
            Some(journal) => journal.next_number(&flow.id)?,
            None => 1,
        };
        let (origin, root) = (flow.origin(fire, number), flow.folder.clone());
        let made = root.clone();
        self.begin_with(
            root,
            fire.issue.is_some(),
            move |id, repo| {
                let mut run = Run::new(id, plan, made, repo);
                run.origin = Some(origin);
                run
            },
            cx,
        );
        Ok(())
    }

    /// 지난 실행의 앞 결과를 쓰고 고른 단계부터 다시 한다.
    fn run_again(&mut self, from: usize, cx: &mut Context<Self>) -> Result<()> {
        let old = self.shown_flow_run().context("고른 실행이 없음")?.clone();
        let origin = old.origin.clone().unwrap_or_default();
        let number = match &self.runs.journal {
            Some(journal) => journal.next_number(&origin.workflow)?,
            None => origin.number + 1,
        };
        let (rules, models, budgets) = (
            self.works.rules.clone(),
            self.usable_models(),
            self.budget_states(),
        );
        self.begin_with(
            old.root.clone(),
            old.issue().is_some(),
            move |id, repo| {
                let mut run = old.again(id, from, repo);
                run.plan.assign(&rules, &models, &budgets);
                run.plan.assign_others(&rules, &models, &budgets);
                run.origin = Some(Origin {
                    number,
                    trigger: BY_HAND.into(),
                    at: jiff::Timestamp::now().as_second(),
                    told: false,
                    reply: None,
                    pull: None,
                    dropped: None,
                    kept: false,
                    ..origin
                });
                run
            },
            cx,
        );
        Ok(())
    }

    /// 저장할 때마다 실행 기록도 남긴다. 작업을 끝맺은 뒤에도 다시 볼 수 있다.
    pub(crate) fn log_flow(&mut self, run: &Run, ended: Option<bool>) {
        let Some(origin) = &run.origin else {
            return;
        };
        let at = ended.map(|_| jiff::Timestamp::now().as_second());
        let mut kept = run.clone();
        if let Some(origin) = &mut kept.origin {
            origin.landed = ended;
        }
        if let Some(journal) = &self.runs.journal
            && let Err(e) = journal.save_flow(&kept, origin.trigger == BY_HAND, at)
        {
            self.works.warning = Some(Alert::failed(format!("실행 기록을 남기지 못함. {e:#}")));
        }
        if let (Some(name), Some(library)) = (&origin.reply, &self.flows.library) {
            let state = workflow::report(run, ended.is_some(), ended == Some(true));
            library.reply(name, &state).ok();
        }
        if self.in_flows() {
            self.load_entries();
        }
    }

    /// 합치거나 버려서 작업이 없어졌다.
    pub(crate) fn flow_ended(&mut self, run: &Run, merged: bool, cx: &mut Context<Self>) {
        let Some(origin) = &run.origin else {
            return;
        };
        // PR을 지켜보는 동안에는 아직 끝나지 않았다.
        self.log_flow(run, (!merged || run.watch.is_none()).then_some(merged));
        if let (false, Some(library)) = (origin.external, &self.flows.library) {
            for (step, part) in run.plan.steps.iter().zip(&run.parts) {
                if let Some(bot) = step.flow.bot.as_ref().filter(|_| part.phase.done())
                    && let Err(e) = library.remember(
                        bot,
                        &part.result,
                        &format!("{} #{}", origin.name, origin.number),
                    )
                {
                    self.works.warning =
                        Some(Alert::failed(format!("봇의 기억을 남기지 못함. {e:#}")));
                }
            }
        }
        // 바꾼 것을 사람이 버렸으면 성공으로 보지 않는다.
        if run.done() && (merged || !run.changed()) {
            let title = format!("{} #{}", origin.name, origin.number);
            let what = match &origin.pull {
                Some(url) => format!("PR을 만듦: {url}"),
                None => "모두 끝남".into(),
            };
            self.tell_person(&run.id, title, what, cx);
            self.follow_flow(run, true);
        }
        let told = origin.told;
        let how = match (run.done(), merged, run.changed()) {
            (true, true, _) if origin.pull.is_some() => "모두 끝나고 바꾼 것을 PR로 올림",
            (true, true, _) => "모두 끝나고 바꾼 것을 합침",
            (true, _, false) => "바꾼 것 없이 모두 끝남",
            _ => DROPPED,
        };
        // 실패를 이미 알린 실행을 치웠을 뿐이면 다시 부르지 않는다.
        if !told || run.done() {
            // 사람이 버렸는데 봇이 다시 시작하면 사람의 결정을 뒤집는다.
            self.handled(run, how, how != DROPPED, cx);
        }
        self.start_flows(cx);
    }

    fn follow_flow(&mut self, run: &Run, passed: bool) {
        let Some(origin) = &run.origin else {
            return;
        };
        let next = workflow::followers(&self.flows.list, &origin.workflow, passed);
        let last = run.parts.iter().rev().find(|p| !p.result.is_empty());
        let state = if passed { "성공" } else { "실패" };
        let fires: Vec<Fire> = next
            .into_iter()
            .map(|flow| Fire {
                workflow: flow.id.clone(),
                trigger: format!("{} #{} {state} 뒤", origin.name, origin.number),
                input: format!(
                    "`{}` 워크플로우의 #{} 실행: {state}\n\n{}",
                    origin.name,
                    origin.number,
                    last.map(|p| p.result.as_str()).unwrap_or_default()
                ),
                external: origin.external,
                depth: origin.depth + 1,
                // 성공했으면 이슈는 그 PR로 끝난다. 실패했으면 다음 워크플로우가 이어받는다.
                issue: origin.issue.clone().filter(|_| !passed),
                ..Fire::default()
            })
            .collect();
        for fire in fires {
            self.enqueue(fire).ok();
        }
    }

    /// 끝난 실행을 정한 대로 끝맺는다. 사람이 볼 것이 남았으면 그대로 둔다.
    fn settle_flows(&mut self, cx: &mut Context<Self>) {
        let failed = |r: &Run| {
            let stuck = !r.halted && !r.active() && !r.waits_for_room();
            // 올린 PR을 고치다 실패한 것은 이슈의 실패가 아니다.
            stuck
                && r.watch.is_none()
                && r.parts.iter().any(|p| matches!(p.phase, Phase::Failed(_)))
        };
        let told: Vec<Run> = self
            .runs
            .runs_mut()
            .filter(|r| failed(r))
            .filter_map(|r| {
                let origin = r.origin.as_mut().filter(|o| !o.told)?;
                origin.told = true;
                Some(r.clone())
            })
            .collect();
        for run in told {
            self.save_run(&run.id);
            self.follow_flow(&run, false);
            self.handled(&run, "실패함", true, cx);
        }
        if self.runs.busy {
            return;
        }
        let end = self.all_runs().find_map(|r| {
            let origin = r.origin.as_ref()?;
            if !r.done() || r.watch.is_some() || self.runs.tried(&r.id) || self.confirming(&r.id) {
                None
            } else if !r.changed() {
                Some((r.id.clone(), End::Discard))
            } else if origin.merge == Merging::App
                && r.clean()
                && let Some(repo) = &r.repo
                && self.busy_in(&repo.top).is_none()
                // 앞에서 합친 것이 통과하기 전에는 더 쌓지 않는다.
                && !self.unsettled(&repo.top)
            {
                Some((r.id.clone(), End::Merge))
            } else {
                None
            }
        });
        if let Some((id, end)) = end {
            self.runs.try_once(&id);
            self.end_run(&id, end, cx);
        }
    }

    fn confirming(&self, id: &str) -> bool {
        matches!(&self.works.mode, Mode::Confirm(Confirm { end: Some((run, _)), .. }) if run == id)
    }

    /// 읽기만 하는 단계가 폴더 안을 들여다보는 명령인지
    pub(crate) fn may_look(&self, place: &Place, ask: &Ask, cwd: &std::path::Path) -> bool {
        self.run_of(place)
            .is_some_and(|r| r.origin.is_some() && ask.only_reads(cwd))
    }

    /// 설정한 범위 안의 요청이면 사람 대신 허락한다.
    pub(crate) fn may_allow(&self, place: &Place, ask: &Ask, cwd: &std::path::Path) -> bool {
        // 격리하지 않은 폴더의 수정은 되돌릴 수 없으므로 사람이 정한다.
        let Some(run) = self.run_of(place).filter(|r| r.repo.is_some()) else {
            return false;
        };
        let Some(origin) = &run.origin else {
            return false;
        };
        let check = || {
            let step = run.parts.iter().position(|p| p.seat == Some(place.seat))?;
            run.plan.steps[step].check.as_deref()
        };
        ask.harmless(origin.auto, cwd)
            || origin.auto != jihwi_core::run::Auto::Ask
                && check().is_some_and(|c| ask.is_check(c, cwd))
    }

    // 여기부터 화면의 조작

    pub(crate) fn can_open_flows(&self) -> bool {
        (!self.in_flows() && self.on_page()
            || matches!(self.works.mode, Mode::Browse | Mode::Run | Mode::Runs))
            && !self.runs.editing_check()
            && self.flows.library.is_some()
    }

    pub(crate) fn in_flows(&self) -> bool {
        matches!(self.works.mode, Mode::Flows)
    }

    pub(crate) fn open_flows(
        &mut self,
        _: &OpenFlows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_flows() || !self.leave_page(window, cx) {
            return;
        }
        self.detail = Detail::Closed;
        self.works.mode = Mode::Flows;
        self.flows.want = if self.flows.bare() {
            Want::first_step()
        } else {
            Want::Edit
        };
        self.flows.way = Way::default();
        self.reload_flows();
        self.load_entries();
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn load_entries(&mut self) {
        let shown = self.flows.entries.get(self.flows.entry);
        let shown = shown.map(|e| e.id.clone());
        let flow = self.flows.flow().map(|f| f.id.clone());
        let found = match (&self.runs.journal, flow) {
            (Some(journal), Some(id)) => journal.flow_entries(&id, SHOWN).unwrap_or_default(),
            _ => Vec::new(),
        };
        self.load_versions();
        let same = shown.and_then(|id| found.iter().position(|e| e.id == id));
        self.flows.entries = found;
        self.show_entry(same.unwrap_or(0));
    }

    fn load_versions(&mut self) {
        let shown = self.flows.flow().map(|f| (f.id.clone(), f.version));
        // 1초마다 부르므로 바뀐 때만 읽는다.
        if shown == self.flows.kept_of {
            return;
        }
        let id = shown.clone().map(|(id, _)| id);
        self.flows.kept_of = shown;
        let library = self.flows.library.as_ref();
        self.flows.kept = id
            .and_then(|id| Some(library?.versions(&id)))
            .unwrap_or_default();
    }

    fn show_entry(&mut self, at: usize) {
        self.flows.entry = at;
        let id = self.flows.entries.get(at).map(|e| e.id.clone());
        let same = self.flows.past.as_ref().map(|r| &r.id) == id.as_ref();
        if same && id.is_some() {
            return;
        }
        let journal = self.runs.journal.as_ref();
        self.flows.past = id.and_then(|id| journal?.flow_run(&id).ok().flatten());
    }

    /// 가운데에서 고를 수 있는 것을 위에서 아래로
    pub(crate) fn spots(&self) -> Vec<Spot> {
        if self.flows.history {
            let steps = self.shown_flow_run().map_or(0, |r| r.parts.len());
            return (0..steps).map(Spot::Node).collect();
        }
        let Some(flow) = self.flows.flow() else {
            return Vec::new();
        };
        let mut spots = vec![Spot::Name];
        spots.extend((0..flow.triggers.len()).map(Spot::Trigger));
        spots.extend([Spot::Add, Spot::Auto, Spot::Merge]);
        // 봇에는 저장한 것만 이을 수 있다.
        if self.flows.proposal.is_none() {
            spots.push(Spot::Bots);
        }
        spots.extend((0..flow.steps.len()).map(Spot::Node));
        spots
    }

    pub(crate) fn spot(&self) -> Option<Spot> {
        self.spots().get(self.flows.spot?).copied()
    }

    pub(crate) fn step_flows(&mut self, down: isize, right: isize, cx: &mut Context<Self>) {
        if self.flows.turn_choice(down, false) {
            cx.notify();
            return;
        }
        if self.field_in_flow() {
            return;
        }
        if self.flows.field.is_some() {
            if right < 0 {
                self.flows.field = None;
            }
            self.step_fields(down);
            cx.notify();
            return;
        }
        if right > 0 && self.flows.linking.is_none() && self.picked_step().is_some() {
            self.flows.field = Some(0);
        } else if right < 0 && self.flows.linking.is_none() {
            self.flows.spot = None;
        } else if right > 0 && self.flows.spot.is_none() {
            let spots = self.spots();
            // 처음에는 단계를 고른다. 설정과 발동은 위로 올라가면 있다.
            let first = spots.iter().position(|s| matches!(s, Spot::Node(_)));
            self.flows.spot = (!spots.is_empty()).then(|| first.unwrap_or(0));
        } else if let Some(at) = self.flows.spot {
            let last = self.spots().len().saturating_sub(1);
            self.flows.spot = Some(at.saturating_add_signed(down).min(last));
        } else if self.flows.history {
            let last = self.flows.entries.len().saturating_sub(1);
            let at = self.flows.entry.saturating_add_signed(down).min(last);
            self.show_entry(at);
        } else if self.flows.proposal.is_none() {
            let last = self.flows.items().len().saturating_sub(1);
            self.flows.side = self.flows.side.saturating_add_signed(down).min(last);
            self.load_entries();
        }
        self.reveal_spot();
        cx.notify();
    }

    /// 목록이나 그래프에서 누른 것을 고른다.
    pub(crate) fn pick_item(&mut self, at: usize, window: &Window, cx: &mut Context<Self>) {
        if self.flows.proposal.is_some()
            || self.flows.thinking.is_some()
            || !self.keep_flow_field(window, cx)
        {
            return;
        }
        self.stop_editing();
        self.flows.spot = None;
        if self.flows.history {
            self.show_entry(at);
        } else {
            self.flows.side = at;
            self.load_entries();
        }
        cx.notify();
    }

    pub(crate) fn stop_editing(&mut self) {
        self.flows.field = None;
        self.flows.linking = None;
        if matches!(
            self.flows.want,
            Want::Field(_)
                | Want::Name
                | Want::Secret
                | Want::Label
                | Want::Step { .. }
                | Want::New
        ) {
            self.flows.want = Want::Edit;
        }
    }

    pub(crate) fn pick_spot(&mut self, spot: Spot, window: &Window, cx: &mut Context<Self>) {
        if self.flows.bare() || !self.keep_flow_field(window, cx) {
            return;
        }
        // 이을 곳을 고르는 중이면 누른 단계에 잇는다.
        let linking = self.flows.linking.is_some() && matches!(spot, Spot::Node(_));
        if !linking {
            self.stop_editing();
        }
        self.flows.spot = self.spots().iter().position(|s| *s == spot);
        if linking && let Err(e) = self.finish_link() {
            self.works.warning = Some(Alert::failed(format!("{e:#}")));
        }
        cx.notify();
    }

    pub(crate) fn turn_history(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.flows.turn_choice(1, true) {
            cx.notify();
            return;
        }
        let writes = matches!(self.flows.want, Want::Field(_) | Want::Name);
        if writes && !self.keep_flow_field(window, cx) {
            return;
        }
        if self.flows.want != Want::Edit || self.flows.flow().is_none() {
            return;
        }
        self.stop_editing();
        if self.flows.proposal.is_some() {
            return;
        }
        self.flows.history = !self.flows.history;
        self.flows.spot = None;
        self.load_entries();
        self.clear_input(window, cx);
        cx.notify();
    }

    /// `esc`. 남은 것이 없으면 false를 돌려 화면을 닫게 한다.
    pub(crate) fn leave_flows(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.in_flows() {
            return false;
        }
        let typed = !self.input_query().is_empty();
        self.clear_input(window, cx);
        cx.notify();
        // 고치던 칸에는 원래 글이 들어 있으므로 한 번에 그만둔다.
        if typed && !matches!(self.flows.want, Want::Field(_) | Want::Name) {
            return true;
        }
        if self.flows.thinking.is_some() {
            self.stop_drafting();
        } else if self.flows.bare() {
            // 첫 단계를 더하기 전에는 이름을 다시 짓는다.
            self.flows.proposal = None;
            self.flows.want = Want::New;
        } else if self.flows.want != Want::Edit {
            self.flows.want = Want::Edit;
        } else if self.flows.linking.take().is_some() || self.flows.field.take().is_some() {
            // 그래프로 돌아갔다.
        } else if self.flows.spot.take().is_some() {
            // 목록으로 돌아갔다.
        } else if self.flows.proposal.take().is_some() {
            self.flows.offered = None;
        } else if self.flows.history {
            self.flows.history = false;
        } else {
            return false;
        }
        true
    }

    pub(crate) fn stop_drafting(&mut self) {
        if let Some(thinking) = self.flows.thinking.take() {
            thinking.stop.store(true, Ordering::Release);
        }
    }

    pub(crate) fn submit_flows(&mut self, text: &str, window: &Window, cx: &mut Context<Self>) {
        let result = self.enter_flows(text, cx);
        match result {
            Ok(()) => {
                self.clear_input(window, cx);
                self.fill_field(window, cx);
            }
            Err(e) => self.works.warning = Some(Alert::from_error(&e)),
        }
        cx.notify();
    }

    /// 실패하면 적은 글을 남겨 고칠 수 있게 한다.
    fn enter_flows(&mut self, text: &str, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(
            self.flows.thinking.is_none(),
            "모델이 그리는 중. esc로 멈출 수 있음"
        );
        match self.flows.want {
            _ if self.flows.making() => self.make_flow(text, cx)?,
            Want::New => {}
            Want::Input => {
                let id = self.flows.flow_id()?;
                anyhow::ensure!(!self.flow_busy(&id), "앞의 실행이 아직 도는 중");
                self.flows.want = Want::Edit;
                self.enqueue(Fire {
                    workflow: id,
                    trigger: BY_HAND.into(),
                    input: text.into(),
                    ..Fire::default()
                })
                .ok();
                self.show_newest();
                if !self.flows.ready {
                    self.works.warning = Some(Alert::info("모델 목록을 읽는 중. 읽으면 바로 시작"));
                }
                self.start_flows(cx);
            }
            Want::Secret if text.is_empty() => {}
            Want::Secret => {
                let id = self.flows.flow_id()?;
                self.flows.library()?.set_secret(&id, text.into())?;
                self.flows.want = Want::Edit;
                self.listen();
                self.works.warning = Some(Alert::info("비밀값을 저장함"));
            }
            Want::Name => self.write_flow_name(text)?,
            Want::Label => self.write_label(text)?,
            Want::Again(part) => {
                self.flows.want = Want::Edit;
                self.run_again(part, cx)?;
                self.show_newest();
            }
            Want::Step { .. } if text.is_empty() => {}
            Want::Step { root, kind } => self.add_step(kind, text, root)?,
            Want::Field(field) => self.write_field(field, text)?,
            Want::Edit if self.flows.linking.is_some() => {
                anyhow::ensure!(
                    text.is_empty(),
                    "먼저 이을 단계를 고르거나 esc로 그만두세요"
                );
                self.finish_link()?;
            }
            Want::Edit if self.picked_field().is_some() => {
                if let Some(field) = self.picked_field() {
                    self.enter_field(field, text)?;
                }
            }
            Want::Edit if self.picked_step().is_some() && text.is_empty() => {
                self.flows.field = Some(0);
            }
            Want::Edit if self.flows.proposal.is_some() && text.is_empty() => {
                self.keep_proposal()?
            }
            Want::Edit if self.flows.history => {
                anyhow::ensure!(text.is_empty(), "고치려면 tab으로 흐름 화면에서 적으세요");
                self.enter_history(cx)?;
            }
            Want::Edit if text.is_empty() => self.enter_spot(cx)?,
            Want::Edit => {
                if let Some(words) = text.strip_prefix('+') {
                    self.add_trigger(words)?;
                } else {
                    let new = self.flows.flow().is_none();
                    self.draft_flow(text, new, cx)?;
                }
            }
        }
        Ok(())
    }

    /// 새로 시작한 실행이 기록의 맨 위에 보이게 한다.
    fn show_newest(&mut self) {
        self.flows.history = true;
        self.flows.spot = None;
        self.flows.entries.clear();
        self.flows.entry = 0;
    }

    fn enter_history(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let run = self.shown_flow_run().context("아직 실행한 적이 없음")?;
        let id = run.id.clone();
        let live = self.is_live(&id);
        let part = match self.spot() {
            Some(Spot::Node(part)) => Some(part),
            _ => None,
        };
        if live {
            self.runs.look_at(&id, part.map_or(0, |p| p + 1));
            self.works.mode = Mode::Run;
            cx.notify();
        } else if let Some(part) = part {
            self.flows.want = Want::Again(part);
        }
        Ok(())
    }

    fn enter_spot(&mut self, cx: &mut Context<Self>) -> Result<()> {
        if let Some(Item::Offer(at)) = self.flows.item() {
            self.open_offer(at);
            return Ok(());
        }
        match self.spot() {
            Some(Spot::Auto) => self.change_flow(|f| f.auto = f.auto.next()),
            Some(Spot::Merge) => self.change_flow(|f| f.merge = f.merge.next()),
            Some(Spot::Trigger(i)) => {
                let flow = self.flows.flow().context("고른 워크플로우가 없음")?;
                match &flow.triggers[i] {
                    Trigger::Webhook { auth, .. } => self.copy_hook(*auth, cx),
                    _ => self.change_flow(|f| f.triggers[i].flip()),
                }
            }
            Some(Spot::Bots) => {
                let flow = self.flows.flow().map(|f| f.id.clone()).unwrap_or_default();
                match &self.flows.bots[..] {
                    [] => anyhow::bail!("봇이 없음. 봇 화면(⌘⇧B)에서 먼저 만드세요"),
                    [bot] => {
                        let bot = bot.id.clone();
                        self.turn_handler(&bot, &flow, cx);
                    }
                    _ => anyhow::bail!("오른쪽에서 봇을 누르거나, 봇 화면(⌘⇧B)에서 고르세요"),
                }
                Ok(())
            }
            Some(Spot::Name) => {
                self.flows.want = Want::Name;
                Ok(())
            }
            Some(Spot::Add) => {
                self.add_start(Start::Clock, cx);
                Ok(())
            }
            Some(Spot::Node(_)) | None => {
                if self.flows.flow().is_some() {
                    self.flows.want = Want::Input;
                }
                Ok(())
            }
        }
    }

    /// 켜 두면 저절로 돌 수 있으므로 사람 없이 밖으로 내보내는 것은 켜지 못하게 한다.
    /// 사람이 직접 시작하는 것과 전부터 그렇던 것은 막지 않는다.
    fn may_run_alone(&self, flow: &Workflow, before: Option<&Workflow>) -> Result<()> {
        let before = before.filter(|b| b.enabled);
        if !flow.enabled || before.is_some_and(|b| b.steps == flow.steps) {
            return Ok(());
        }
        if !flow.steps.iter().any(|s| sends_out(s).is_some()) {
            return Ok(());
        }
        let made = self.rehearsed(flow);
        let made = made.map_err(|e| anyhow::anyhow!("미리 돌려 보지 못해 켤 수 없음. {e}"))?;
        let was = |b| self.rehearsed(b).is_ok_and(|r| r.unapproved.is_some());
        if let Some((at, word)) = made.unapproved
            && !before.is_some_and(was)
        {
            anyhow::bail!(
                "`{}` 단계가 사람의 승인 없이 밖으로 내보냄(`{word}`). 앞에 사람 승인 단계를 두면 켤 수 있습니다",
                flow.steps[at].title
            );
        }
        Ok(())
    }

    /// 버전은 저장한 것의 단계가 바뀔 때만 올린다.
    pub(crate) fn change_flow(&mut self, change: impl FnOnce(&mut Workflow)) -> Result<()> {
        if let Some(proposal) = &mut self.flows.proposal {
            let before = proposal.flow.clone();
            change(&mut proposal.flow);
            let after = proposal.flow.clone();
            self.flows.remember(before, after);
            return Ok(());
        }
        let mut flow = self.flows.flow().context("고른 워크플로우가 없음")?.clone();
        let before = flow.clone();
        change(&mut flow);
        flow.version += u32::from(flow.steps != before.steps);
        self.may_run_alone(&flow, Some(&before))?;
        self.flows.library()?.save(&flow)?;
        self.flows.remember(before, flow);
        self.reload_flows();
        self.load_versions();
        self.listen();
        Ok(())
    }

    /// 모델과 명령을 부르지 않고 미리 돌려 본 결과. 화면을 그릴 때마다 부르므로 한 번 본 것은 둔다.
    pub(crate) fn rehearsed(&self, flow: &Workflow) -> Result<Rehearsal, String> {
        let models = self.usable_models();
        let mut kept = self.flows.rehearsed.borrow_mut();
        if let Some((old, count, made)) = &*kept
            && old == flow
            && *count == models.len()
        {
            return made.clone();
        }
        let bots = self.flows.bots.iter();
        let bots: Vec<_> = bots.map(|b| (b.clone(), String::new())).collect();
        let fire = Fire {
            workflow: flow.id.clone(),
            ..Fire::default()
        };
        let made = flow
            .plan(
                &fire,
                &bots,
                &self.works.rules,
                &models,
                &self.budget_states(),
            )
            .and_then(|plan| rehearse(flow, &plan))
            .map_err(|e| format!("{e:#}"));
        *kept = Some((flow.clone(), models.len(), made.clone()));
        made
    }

    /// 단계만 앞 버전으로 되돌린다. 되돌린 것도 새 버전이 된다.
    pub(crate) fn restore_flow(&mut self, version: u32, cx: &mut Context<Self>) {
        let old = self.flows.kept.iter().find(|f| f.version == version);
        let Some(steps) = old.map(|f| f.steps.clone()) else {
            return;
        };
        let restored = self.change_flow(|f| f.steps = steps);
        self.works.warning = Some(match restored {
            Ok(()) => Alert::info(format!("v{version}의 단계로 되돌림. ⌘Z로 취소할 수 있음")),
            Err(e) => Alert::failed(format!("되돌리지 못함. {e:#}")),
        });
        self.load_entries();
        cx.notify();
    }

    fn add_trigger(&mut self, words: &str) -> Result<()> {
        let trigger = Trigger::from_words(words).context(
            "발동은 `+매일 9:00`, `+매주 월 9:00`, `+30분마다`, `+웹훅`, `+웹훅 sentry`, `+이슈 jihwi`, `+<ID> 성공하면`처럼 적으세요",
        )?;
        if let Trigger::After { workflow, .. } = &trigger {
            let known = self.flows.list.iter().any(|f| f.id == *workflow);
            anyhow::ensure!(known, "없는 워크플로우: {workflow}");
        }
        self.change_flow(|f| f.triggers.push(trigger))?;
        let at = self
            .spots()
            .iter()
            .rposition(|s| matches!(s, Spot::Trigger(_)));
        self.flows.spot = at;
        Ok(())
    }

    fn copy_hook(&mut self, auth: Auth, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(
            self.flows.proposal.is_none(),
            "먼저 저장해야 웹훅 주소를 쓸 수 있음"
        );
        let id = self.flows.flow_id()?;
        let library = self.flows.library()?;
        let mut secret = library.secrets().remove(&id);
        if secret.is_none() {
            if auth != Auth::Token {
                self.flows.want = Want::Secret;
                return Ok(());
            }
            let token = hook::new_token()?;
            library.set_secret(&id, token.clone())?;
            secret = Some(token);
            self.listen();
        }
        let url = self.flows.url(&id);
        let text = match (auth, secret) {
            (Auth::Token, Some(token)) => format!(
                "curl -X POST {url} -H 'Authorization: Bearer {token}' -H 'Content-Type: application/json' -d '{{\"message\":\"시험\"}}'"
            ),
            _ => url,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.works.warning = Some(Alert::info(match auth {
            Auth::Token => "토큰이 든 호출 예시를 복사함",
            _ => "주소를 복사함. 밖에서 받으려면 이 주소로 터널을 여세요",
        }));
        Ok(())
    }

    /// 새 워크플로우가 일할 폴더. 최근에 쓴 곳을 먼저 본다.
    pub(crate) fn flow_folder(&self) -> PathBuf {
        let node = self.selected_node().and_then(|n| n.cwd.clone());
        let recent = self.works.settings.recent_folders.first().cloned();
        let folder = node.or(recent).map(PathBuf::from).filter(|p| p.is_dir());
        folder.or_else(std::env::home_dir).unwrap_or_default()
    }

    pub(crate) fn draft_flow(
        &mut self,
        text: &str,
        new: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let need = Need {
            duty: Duty::T2Judge,
            topics: Default::default(),
            avoid: Default::default(),
        };
        let choice = self
            .choose_by_rule(&need)
            .context("설계를 맡길 모델이 없음")?;
        let now = self.flows.flow().filter(|_| !new).cloned();
        let step = self.picked_step().filter(|_| !new).zip(now.as_ref());
        let asked = text.to_owned();
        let text = match step.map(|(at, f)| &f.steps[at]) {
            Some(node) => format!("{text}\n\n(고른 단계: `{}` {})", node.key, node.title),
            None => asked.clone(),
        };
        let request = Request {
            task: text,
            cwd: now
                .as_ref()
                .map_or_else(|| self.flow_folder(), |f| f.folder.clone()),
            provider: choice.provider,
            effort: choice.efforts.get(choice.default_effort()).cloned(),
            model: choice.model,
        };
        let label = [
            Some(request.provider.name()),
            Some(short_model(&request.model)),
            request.effort.as_deref(),
        ];
        let label = label.into_iter().flatten().collect::<Vec<_>>().join(" ");
        let stop = self.start_thinking(asked, label, now.is_none(), cx);
        self.flows.want = Want::Edit;
        let (draft, rules) = (self.flows.draft.clone(), self.works.rules.clone());
        let (flows, bots) = (self.flows.list.clone(), self.flows.bots.clone());
        let flag = stop.clone();
        let (tell, mut told) = mpsc::unbounded::<String>();
        let ours = stop.clone();
        cx.spawn(async move |this, cx| {
            while let Some(news) = told.next().await {
                let heard = this.update(cx, |this, cx| this.hear_news(&ours, news, cx));
                if heard.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let work = move || {
                let tell = |news| {
                    tell.unbounded_send(news).ok();
                };
                draft(&request, now.as_ref(), &flows, &bots, &rules, &flag, &tell)
            };
            let made = cx.background_spawn(async move { work() }).await;
            this.update(cx, |this, cx| {
                // 멈췄거나 그사이 다른 것을 시켰으면 버린다.
                let ours = this.flows.thinking.as_ref();
                if !ours.is_some_and(|t| Arc::ptr_eq(&t.stop, &stop)) {
                    return;
                }
                this.flows.thinking = None;
                match made {
                    Ok(made) => {
                        let body = "↩로 확인하고 저장해야 쓸 수 있습니다.".to_owned();
                        let title = format!("워크플로우를 그림: {}", made.flow.name);
                        this.tell_person("flow-draft", title, body, cx);
                        this.flows.proposal = Some(made);
                        this.flows.history = false;
                        this.lose_place();
                        this.flows.spot = None;
                    }
                    Err(e) => {
                        let title = "워크플로우를 그리지 못함".to_owned();
                        this.tell_person("flow-draft", title, format!("{e:#}"), cx);
                        this.works.warning = Some(Alert::failed(format!("그리지 못함. {e:#}")));
                    }
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        Ok(())
    }

    /// 모델이 그리기 시작했다고 화면에 보인다. 돌려준 깃발을 세우면 멈춘다.
    pub fn start_thinking(
        &mut self,
        task: String,
        model: String,
        new: bool,
        cx: &mut Context<Self>,
    ) -> Arc<AtomicBool> {
        let stop = Arc::new(AtomicBool::new(false));
        self.flows.thinking = Some(Thinking {
            stop: stop.clone(),
            new,
            task,
            model,
            began: cx.background_executor().now(),
            news: Vec::new(),
        });
        cx.notify();
        stop
    }

    /// 같은 일이 이어지면 줄을 늘리지 않는다.
    pub fn hear_news(&mut self, stop: &Arc<AtomicBool>, news: String, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let ours = self.flows.thinking.as_mut();
        let Some(thinking) = ours.filter(|t| Arc::ptr_eq(&t.stop, stop)) else {
            return;
        };
        match thinking.news.last_mut() {
            Some((at, last)) if *last == news => *at = now,
            _ => thinking.news.push((now, news)),
        }
        if thinking.news.len() > MAX_NEWS {
            thinking.news.remove(0);
        }
        cx.notify();
    }

    pub(crate) fn keep_proposal(&mut self) -> Result<()> {
        let Some(made) = &self.flows.proposal else {
            return Ok(());
        };
        let library = self.flows.library()?;
        let now = self.flows.list.iter().find(|f| f.id == made.flow.id);
        anyhow::ensure!(
            now.is_none_or(|f| f.version < made.flow.version),
            "그사이 워크플로우가 바뀜. 제안을 버리고 다시 고쳐야 함"
        );
        made.flow.check()?;
        self.may_run_alone(&made.flow, now)?;
        for bot in &made.bots {
            library.save_bot(bot)?;
        }
        library.save(&made.flow)?;
        if let Some(name) = &self.flows.offered {
            library.drop_proposal(name)?;
        }
        let id = made.flow.id.clone();
        self.flows.offered = None;
        self.flows.proposal = None;
        self.flows.spot = None;
        self.reload_flows();
        self.flows.select_flow(&id);
        self.load_entries();
        self.works.warning = Some(Alert::info("저장함"));
        Ok(())
    }

    /// `⌘T`. 발동을 골랐으면 그 발동만, 아니면 워크플로우 전체를 켜고 끈다.
    pub(crate) fn turn_flow(&mut self, cx: &mut Context<Self>) {
        let spot = self.spot();
        let changed = self.change_flow(|f| match spot {
            Some(Spot::Trigger(i)) => f.triggers[i].flip(),
            _ => f.enabled = !f.enabled,
        });
        if let Err(e) = changed {
            self.works.warning = Some(Alert::failed(format!("{e:#}")));
        }
        cx.notify();
    }

    pub(crate) fn new_flow(&mut self, window: &Window, cx: &mut Context<Self>) {
        // 가운데에서 무엇을 골랐으면 그 워크플로우에 단계를 더한다.
        if self.flows.spot.is_some() && self.flows.flow().is_some() && !self.flows.history {
            self.start_step(self.picked_step().is_none(), window, cx);
            return;
        }
        if self.flows.proposal.is_some() || self.flows.thinking.is_some() {
            return;
        }
        if !self.free_field(window, cx) {
            return;
        }
        self.stop_editing();
        self.flows.want = Want::New;
        self.flows.way = Way::default();
        self.flows.history = false;
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn can_export_skill(&self) -> bool {
        self.in_flows() && self.flows.proposal.is_none() && self.flows.flow().is_some()
    }

    /// 사용자의 Claude Code가 이 워크플로우를 부를 수 있게 스킬을 만든다.
    pub(crate) fn export_skill(&mut self, _: &Skill, _: &mut Window, cx: &mut Context<Self>) {
        if !self.can_export_skill() {
            return;
        }
        let Some(flow) = self.flows.flow() else {
            return;
        };
        let home = std::env::home_dir().unwrap_or_default();
        let folder = home
            .join(".claude/skills")
            .join(format!("jihwi-{}", flow.id));
        let file = folder.join("SKILL.md");
        let written = std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::write(&file, flow.skill()))
            .map(|()| format!("스킬을 만듦: {}", shorten(&file.display().to_string())));
        self.works.warning = Some(match written {
            Ok(done) => Alert::info(done),
            Err(e) => Alert::failed(format!("스킬을 만들지 못함. {e}")),
        });
        cx.notify();
    }

    /// 정의 파일을 사용자의 편집기로 연다. 저장하면 앱이 다시 읽는다.
    pub(crate) fn edit_flow_file(&mut self, cx: &mut Context<Self>) {
        let (Some(library), Some(flow), None) =
            (&self.flows.library, self.flows.flow(), &self.flows.proposal)
        else {
            return;
        };
        let file = library.file(&flow.id);
        let opened = std::process::Command::new("/usr/bin/open")
            .arg("-t")
            .arg(&file)
            .spawn();
        match opened {
            Ok(mut child) => {
                cx.background_spawn(async move { child.wait().ok() })
                    .detach();
            }
            Err(e) => self.works.warning = Some(Alert::failed(format!("파일을 열지 못함. {e}"))),
        }
        cx.notify();
    }

    pub(crate) fn delete_in_flows(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Err(e) = self.remove_spot(window, cx) {
            self.works.warning = Some(Alert::failed(format!("{e:#}")));
        }
        cx.notify();
    }

    fn remove_spot(&mut self, window: &Window, cx: &mut Context<Self>) -> Result<()> {
        if self.flows.history {
            let entry = self.flows.entries.get(self.flows.entry);
            let id = entry.context("지울 기록이 없음")?.id.clone();
            let live = self.is_live(&id);
            anyhow::ensure!(!live, "끝맺지 않은 실행. ↩로 열어 합치거나 버리세요");
            if let Some(journal) = &self.runs.journal {
                journal.forget_flow_run(&id)?;
            }
            self.load_entries();
            return Ok(());
        }
        if self.flows.spot.is_none() && self.drop_offer()? {
            return Ok(());
        }
        match self.spot() {
            Some(Spot::Trigger(i)) => {
                self.change_flow(|f| {
                    f.triggers.remove(i);
                })?;
                self.lose_place();
                return Ok(());
            }
            Some(Spot::Node(i)) => {
                self.edit_steps(|f| f.remove(i))?;
                // 칸을 보던 중이었으면 이어서 볼 수 있게 자리는 둔다.
                let field = self.flows.field.filter(|_| self.flows.want == Want::Edit);
                self.lose_place();
                self.flows.field = field;
                return Ok(());
            }
            _ => {}
        }
        if self.flows.proposal.is_some() {
            return Ok(());
        }
        let flow = self.flows.flow().context("고른 것이 없음")?;
        anyhow::ensure!(
            self.runs_of(&flow.id).next().is_none(),
            "끝맺지 않은 실행이 있음. 먼저 합치거나 버리세요"
        );
        let title = format!("워크플로우 지우기: {}", flow.name);
        let detail = vec![
            "정의 파일, 실행 기록, 웹훅 비밀값을 지웁니다.".to_owned(),
            "되돌릴 수 없습니다.".to_owned(),
        ];
        let gone = Gone::Flow(flow.id.clone());
        self.works.mode = Mode::Confirm(Confirm {
            title,
            detail,
            word: Some("삭제"),
            act: Some(Act::Remove(gone)),
            ..Confirm::default()
        });
        self.clear_input(window, cx);
        Ok(())
    }

    pub(crate) fn remove_gone(&mut self, gone: &Gone, cx: &mut Context<Self>) {
        if let Gone::Tree(folder) = gone {
            return self.discard_tree(folder, cx);
        }
        let removed = self.flows.library().and_then(|library| match gone {
            Gone::Flow(id) => {
                library.remove(id)?;
                self.runs
                    .journal
                    .as_ref()
                    .map_or(Ok(()), |j| j.forget_flow(id))
            }
            Gone::Bot(id) => library.remove_bot(id),
            Gone::Tree(_) => Ok(()),
        });
        match (gone, &removed) {
            (Gone::Bot(id), Ok(())) => self.dismiss_bot(id),
            // ID는 다시 쓰일 수 있다. 연결을 두면 새 워크플로우에 저절로 이어진다.
            (Gone::Flow(id), Ok(())) => self.unlink_flow(id),
            _ => {}
        }
        self.works.mode = self.asked_from();
        self.flows.spot = None;
        self.works.warning = Some(match removed {
            Ok(()) => Alert::info("지움"),
            Err(e) => Alert::failed(format!("지우지 못함. {e:#}")),
        });
        self.reload_flows();
        self.flows.select(|_, _| false);
        self.load_entries();
    }

    /// 기록에서 고른 단계가 사람을 기다리는지
    pub(crate) fn flow_doubt(&self) -> Option<(String, usize)> {
        let Some(Spot::Node(part)) = self.spot().filter(|_| self.in_flows()) else {
            return None;
        };
        let run = self.shown_flow_run().filter(|_| self.flows.history)?;
        let waits = matches!(run.parts.get(part)?.phase, Phase::Doubtful(_));
        let live = self.is_live(&run.id);
        (waits && live).then(|| (run.id.clone(), part))
    }

    pub(crate) fn settle_flow_step(&mut self, accept: bool, cx: &mut Context<Self>) {
        if let Some((id, part)) = self.flow_doubt() {
            self.runs.look_at(&id, part + 1);
            self.settle_step(accept, cx);
        }
    }

    pub(crate) fn flow_running(&self) -> bool {
        self.in_flows()
            && self.flows.history
            && self
                .shown_flow_run()
                .is_some_and(|r| !r.halted && !r.done() && self.is_live(&r.id))
    }

    pub(crate) fn halt_flow(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.shown_flow_run().map(|r| r.id.clone()) {
            self.runs.look_at(&id, 0);
            self.halt_run(cx);
        }
    }

    pub(crate) fn flows_placeholder(&self) -> String {
        if self.flows.thinking.is_some() {
            return "모델이 그리는 동안에는 적을 수 없음".into();
        }
        match self.flows.want {
            _ if self.flows.making() => self.flows.way.placeholder().into(),
            Want::New => String::new(),
            Want::Input => match self.flows.flow().map(|f| f.input.trim()) {
                Some(input) if !input.is_empty() => format!("{input}. 비워도 ↩로 시작"),
                _ => "시작할 때 넘길 글. 비워도 ↩로 시작".into(),
            },
            Want::Step { kind, .. } => kind_placeholder(kind).into(),
            Want::Field(field) => field.name(self.picked_kind()).into(),
            Want::Edit if self.flows.linking.is_some() => {
                "다음에 할 단계를 고르세요. 이미 이었으면 끊습니다".into()
            }
            Want::Edit if self.picked_field().is_some() => match self.picked_field() {
                Some(field) if !field.typed() => "누를 때마다 다음 값으로 바뀝니다".into(),
                _ => "고른 줄을 그 자리에서 고칩니다".into(),
            },
            Want::Edit if self.flows.offer_closed() => {
                "밖에서 온 제안입니다. 그래프로 보고 저장하세요".into()
            }
            Want::Edit if self.picked_step().is_some() => {
                "말로 적으면 모델이 이 단계를 고칩니다".into()
            }
            Want::Secret => "보내는 서비스의 비밀값. Sentry는 Client Secret".into(),
            Want::Label => "예: jihwi".into(),
            Want::Name => "워크플로우의 이름".into(),
            Want::Again(part) => {
                let run = self.shown_flow_run();
                let title = run.and_then(|r| Some(r.plan.steps.get(part)?.title.clone()));
                format!(
                    "{}부터 다시 합니다. 앞 결과는 그대로 씁니다",
                    title.unwrap_or_default()
                )
            }
            Want::Edit if self.flows.proposal.is_some() => {
                "아직 저장하지 않았습니다. 더 고칠 것을 적어도 됩니다".into()
            }
            Want::Edit if self.flows.history => "지난 실행을 골라 보세요".into(),
            Want::Edit => "고칠 것을 말로 적으면 모델이 고칩니다".into(),
        }
    }

    /// 입력줄 앞에 붙여 지금 적는 글의 쓰임을 알린다.
    pub(crate) fn flows_badge(&self) -> &'static str {
        match self.flows.want {
            _ if self.flows.making() => "새 워크플로우",
            Want::New => "새 워크플로우",
            Want::Input => "시작할 글",
            Want::Secret => "비밀값",
            Want::Label => "이슈 라벨",
            Want::Name => "이름",
            Want::Again(_) => "다시 하기",
            Want::Step { .. } => "새 단계",
            Want::Field(_) => "단계 수정",
            Want::Edit if self.flows.history => "실행 기록",
            Want::Edit => "워크플로우 수정",
        }
    }

    fn picked_kind(&self) -> Kind {
        let node = self.picked_step().zip(self.flows.flow());
        node.map_or(Kind::Agent, |(at, f)| f.steps[at].kind)
    }

    /// 여러 줄을 적을 수 있는지
    pub(crate) fn flows_take_lines(&self) -> bool {
        let long = |f: Field| f.typed() && !matches!(f, Field::Title | Field::Choices);
        self.in_flows() && matches!(self.flows.want, Want::Field(f) if long(f))
    }

    pub(crate) fn flows_take_text(&self) -> bool {
        self.flows.thinking.is_none()
            && !matches!(self.flows.want, Want::Again(_))
            && !((self.flows.history || self.flows.offer_closed()) && self.flows.want == Want::Edit)
    }

    /// 이 워크플로우가 다음에 저절로 시작할 때
    pub(crate) fn next_time(&self, flow: &Workflow) -> Option<Zoned> {
        if !flow.enabled {
            return None;
        }
        let now = Zoned::now();
        let times = flow.triggers.iter().filter_map(|t| match t {
            Trigger::Schedule { cron, on: true, .. } => Cron::parse(cron).ok()?.next(&now),
            _ => None,
        });
        times.min()
    }

    pub(crate) fn is_flow_purpose(&self) -> bool {
        self.purpose() == Purpose::Flows
    }
}

/// 세션이 하는 단계인지
pub(crate) fn by_agent(run: &Run, part: usize) -> bool {
    run.plan.steps[part].flow.kind == Kind::Agent
}
