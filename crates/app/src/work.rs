//! 세션을 만들고, 지시하고, 잇고, 끝내는 조작. 그래프와 입력줄은 `view`가 맡는다.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use anyhow::Result;
use futures::{StreamExt, channel::mpsc};
use gpui::{
    Animation, AnimationExt, AnyElement, ClipboardItem, Context, FontWeight, PathPromptOptions,
    Role, ScrollHandle, SharedString, Window, div, ease_out_quint, prelude::*, px, relative,
};
use jihwi_core::{
    budget::BudgetState,
    control::{self, Job},
    graph::Node,
    ledger::{self, HandoffSpec, Packet},
    metrics::{format_bytes, format_cpu},
    model::{Certainty, Fact, LinkKind},
    plan::{Assigned, Pattern, Piece},
    planner, qa,
    review::Reviewer,
    review::{self, Verdict},
    routing::Rules,
    run::Proof,
    session::{
        self, Agent, Ask, Choice, Grant, Line, Provider, Record, Session, Spec, State, Update,
        Wants,
    },
    settings::{Later, Settings, WhenFull},
    transcript::{self, Usage},
    verify,
    worktree::{self, Branch},
};

use crate::{
    alert::Alert,
    command::{
        Approve, CleanUp, Connect, Delete, Deny, Dismiss, Finish, Interrupt, MoreOptions, NewWork,
        NextAttention, Open, PickBranch, PickFolder, PickGrant, PickMethod, PickModel, PickSite,
        PlanWork, Quit, SwitchSession, ToggleChatWide, Verify,
    },
    crew_map::is_group,
    flow_edit::Act,
    frame::{COLUMN, Icon, card, icon},
    ground::Site,
    manner::method_name,
    menu::Page,
    plan::Planned,
    progress::{CheckState, Progress, RunCheck},
    prose,
    run::{End, Place, last_answer},
    theme::{Theme, Tone, color, tone},
    view::{ActionOf, Detail, Jihwi, LEAVE, gauge, mark, one_line, row, service},
};

/// 요청이 뜨자마자 눌린 키는 앞의 요청에 답하려던 것일 수 있다.
const READ_TIME: Duration = Duration::from_millis(400);
pub(crate) const EXIT_LIMIT: Duration = Duration::from_secs(8);
const DRAFT_LIST_MAX: usize = 60;
/// 제외 조건에 걸리거나 한도를 다 쓴 모델만 남았을 때
const UNFIT: &str = "이 일에 쓸 수 있는 모델이 없음. ←→로 직접 고르세요";
pub(crate) const MONO: &str = "Menlo";

pub type Sink = Box<dyn Fn(Update) + Send>;
pub type Launch = Box<dyn Fn(&Spec, Sink) -> Result<Box<dyn Agent>>>;
pub type ReadHistory = Arc<dyn Fn(&str) -> Result<Vec<Line>> + Send + Sync>;
/// 할 일을 조각으로 나누는 방법
pub type SplitTask =
    Arc<dyn Fn(&planner::Request, &Rules, &AtomicBool) -> Result<Vec<Piece>> + Send + Sync>;
/// 다른 모델에게 변경을 검토시키는 방법
pub type ReviewTask =
    Arc<dyn Fn(&Assigned, PathBuf, &str, &AtomicBool) -> Result<Verdict> + Send + Sync>;
pub type Perform = Arc<dyn Fn(&Job) -> Result<()> + Send + Sync>;

pub(crate) struct Work {
    pub key: usize,
    pub agent: Box<dyn Agent>,
    pub record: Record,
    /// 세션이 준비되기 전에 받은 지시
    pub(crate) waiting: Vec<String>,
    pub(crate) interrupted: bool,
    /// 인계 메모를 받은 뒤 새 세션에 보낼 메시지
    pub(crate) handoff: Option<String>,
    /// 모델을 자동으로 골랐는지
    pub(crate) auto: bool,
    /// 처음 맡은 일. 넘겨받은 세션도 그대로 물려받는다.
    pub(crate) task: String,
    /// 여러 세션의 작업에서 맡은 자리. 세션이 스스로 끝나면 비운다.
    pub(crate) seat: Option<Place>,
    /// 속한 작업의 번호. 자리를 비운 뒤에도 남아 작업을 끝맺을 때 함께 치운다.
    pub(crate) member: Option<String>,
    /// CLI가 마지막으로 무언가 알린 시각
    pub(crate) touched: Option<Instant>,
    /// 프로세스 없이 화면에만 있는지. 지시를 받으면 같은 대화를 새 프로세스로 잇는다.
    pub(crate) asleep: bool,
    /// 바꾼 모델이나 권한을 쓰려고 이번 차례가 끝나면 프로세스를 새로 띄울지
    pub(crate) renew: bool,
    /// 앱을 다시 켤 때 되살린 뒤 아직 깨우지 않았는지
    pub(crate) restored: bool,
    /// 몇 번째 프로세스인지. 앞 프로세스가 늦게 알린 끝을 구별한다.
    pub(crate) life: usize,
    /// 끝나기를 기다리는 앞 프로세스
    pub(crate) leaving: Option<Box<dyn Agent>>,
}

/// 컨텍스트가 찬 세션에 보내는 마지막 부탁
const HANDOFF: &str = "이 대화의 컨텍스트가 거의 찼습니다. 새 세션이 일을 이어받을 수 있게 인계 메모를 써 주세요. \
     도구를 실행하지 말고 메모만 답하세요. 목표, 지금까지 바꾼 파일과 이유, 확인한 결과와 확인하지 못한 것, \
     사용자가 정한 조건, 남은 일을 적으세요. 확실하지 않은 것은 그렇다고 적으세요.";

/// 하던 중에 끊긴 세션에 빈 글을 보내면 대신 보내는 말
pub(crate) const GO_ON: &str = "프로세스가 꺼져 하던 일이 멈췄습니다. 바꾸던 파일의 상태를 먼저 확인하고 멈춘 곳부터 이어서 진행해 주세요.";

fn relay_note(percent: u64) -> Line {
    Line::Tool(format!(
        "컨텍스트가 {percent}% 차서 새 세션에 넘길 메모를 받는 중"
    ))
}

impl Work {
    /// 컨텍스트가 찼고 새 세션에 넘기도록 설정했으면 메모부터 받는다.
    fn send(&mut self, text: &str, settings: &Settings) {
        if let Some(message) = &mut self.handoff {
            message.push_str("\n\n");
            message.push_str(text);
            self.record.push(Line::You(text.to_owned()));
            return;
        }
        let full = full_percent(self.record.usage, settings);
        match full.filter(|_| self.record.state == State::Idle) {
            Some(percent) => {
                self.tell(text, HANDOFF);
                self.record.push(relay_note(percent));
                self.handoff = Some(text.to_owned());
            }
            None => self.tell(text, text),
        }
    }

    /// `shown`은 대화에 보이는 글이고 `text`는 실제로 보내는 글이다.
    pub(crate) fn tell(&mut self, shown: &str, text: &str) {
        self.interrupted = false;
        if self.asleep || self.record.state == State::Starting {
            self.waiting.push(text.to_owned());
            self.record.push(Line::You(shown.to_owned()));
            self.record.state = State::Starting;
        } else {
            self.agent.send(text);
            self.record.said(shown);
        }
    }
}

impl Work {
    pub(crate) fn new(key: usize, agent: Box<dyn Agent>, record: Record, task: String) -> Self {
        Self {
            key,
            agent,
            record,
            waiting: Vec::new(),
            interrupted: false,
            handoff: None,
            auto: false,
            task,
            seat: None,
            member: None,
            touched: None,
            asleep: false,
            renew: false,
            restored: false,
            life: 0,
            leaving: None,
        }
    }

    /// 대화에 적지 않고 보낸다. 프로세스가 없으면 깨울 때 보낸다.
    fn post(&mut self, text: &str) {
        if self.asleep {
            self.waiting.push(text.to_owned());
            self.record.state = State::Starting;
        } else {
            self.agent.send(text);
            self.record.state = State::Working;
        }
    }
}

/// 새 세션에 넘길 만큼 찼으면 그 비율
pub(crate) fn full_percent(usage: Option<Usage>, settings: &Settings) -> Option<u64> {
    let percent = usage?.percent()?;
    let full = settings.when_full == WhenFull::NewSession && percent >= settings.full_percent;
    full.then_some(percent)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DraftPanel {
    #[default]
    Folders,
    Models,
    Branches,
    Methods,
    Grants,
    /// 어디에서 언제 할지
    Sites,
}

#[derive(Clone)]
pub(crate) struct Draft {
    pub prompt: String,
    known: Vec<PathBuf>,
    folders: Vec<PathBuf>,
    folder: usize,
    /// 입력한 경로가 아직 없을 때 "+ 새 폴더 만들기"로 제안하는 경로
    create_path: Option<PathBuf>,
    pub panel: DraftPanel,
    /// 자주 바꾸지 않는 것까지 보일지
    pub more: bool,
    model_pick: usize,
    /// 사람이 고른 자리. 비어 있으면 겹치는지 보고 정한다.
    pub site: Option<Site>,
    /// git 저장소면 커밋하지 않은 변경이 있는지
    pub repo: Option<bool>,
    /// 시작하려다 자리를 물었는지
    pub asked: bool,
    branches: Vec<Branch>,
    base_branch: Option<String>,
    branch_pick: usize,
    /// 처리 방식이나 권한을 고르는 목록의 자리
    pub option_pick: usize,
    /// 비어 있으면 단계를 나눈 뒤 맞는 방식을 고른다.
    pub method: Option<Pattern>,
    pub grant: Grant,
    /// 세션 하나로 할 때 끝나면 할 리뷰
    pub review: Option<Reviewer>,
    pub qa: Option<qa::Plan>,
    /// 이 일을 할 봇
    pub bot: Option<String>,
    fetching_branches: bool,
    branches_for: Option<PathBuf>,
    /// 모델을 앱이 골랐으면 그 이유. 사람이 바꾸면 비운다.
    reason: Option<String>,
    /// 앱이 고를 수 있는 모델이 없는지. 사람이 고르기 전에는 시작하지 않는다.
    unfit: bool,
}

impl Draft {
    pub fn alone(&self) -> bool {
        self.method == Some(Pattern::Alone)
    }

    pub fn cwd(&self) -> Option<&PathBuf> {
        let index = if self.create_path.is_some() {
            self.folder.checked_sub(1)?
        } else {
            self.folder
        };
        self.folders.get(index)
    }

    fn current_branch(&self) -> Option<&str> {
        self.branches
            .iter()
            .find(|b| b.current)
            .map(|b| b.name.as_str())
    }
}

/// 되돌리기 어려운 조작. 대상과 결과를 보여주고 확인받는다.
#[derive(Default)]
pub(crate) struct Confirm {
    pub title: String,
    pub detail: Vec<String>,
    /// 직접 입력해야 진행되는 말
    pub word: Option<&'static str>,
    /// 직접 띄운 세션의 번호
    pub own: Vec<usize>,
    pub jobs: Vec<Job>,
    pub resume: Option<Spec>,
    /// 이어받은 뒤 새 세션에 넘길 메시지
    pub handoff: Option<(u64, String)>,
    /// 한꺼번에 정리할 때의 범위
    pub scope: Option<Scope>,
    /// 여러 세션의 작업을 끝맺을 때의 방법
    pub end: Option<(String, End)>,
    /// 진행하는 단추의 말. 없으면 하는 일에 맞춰 정한다.
    pub go: Option<&'static str>,
    /// 확인 기록을 지우는지
    pub forget: bool,
    /// 워크플로우 화면에서 확인받는 일
    pub act: Option<Act>,
    /// 정리 확인 당시 화면에서 뺄 다른 앱 세션
    pub hide: Vec<String>,
    /// 줄바꿈을 유지해 보여줄 긴 설명(충돌 풀기 세션의 답 등)
    pub note: Option<String>,
    /// 합치기·PR 전에 보여줄 파일·줄 단위 코드 diff
    pub diff: Option<jihwi_core::diff::DiffBundle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// 명령으로 완료를 확인한 세션
    Passed,
    /// 쉬고 있는 세션까지
    Resting,
}

#[derive(Default)]
pub(crate) enum Mode {
    #[default]
    Browse,
    Compose,
    Draft(Draft),
    Connect {
        from: usize,
    },
    Confirm(Confirm),
    Settings(usize),
    /// 고른 세션의 권한과 모델을 바꾼다.
    Tune(crate::stay::Tune),
    /// 고른 세션을 언제까지 미룰지 고른다.
    Snooze {
        address: String,
        row: usize,
    },
    /// 모델이 단계를 나누는 중. 취소하면 새 작업 화면으로 돌아간다.
    Planning {
        draft: Draft,
        stop: Arc<AtomicBool>,
    },
    Plan(Planned),
    /// 여러 세션의 작업이 어디까지 왔는지 본다.
    Run,
    /// 작업이 여럿이면 무엇을 볼지 고른다.
    Runs,
    /// 앱이 확인한 기록을 본다.
    Proofs {
        list: Vec<Proof>,
        row: usize,
    },
    /// PC 전체 프로세스의 CPU·메모리 목록을 본다.
    Processes {
        row: usize,
        sort: crate::processes::ProcessSort,
    },
    /// 전체 세션을 관찰하는 감독 봇과 대화하거나 @세션으로 직접 지시한다.
    Bot {
        pick: usize,
    },
    /// 사람에게 물은 것을 모아 보고 답한다.
    Inbox,
    /// 봇을 만들고 세션을 맡긴다.
    Crew,
    /// 이 폴더의 QA에 알려 줄 것을 적는다. QA가 더하자고 한 것을 고치는 중이면 `true`다.
    Guide(String, bool),
    /// 검토를 읽고 고친 단계를 다시 시키며 할 말을 덧붙인다. 작업의 ID를 지닌다.
    Object(String),
    Check {
        address: String,
        cwd: PathBuf,
    },
    /// 워크플로우와 봇을 만들고, 고치고, 실행 기록을 본다.
    Flows,
}

/// 지금 입력줄에 쓰는 글의 쓰임
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Command,
    Find,
    Compose,
    Folder,
    Answer,
    Instruct,
    Connect,
    Confirm,
    Check,
    Settings,
    Tune,
    Snooze,
    /// 오른쪽 클릭 메뉴
    Menu,
    Planning,
    Plan,
    EditStep,
    EditCheck,
    Run,
    Runs,
    Proofs,
    Processes,
    Bot,
    Inbox,
    Crew,
    Guide,
    Object,
    Flows,
}

pub(crate) struct Works {
    pub(crate) list: Vec<Work>,
    /// 앞 세션의 결과를 뒤 세션에 넘긴다.
    pub(crate) links: Vec<(usize, usize)>,
    pub mode: Mode,
    pub(crate) warning: Option<Alert>,
    pub settings: Settings,
    pub rules: Rules,
    pub(crate) split: SplitTask,
    pub(crate) review: ReviewTask,
    pub(crate) decide: crate::crew::DecideTask,
    pub models: Vec<Choice>,
    pub(crate) launch: Launch,
    perform: Perform,
    pub(crate) read: ReadHistory,
    scroll: ScrollHandle,
    model: usize,
    effort: usize,
    pub(crate) next: usize,
    /// 화면에 보이는 승인 요청과 처음 보인 시각
    shown: Option<(String, Instant)>,
    pub(crate) saved_plan: Option<Planned>,
    /// 채팅에서 펼쳐 본 연속 명령 그룹의 시작 인덱스
    pub(crate) expanded_tools: HashSet<usize>,
    /// 설정에서 값을 고르는 목록이 펴져 있으면 그 안의 자리
    pub(crate) setting_pick: Option<usize>,
    quitting: bool,
}

impl Default for Works {
    fn default() -> Self {
        let models = session::claude_models();
        Self {
            list: Vec::new(),
            links: Vec::new(),
            mode: Mode::Browse,
            warning: None,
            effort: models.first().map_or(0, Choice::default_effort),
            settings: Settings::default(),
            rules: Rules::default(),
            split: Arc::new(planner::split),
            review: Arc::new(review::review),
            decide: crate::crew::default_decide(),
            models,
            launch: Box::new(|spec, sink| Ok(Box::new(Session::start(spec, sink)?))),
            perform: Arc::new(control::perform),
            read: Arc::new(transcript::history),
            scroll: ScrollHandle::new(),
            model: 0,
            next: 0,
            shown: None,
            saved_plan: None,
            expanded_tools: HashSet::new(),
            setting_pick: None,
            quitting: false,
        }
    }
}

impl Works {
    pub fn calm(&mut self) {
        self.warning = None;
        self.quitting = false;
    }

    /// 그 세션이 마지막으로 무언가 알린 시각
    pub fn touched(&self, address: &str) -> Option<Instant> {
        let mut own = self.list.iter();
        own.find(|w| w.record.address == address)?.touched
    }

    pub(crate) fn by_key(&self, key: usize) -> Option<&Work> {
        self.list.iter().find(|w| w.key == key)
    }

    pub(crate) fn by_key_mut(&mut self, key: usize) -> Option<&mut Work> {
        self.list.iter_mut().find(|w| w.key == key)
    }

    pub fn facts(&self) -> Vec<Fact> {
        let mut facts: Vec<Fact> = self.list.iter().map(|w| w.record.fact()).collect();
        for &(from, to) in &self.links {
            if let (Some(from), Some(to)) = (self.by_key(from), self.by_key(to)) {
                let (from, to) = (&from.record.address, &to.record.address);
                facts.push(Fact::Link {
                    id: format!("relay/{from}/{to}"),
                    from: from.clone(),
                    to: to.clone(),
                    kind: LinkKind::Relays,
                    certainty: Certainty::Confirmed,
                    evidence: "Jihwi에서 연결함".into(),
                    at: None,
                });
            }
        }
        facts
    }

    /// `from`에서 연결을 따라 `to`에 닿는지
    fn reaches(&self, from: usize, to: usize) -> bool {
        let mut seen = HashSet::from([from]);
        let mut stack = vec![from];
        while let Some(at) = stack.pop() {
            if at == to {
                return true;
            }
            for &(a, b) in &self.links {
                if a == at && seen.insert(b) {
                    stack.push(b);
                }
            }
        }
        false
    }

    /// 끝난 차례의 마지막 답을 연결된 세션에 넘긴다. 길면 파일 패킷으로 저장하고 포인터만 보낸다.
    fn relay(&mut self, key: usize, ledger_root: Option<&Path>) -> Vec<Packet> {
        let settings = self.settings.clone();
        let Some(work) = self.by_key(key) else {
            return Vec::new();
        };
        let Some(Line::Agent(result)) = work.record.lines.last().cloned() else {
            return Vec::new();
        };
        let sender = work.record.spec.label();
        let targets: Vec<usize> = self
            .links
            .iter()
            .filter(|(from, _)| *from == key)
            .map(|(_, to)| *to)
            .collect();
        let mut packets = Vec::new();
        for target in targets {
            let Some((receiver, goal)) = self
                .by_key(target)
                .filter(|w| w.record.state != State::Failed)
                .map(|w| (w.record.address.clone(), w.task.clone()))
            else {
                self.warning = Some(Alert::failed("연결된 세션이 끝나 결과를 넘기지 못함"));
                continue;
            };
            let (message, packet) =
                ledger::relay_or_packet(ledger_root, &sender, &receiver, &goal, &result);
            if let Some(packet) = packet {
                packets.push(packet);
            }
            if let Some(work) = self.by_key_mut(target) {
                work.send(&message, &settings);
            }
        }
        packets
    }

    /// 여러 세션의 작업에서 이 자리를 맡은 세션
    pub fn seated(&self, place: &Place) -> Option<&Work> {
        self.list.iter().find(|w| w.seat.as_ref() == Some(place))
    }

    pub fn seat_of(&self, address: &str) -> Option<&Place> {
        let mut list = self.list.iter();
        let work = list.find(|w| w.record.address == address)?;
        work.seat.as_ref()
    }

    pub fn member_of(&self, address: &str) -> Option<&str> {
        let mut list = self.list.iter();
        let work = list.find(|w| w.record.address == address)?;
        work.member.as_deref()
    }

    pub fn seat(&mut self, key: usize, place: Place) {
        if let Some(work) = self.by_key_mut(key) {
            work.member = Some(place.run.clone());
            work.seat = Some(place);
        }
    }

    pub fn tell(&mut self, key: usize, text: &str) {
        if let Some(work) = self.by_key_mut(key) {
            work.tell(text, text);
        }
    }

    /// 그 작업에 쓴 세션을 모두 뺀다.
    pub fn take_seated(&mut self, run: &str) -> Vec<Work> {
        let list = self.list.iter();
        let members = list.filter(|w| w.member.as_deref() == Some(run));
        let keys: Vec<usize> = members.map(|w| w.key).collect();
        keys.into_iter().filter_map(|k| self.remove(k)).collect()
    }

    /// 승인을 기다리는 세션
    pub fn asking(&self) -> impl Iterator<Item = &Record> {
        let records = self.list.iter().map(|w| &w.record);
        records.filter(|r| !r.asks.is_empty())
    }

    pub fn asks_at(&self, run: &str, seat: usize) -> bool {
        let here = |p: &Place| p.run == run && p.seat == seat;
        let mut list = self.list.iter();
        list.any(|w| w.seat.as_ref().is_some_and(here) && !w.record.asks.is_empty())
    }

    pub fn remove(&mut self, key: usize) -> Option<Work> {
        self.links.retain(|&(a, b)| a != key && b != key);
        let index = self.list.iter().position(|w| w.key == key)?;
        Some(self.list.remove(index))
    }
}

impl Jihwi {
    /// 세션에 정한 리뷰와 QA, 맡은 봇과 그 결과
    fn render_review(
        &self,
        node: &Node,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let muted = color(theme.muted);
        let address = &node.address;
        let testing = self.shows_qa(address);
        let state = self.review_label(address);
        let line = |name: &'static str, by: String, state: Option<(String, bool)>| {
            let (label, bad) = state.unwrap_or(("일을 마치면 시작".into(), false));
            div()
                .flex()
                .gap(px(8.0))
                .child(div().flex_none().text_color(muted).child(name))
                .child(div().truncate().child(by))
                .child(
                    div()
                        .flex_none()
                        .text_color(color(if bad { theme.attention } else { theme.muted }))
                        .child(label),
                )
        };
        let link = |id: &'static str, name: &'static str| {
            div()
                .id(id)
                .debug_selector(|| id.into())
                .role(Role::Button)
                .aria_label(name)
                .flex_none()
                .cursor_pointer()
                .text_color(color(theme.accent))
                .child(name)
        };
        let rule = self.rule_of(address).map(|r| self.reviewer_name(&r.by));
        let plan = self.qa_of(address).map(|p| self.qa_name(Some(p)));
        let fix = self.fix_text(address).map(|text| {
            link("review-fix", "고쳐 달라고 적기").on_click(cx.listener(
                move |this, _, window, cx| {
                    this.type_text(&text, window, cx);
                },
            ))
        });
        let see = self.tester_of(address).map(|tester| {
            link("qa-see", "QA 세션 보기").on_click(cx.listener(move |this, _, window, cx| {
                let mut nodes = this.layout.nodes.iter();
                if let Some(at) = nodes.position(|n| n.node.address == tester) {
                    this.select(at, window, cx);
                }
            }))
        });
        // 결과는 지금 단계의 줄에만 붙인다. 앞 단계는 지나온 것이다.
        let passed = || Some(("통과".to_owned(), false));
        let review = rule.map(|by| match testing && plan.is_some() {
            true => line("리뷰", by, passed()),
            false => line("리뷰", by, state.clone()),
        });
        let test = plan.map(|by| line("QA", by, state.clone().filter(|_| testing)).children(see));
        let care = self.render_care(address, theme, cx);
        if review.is_none() && test.is_none() && care.is_none() {
            return None;
        }
        Some(
            div()
                .mt(px(6.0))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .children(review)
                .children(test)
                .children(fix)
                .children(self.review_detail(address).map(|text| {
                    div()
                        .id("review-detail")
                        .mt(px(4.0))
                        .p(px(8.0))
                        .max_h(px(150.0))
                        .overflow_y_scroll()
                        .rounded(px(6.0))
                        .bg(color(theme.background))
                        .child(text)
                }))
                .children(care)
                .into_any_element(),
        )
    }

    /// 테스트와 화면 견본에서 실제 CLI를 부르지 않게 한다.
    pub fn replace_backend(
        &mut self,
        launch: Launch,
        perform: Perform,
        read: ReadHistory,
        run: RunCheck,
    ) {
        self.works.launch = launch;
        self.works.perform = perform;
        self.works.read = read;
        self.run = run;
    }

    pub fn replace_review(&mut self, review: ReviewTask) {
        self.works.review = review;
    }

    pub fn replace_decide(&mut self, decide: crate::crew::DecideTask) {
        self.works.decide = decide;
    }

    pub fn replace_split(&mut self, split: SplitTask) {
        self.works.split = split;
    }

    /// 사람의 답을 기다리는 승인 요청의 수
    pub fn waiting_asks(&self) -> usize {
        self.works.asking().map(|r| r.asks.len()).sum()
    }

    /// 지금 열린 대화
    pub fn chat(&self) -> &[Line] {
        match (self.selected_work(), &self.history) {
            (Some(work), _) => &work.record.lines,
            (None, Some((address, lines))) if self.selected() == Some(address) => lines,
            _ => &[],
        }
    }

    pub fn record(&self, address: &str) -> Option<&Record> {
        let own = self.works.list.iter().map(|w| &w.record);
        own.into_iter().find(|r| r.address == address)
    }

    pub(crate) fn was_interrupted(&self, address: &str) -> bool {
        let mut own = self.works.list.iter();
        own.any(|w| w.record.address == address && w.interrupted)
    }

    /// 열어 둔 밖의 세션이면 지난 대화를 읽어 온다. 직접 띄운 세션은 이미 갖고 있다.
    pub(crate) fn load_history(&mut self, cx: &mut Context<Self>) {
        let address = match self.readable() {
            Some(node) if self.detail == Detail::Open => node.address.clone(),
            _ => return,
        };
        let read = self.works.read.clone();
        cx.spawn(async move |this, cx| {
            let wanted = address.clone();
            let lines = cx.background_spawn(async move { read(&wanted) }).await;
            this.update(cx, |this, cx| {
                let first = this.history.as_ref().is_none_or(|(a, _)| *a != address);
                let lines = lines.unwrap_or_default();
                if this.selected.as_ref() != Some(&address)
                    || this
                        .history
                        .as_ref()
                        .is_some_and(|(a, l)| *a == address && *l == lines)
                {
                    return;
                }
                this.history = Some((address, lines));
                if first {
                    this.works.scroll.scroll_to_bottom();
                } else {
                    this.follow();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn can_verify(&self) -> bool {
        self.browsing()
            && self
                .selected_node()
                .is_some_and(|n| n.cwd.is_some() && control::session_id(&n.address).is_some())
    }

    pub(crate) fn verify(&mut self, _: &Verify, window: &mut Window, cx: &mut Context<Self>) {
        if self.purpose() == Purpose::Plan {
            self.edit_goal(window, cx);
            return;
        }
        if self.purpose() == Purpose::Run {
            self.edit_run_check(window, cx);
            return;
        }
        if self.is_flow_purpose() {
            self.turn_flow(cx);
            return;
        }
        let Some(node) = self.selected_node().filter(|_| self.can_verify()) else {
            return;
        };
        let address = node.address.clone();
        let cwd = PathBuf::from(node.cwd.clone().unwrap_or_default());
        let cwd_key = cwd.to_string_lossy().into_owned();
        let command = match self.checks.get(&address) {
            Some(check) => check.command.clone(),
            None => self
                .works
                .settings
                .folder_checks
                .get(&cwd_key)
                .cloned()
                .or_else(|| verify::suggest(&cwd))
                .unwrap_or_default(),
        };
        self.works.mode = Mode::Check { address, cwd };
        self.type_text(&command, window, cx);
        cx.notify();
    }

    fn start_check(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Check { address, cwd } = std::mem::take(&mut self.works.mode) else {
            return;
        };
        let cwd_key = cwd.to_string_lossy().into_owned();
        let mut settings = self.works.settings.clone();
        if command.is_empty() {
            self.stop_check();
            self.checks.remove(&address);
            if settings.folder_checks.remove(&cwd_key).is_some() {
                self.keep(settings, cx);
            }
        } else {
            if settings.folder_checks.get(&cwd_key).map(String::as_str) != Some(command) {
                settings.folder_checks.insert(cwd_key, command.to_owned());
                self.keep(settings, cx);
            }
            self.set_check(&address, command, cwd);
            self.run_check(&address, cx);
        }
        self.clear_input(window, cx);
    }

    pub fn type_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_text(text, window, cx));
    }

    pub fn purpose(&self) -> Purpose {
        if self.palette.is_some() {
            return Purpose::Command;
        }
        if self.menu.is_some() {
            return Purpose::Menu;
        }
        match self.works.mode {
            Mode::Compose => Purpose::Compose,
            Mode::Draft(_) => Purpose::Folder,
            Mode::Connect { .. } => Purpose::Connect,
            Mode::Confirm(_) => Purpose::Confirm,
            Mode::Check { .. } => Purpose::Check,
            Mode::Settings(_) => Purpose::Settings,
            Mode::Tune(_) => Purpose::Tune,
            Mode::Snooze { .. } => Purpose::Snooze,
            Mode::Planning { .. } => Purpose::Planning,
            Mode::Plan(ref planned) if planned.editing.is_some() => Purpose::EditStep,
            Mode::Plan(_) => Purpose::Plan,
            Mode::Run if self.runs.editing_check() => Purpose::EditCheck,
            Mode::Run => Purpose::Run,
            Mode::Runs => Purpose::Runs,
            Mode::Proofs { .. } => Purpose::Proofs,
            Mode::Processes { .. } => Purpose::Processes,
            Mode::Bot { .. } => Purpose::Bot,
            Mode::Flows => Purpose::Flows,
            Mode::Inbox => Purpose::Inbox,
            Mode::Crew => Purpose::Crew,
            Mode::Guide(..) => Purpose::Guide,
            Mode::Object(_) => Purpose::Object,
            Mode::Browse if self.detail != Detail::Open => Purpose::Find,
            Mode::Browse => self.purpose_in_chat(),
        }
    }

    /// 고른 세션을 열었을 때 입력한 글의 쓰임
    fn purpose_in_chat(&self) -> Purpose {
        match self.selected_work() {
            Some(work) if !work.record.asks.is_empty() => Purpose::Answer,
            Some(work) if work.record.state == State::Failed => Purpose::Find,
            Some(_) => Purpose::Instruct,
            None if self.resumable().is_some() => Purpose::Instruct,
            None => Purpose::Find,
        }
    }

    /// 지도에서 사람이 고른 세션. 글자를 치면 찾지 않고 이 세션의 채팅을 연다.
    pub(crate) fn addressee(&self) -> Option<&Node> {
        let ready = self.aimed && self.purpose() == Purpose::Find && self.detail != Detail::Open;
        (ready && self.purpose_in_chat() != Purpose::Find)
            .then(|| self.selected_node())
            .flatten()
    }

    pub fn confirm_detail(&self) -> Option<String> {
        match &self.works.mode {
            Mode::Confirm(confirm) => Some(confirm.detail.join("\n")),
            _ => None,
        }
    }

    pub fn confirm_note(&self) -> Option<&str> {
        let Mode::Confirm(confirm) = &self.works.mode else {
            return None;
        };
        confirm.note.as_deref()
    }

    pub fn warning(&self) -> Option<&str> {
        self.works.warning.as_deref()
    }

    pub(crate) fn browsing(&self) -> bool {
        matches!(self.works.mode, Mode::Browse)
    }

    /// 새 작업 화면에서 고른 폴더
    pub fn draft_folder(&self) -> Option<PathBuf> {
        match &self.works.mode {
            Mode::Draft(draft) => draft.cwd().cloned(),
            _ => None,
        }
    }

    pub(crate) fn in_draft(&self) -> bool {
        matches!(self.works.mode, Mode::Draft(_))
    }

    pub(crate) fn can_pick_path(&self) -> bool {
        matches!(
            self.purpose(),
            Purpose::Folder | Purpose::Instruct | Purpose::Bot
        )
    }

    pub(crate) fn can_toggle_chat_wide(&self) -> bool {
        self.detail == Detail::Open && self.chats() && !self.side_open()
    }

    pub(crate) fn can_browse_history(&self) -> bool {
        matches!(
            self.purpose(),
            Purpose::Instruct | Purpose::Compose | Purpose::Bot
        ) && !self.sent_history.is_empty()
    }

    pub(crate) fn toggle_chat_wide(
        &mut self,
        _: &ToggleChatWide,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_toggle_chat_wide() {
            return;
        }
        self.chat_wide = !self.chat_wide;
        cx.notify();
    }

    pub(crate) fn selected_work(&self) -> Option<&Work> {
        let address = self.selected.as_deref()?;
        self.works.list.iter().find(|w| w.record.address == address)
    }

    pub(crate) fn selected_node(&self) -> Option<&Node> {
        Some(&self.layout.nodes[self.selected_index()?].node)
    }

    /// 확인창이나 명령 입력처럼 대상이 정해진 화면인지
    pub(crate) fn asking(&self) -> bool {
        matches!(self.works.mode, Mode::Confirm(_) | Mode::Check { .. })
    }

    /// 다른 앱 안에서 도는 세션. 끝내는 대신 화면에서 뺀다.
    fn in_app(&self, node: &Node) -> bool {
        node.live
            && control::in_app(&node.address, node.pid)
            && self.record(&node.address).is_none()
    }

    /// 밖에서 시작했지만 지난 대화를 읽을 수 있는 세션
    pub(crate) fn readable(&self) -> Option<&Node> {
        let node = self.selected_node()?;
        (self.resumable().is_some() || self.in_app(node)).then_some(node)
    }

    /// 화면에서 뺀 세션이 다시 일하거나 답을 기다리면 보여준다.
    pub(crate) fn show_working(&mut self, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        settings.hidden.retain(|address| {
            !self.observed.iter().any(|fact| {
                matches!(fact, Fact::Node { address: a, state, .. }
                    if a == address && matches!(tone(state), Tone::Active | Tone::Attention))
            })
        });
        if settings != self.works.settings {
            self.keep(settings, cx);
        }
    }

    fn hide(&mut self, addresses: Vec<String>, cx: &mut Context<Self>) {
        if !addresses.is_empty() {
            let mut settings = self.works.settings.clone();
            settings.hidden.extend(addresses);
            self.keep(settings, cx);
        }
    }

    /// 밖에서 시작했지만 이어받을 수 있는 세션
    pub(crate) fn resumable(&self) -> Option<(&Node, Provider, &str)> {
        let node = self.selected_node()?;
        node.pid?;
        let (provider, id) = control::session_id(&node.address)?;
        self.selected_work()
            .is_none()
            .then_some((node, provider, id))
    }

    pub(crate) fn selected_ask(&self) -> Option<&Ask> {
        self.selected_work()?.record.asks.front()
    }

    pub(crate) fn can_answer(&self) -> bool {
        self.purpose() == Purpose::Answer
            || self.in_inbox()
            || self.purpose() == Purpose::Run && self.doubtful_row().is_some()
            || self.flow_doubt().is_some()
    }

    pub(crate) fn can_interrupt(&self) -> bool {
        let checking = self
            .selected_node()
            .is_some_and(|n| self.progress(n) == Progress::Checking);
        let working = self
            .selected_work()
            .is_some_and(|w| w.record.state == State::Working);
        self.can_halt() || self.flow_running() || self.browsing() && (checking || working)
    }

    pub(crate) fn can_connect(&self) -> bool {
        self.browsing() && self.works.list.len() > 1 && self.selected_work().is_some()
    }

    pub(crate) fn can_switch_session(&self) -> bool {
        self.browsing()
            && self
                .selected_work()
                .is_some_and(|w| w.record.state == State::Idle)
    }

    pub(crate) fn switch_session(
        &mut self,
        _: &SwitchSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_switch_session() {
            return;
        }
        let Some((key, fallback_memo)) = self.selected_work().map(|w| {
            let excerpt: Vec<String> = w
                .record
                .lines
                .iter()
                .rev()
                .filter_map(|line| match line {
                    Line::You(t) => Some(format!("- 사용자: {}", one_line_clip(t, 120))),
                    Line::Agent(t) => Some(format!("- 세션: {}", one_line_clip(t, 120))),
                    _ => None,
                })
                .take(6)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let memo = (!excerpt.is_empty()).then(|| excerpt.join("\n"));
            (w.key, memo)
        }) else {
            return;
        };
        self.hand_over_with_memo(
            key,
            "이전 세션의 체크포인트를 이어받아 같은 목표로 계속 진행하세요.".into(),
            fallback_memo,
            cx,
        );
        self.detail = Detail::Open;
        self.clear_input(window, cx);
        self.refresh(cx);
        cx.notify();
    }

    pub(crate) fn can_finish(&self) -> bool {
        if !self.browsing() {
            return false;
        }
        let external = |n: &Node| control::can_end(&n.address, n.pid) || self.in_app(n);
        if !self.picked.is_empty() {
            return self
                .layout
                .nodes
                .iter()
                .filter(|p| self.picked.contains(&p.node.address))
                .any(|p| self.record(&p.node.address).is_some() || external(&p.node));
        }
        self.selected_work().is_some() || self.selected_node().is_some_and(external)
    }

    pub(crate) fn can_delete(&self) -> bool {
        if !self.browsing() {
            return false;
        }
        let deletable = |n: &Node| {
            !self.in_app(n)
                && control::session_id(&n.address).is_some()
                && (self.record(&n.address).is_some() || control::can_end(&n.address, n.pid))
        };
        if !self.picked.is_empty() {
            return self
                .layout
                .nodes
                .iter()
                .filter(|p| self.picked.contains(&p.node.address))
                .any(|p| deletable(&p.node));
        }
        self.selected_node().is_some_and(deletable)
    }

    pub(crate) fn done_addresses(&self) -> HashSet<String> {
        self.finished(Scope::Passed)
            .into_iter()
            .map(|n| n.address.clone())
            .collect()
    }

    pub fn is_done_card(&self, address: &str) -> bool {
        self.done_addresses().contains(address)
    }

    pub fn set_models(&mut self, models: Vec<Choice>, cx: &mut Context<Self>) {
        // 고르는 중에 목록이 바뀌어도 같은 모델을 가리키게 한다.
        let works = &mut self.works;
        works.setting_pick = None;
        let chosen = works.models.get(works.model).map(|m| m.model.clone());
        works.model = models
            .iter()
            .position(|m| Some(&m.model) == chosen.as_ref())
            .unwrap_or(0);
        works.models = models;
        self.flows.ready = true;
        let works = &mut self.works;
        // 목록이 늦게 와도 자동으로 고른 모델은 다시 맞춘다.
        if let Mode::Draft(draft) = &works.mode
            && (draft.reason.is_some() || draft.unfit)
        {
            let prompt = draft.prompt.clone();
            self.pick_model(&prompt);
        }
        cx.notify();
    }

    pub(crate) fn accepts_text(&self) -> bool {
        match self.purpose() {
            Purpose::Settings
            | Purpose::Tune
            | Purpose::Snooze
            | Purpose::Menu
            | Purpose::Proofs
            | Purpose::Plan
            | Purpose::Run
            | Purpose::Runs
            | Purpose::Planning => false,
            Purpose::Flows => self.flows_take_text(),
            Purpose::Inbox => self.inbox_risk().is_some(),
            Purpose::Crew => self.crew_takes_text(),
            Purpose::Confirm => matches!(
                self.works.mode,
                Mode::Confirm(Confirm { word: Some(_), .. })
            ),
            _ => true,
        }
    }

    pub(crate) fn placeholder(&self) -> String {
        match self.purpose() {
            Purpose::Command => "명령이나 세션 찾기".into(),
            Purpose::Find => match self.addressee() {
                Some(node) => {
                    let label = one_line(&node.label);
                    let short: String = label.chars().take(28).collect();
                    let more = if short.len() < label.len() { "…" } else { "" };
                    format!("'{short}{more}'에 보낼 메시지 입력")
                }
                None => "세션을 찾거나 할 일을 입력".into(),
            },
            Purpose::Compose if self.place_next.is_some() => {
                "남은 작업에 이어서 할 일을 입력".into()
            }
            Purpose::Compose => "할 일을 입력".into(),
            Purpose::Folder => match &self.works.mode {
                Mode::Draft(d) if d.panel == DraftPanel::Models => {
                    "모델·프로바이더 검색 (예: claude, opus, codex, gemini)".into()
                }
                Mode::Draft(d)
                    if matches!(
                        d.panel,
                        DraftPanel::Methods | DraftPanel::Grants | DraftPanel::Sites
                    ) =>
                {
                    "아래에서 고르세요".into()
                }
                Mode::Draft(d) if d.panel == DraftPanel::Branches => {
                    "로컬·원격 브랜치 검색 (예: main, origin/)".into()
                }
                _ => "폴더 찾기, 또는 ~/경로 (없으면 새로 만듭니다)".into(),
            },
            Purpose::Answer if self.choosing() => "직접 적기".into(),
            Purpose::Answer => match self.selected_ask().and_then(|a| a.risk.as_deref()) {
                Some(risk) => risk.into(),
                None => "허용하거나 거부하세요".into(),
            },
            Purpose::Instruct if self.selected_work().is_none() => {
                "메시지 입력. 보내면 이 대화를 이어받습니다".into()
            }
            Purpose::Instruct
                if self
                    .selected_work()
                    .is_some_and(|w| w.record.state == State::Cut) =>
            {
                "메시지 입력. 비우고 보내면 멈춘 곳부터 이어서 진행합니다".into()
            }
            Purpose::Instruct => "메시지 입력".into(),
            Purpose::Check => "완료를 확인할 명령. 예: cargo test".into(),
            Purpose::Connect => "결과를 받을 세션 찾기".into(),
            Purpose::Settings | Purpose::Tune => "위에서 고르세요".into(),
            Purpose::Menu => "메뉴에서 고르세요".into(),
            Purpose::Snooze => "언제까지 미룰지 고르세요".into(),
            Purpose::Planning => "단계를 나누는 중".into(),
            Purpose::Plan => "시작하기 전에 모두 바꿀 수 있습니다".into(),
            Purpose::EditStep => self.edit_placeholder().into(),
            Purpose::EditCheck => "완료를 확인할 명령. 비우면 명령을 없앱니다".into(),
            Purpose::Proofs | Purpose::Runs => "오른쪽 목록에서 고르세요".into(),
            Purpose::Flows => self.flows_placeholder(),
            Purpose::Inbox if self.choosing() => "직접 적기".into(),
            Purpose::Inbox => self.inbox_risk().unwrap_or_default(),
            Purpose::Crew => self.crew_placeholder(),
            Purpose::Guide => "예: npm run dev, http://localhost:3000/cart. 비우면 지웁니다".into(),
            Purpose::Object => "예: 더 짧게. 비우면 검토가 한 말만 보냅니다".into(),
            Purpose::Processes if self.builds_open() => "폴더 이름으로 찾기".into(),
            Purpose::Processes => "프로세스 이름이나 PID로 찾기".into(),
            Purpose::Bot => "세션 전체에 대해 묻기. @를 치면 그 세션에 바로 보냅니다".into(),
            Purpose::Run if self.doubtful_row().is_some() => {
                let agent = self.run_now().zip(self.doubtful_row());
                match agent.is_some_and(|(run, part)| crate::flows::by_agent(run, part)) {
                    true => "확인할 단계입니다. 받아들이거나 다시 맡기세요",
                    false => "확인할 단계입니다. 받아들이거나 거절하세요",
                }
                .into()
            }
            Purpose::Run => "남은 단계는 도는 중에도 바꿀 수 있습니다".into(),
            Purpose::Confirm => match &self.works.mode {
                Mode::Confirm(Confirm {
                    word: Some(word), ..
                }) => (*word).into(),
                _ => "확인창에서 고르세요".into(),
            },
        }
    }

    fn typed(&self, cx: &Context<Self>) -> String {
        self.input.read(cx).text().trim().to_owned()
    }

    /// 입력한 글을 지금 쓰임에 맞게 처리한다. 쓸 글이 아니면 false를 돌려준다.
    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.typed(cx);
        self.works.calm();
        match self.purpose() {
            Purpose::Command => return false,
            Purpose::Find if self.is_new_work() => self.draft(text, window, cx),
            Purpose::Find => return false,
            Purpose::Compose if text.is_empty() => {}
            Purpose::Compose => self.draft(text, window, cx),
            Purpose::Folder => self.start(window, cx),
            Purpose::Answer => self.enter_choice(window, cx),
            Purpose::Proofs => {}
            Purpose::Processes => self.pick_process(window, cx),
            Purpose::Bot => self.submit_bot(window, cx),
            Purpose::Flows => self.submit_flows(&text, window, cx),
            Purpose::Inbox => self.enter_inbox(window, cx),
            Purpose::Crew => self.submit_crew(&text, window, cx),
            Purpose::Guide => self.finish_guide(&text, window, cx),
            Purpose::Object => self.object_run(&text, window, cx),
            Purpose::Run => self.enter_run(window, cx),
            Purpose::Runs => self.open_run(cx),
            Purpose::Instruct if text.is_empty() => {
                let cut = |w: &Work| w.record.state == State::Cut;
                if self.selected_work().is_some_and(cut) {
                    self.instruct(GO_ON.into(), window, cx);
                }
            }
            Purpose::Instruct => self.instruct(text, window, cx),
            Purpose::Connect => self.toggle_link(window, cx),
            Purpose::Confirm => self.proceed(&text, window, cx),
            Purpose::Check => self.start_check(&text, window, cx),
            Purpose::Settings => self.press_setting(cx),
            Purpose::Tune => self.finish_tune(cx),
            Purpose::Snooze => self.finish_snooze(cx),
            Purpose::Menu => {}
            Purpose::Planning => {}
            Purpose::Plan => self.enter_plan(window, cx),
            Purpose::EditStep => self.finish_edit(&text, window, cx),
            Purpose::EditCheck => self.finish_run_check(&text, window, cx),
        }
        true
    }

    pub(crate) fn new_work(&mut self, _: &NewWork, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_flows() {
            self.new_flow(window, cx);
            return;
        }
        if self.in_crew() {
            self.new_bot(window, cx);
            return;
        }
        if !self.leave_page(window, cx) || !self.browsing() {
            return;
        }
        let text = self.typed(cx);
        if self.purpose() == Purpose::Find && !text.is_empty() {
            self.place_next = None;
            self.draft(text, window, cx);
        } else {
            self.works.mode = Mode::Compose;
            self.method_next = None;
            self.bot_next = None;
            self.place_next = None;
            let unsent = std::mem::take(&mut self.unsent);
            self.type_text(&unsent, window, cx);
        }
        cx.notify();
    }

    fn pick_model(&mut self, task: &str) {
        let route = self.choose_model(task);
        let Mode::Draft(draft) = &mut self.works.mode else {
            return;
        };
        draft.unfit = route.is_none();
        draft.reason = None;
        if let Some(route) = route {
            draft.reason = Some(route.reason);
            self.works.model = route.model;
            self.works.effort = route.effort;
        }
    }

    pub(crate) fn draft(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.next_model(0, 0).is_none() {
            self.works.warning = Some("연결된 구독이 없음. ⌘,에서 연결하세요".into());
            return;
        }
        let task = prompt.clone();
        let nodes = &self.layout.nodes;
        let selected = self.selected_index().map(|i| &nodes[i]);
        let mut known: Vec<PathBuf> = Vec::new();
        // 다른 세션의 worktree에 새 작업을 얹지 않게 원래 폴더를 보인다.
        let mut push_dir = |path: PathBuf| {
            let path = self.origin(&path);
            if !known.contains(&path) && path.is_dir() {
                known.push(path);
            }
        };
        if let Some(path) = selected
            .and_then(|n| n.node.cwd.as_ref())
            .map(PathBuf::from)
        {
            push_dir(path);
        }
        for recent in &self.works.settings.recent_folders {
            push_dir(PathBuf::from(recent));
        }
        for placed in nodes {
            if let Some(path) = placed.node.cwd.as_ref().map(PathBuf::from) {
                push_dir(path);
            }
        }
        // 남은 작업에 이어서 하면 그 worktree를 그대로 쓴다.
        if let Some(place) = self.place_next.take() {
            known.insert(0, place);
        }
        let method = self.method_next.take();
        self.works.mode = Mode::Draft(Draft {
            prompt,
            folders: known.clone(),
            known,
            folder: 0,
            create_path: None,
            panel: DraftPanel::Folders,
            more: false,
            model_pick: 0,
            site: None,
            repo: None,
            asked: false,
            branches: Vec::new(),
            base_branch: None,
            branch_pick: 0,
            option_pick: 0,
            method: method.unwrap_or(self.works.settings.method),
            review: self.works.settings.review.clone(),
            qa: None,
            bot: None,
            grant: self.works.settings.grant,
            fetching_branches: false,
            branches_for: None,
            reason: None,
            unfit: false,
        });
        self.pick_model(&task);
        if let Some(id) = self.bot_next.take() {
            self.hire(Some(id));
        }
        self.clear_input(window, cx);
        self.load_draft_branches(cx);
    }

    /// 새 작업을 봇이 하게 한다. 봇에 정한 모델과 권한을 따른다.
    pub(crate) fn hire(&mut self, id: Option<String>) {
        let bot = id.and_then(|id| self.worker(&id));
        let models = &self.works.models;
        let at = bot.as_ref().and_then(|b| {
            let model = b.model.as_ref()?;
            models.iter().position(|m| m.model == *model)
        });
        let grant = bot.as_ref().map_or(self.works.settings.grant, |b| b.grant);
        if let Some(at) = at {
            let effort = bot.as_ref().and_then(|b| b.effort.clone());
            let choice = &self.works.models[at];
            let found = choice
                .efforts
                .iter()
                .position(|e| Some(e) == effort.as_ref());
            self.works.effort = found.unwrap_or(choice.default_effort());
            self.works.model = at;
        }
        let Mode::Draft(draft) = &mut self.works.mode else {
            return;
        };
        if at.is_some() {
            draft.reason = None;
            draft.unfit = false;
        }
        if bot.is_some() {
            draft.method = Some(Pattern::Alone);
        }
        draft.grant = grant;
        draft.bot = bot.map(|b| b.id);
    }

    pub(crate) fn draft_hints(&self) -> Vec<(String, &'static str, Option<ActionOf>)> {
        let close: (String, &str, Option<ActionOf>) =
            ("esc".into(), "취소", Some(|| Box::new(Dismiss)));
        let back: (String, &str, Option<ActionOf>) =
            ("esc".into(), "돌아가기", Some(|| Box::new(Dismiss)));
        let enter = |label| ("↩".to_owned(), label, Some((|| Box::new(Open)) as ActionOf));
        let arrows = |keys: &str, label| (keys.to_owned(), label, None);
        let panel = match &self.works.mode {
            Mode::Draft(d) => d.panel,
            _ => DraftPanel::Folders,
        };
        match panel {
            DraftPanel::Folders => vec![
                arrows("↑↓", "폴더"),
                (
                    "⌘⇧O".into(),
                    match &self.works.mode {
                        Mode::Draft(d) if d.more => "접기",
                        _ => "더 보기",
                    },
                    Some(|| Box::new(MoreOptions)),
                ),
                enter(match &self.works.mode {
                    Mode::Draft(d) if d.method == Some(Pattern::Debate) => "계획 보기",
                    Mode::Draft(d) if !d.alone() => "단계 나누기",
                    _ => "시작",
                }),
                close,
            ],
            DraftPanel::Models => vec![
                arrows("↑↓", "이동"),
                ("tab".into(), "effort", Some(|| Box::new(NextAttention))),
                enter("선택"),
                back,
            ],
            DraftPanel::Branches => vec![
                arrows("↑↓", "이동"),
                (
                    "tab".into(),
                    "원격 새로고침",
                    Some(|| Box::new(NextAttention)),
                ),
                enter("선택"),
                back,
            ],
            DraftPanel::Methods | DraftPanel::Grants | DraftPanel::Sites => {
                vec![arrows("↑↓", "이동"), enter("선택"), back]
            }
        }
    }

    pub(crate) fn load_draft_branches(&mut self, cx: &mut Context<Self>) {
        let cwd = match &mut self.works.mode {
            Mode::Draft(draft) => {
                let Some(cwd) = draft.cwd().cloned() else {
                    return;
                };
                if draft.branches_for.as_ref() == Some(&cwd) {
                    return;
                }
                draft.branches_for = Some(cwd.clone());
                draft.branches.clear();
                draft.base_branch = None;
                draft.site = None;
                draft.repo = None;
                draft.branch_pick = 0;
                cwd
            }
            _ => return,
        };
        cx.spawn(async move |this, cx| {
            let target = cwd.clone();
            let (branches, repo) = cx
                .background_spawn(async move {
                    let repo = worktree::Repo::find(&target).map(|r| r.dirty);
                    (worktree::list_branches(&target), repo)
                })
                .await;
            this.update(cx, |this, cx| {
                if let Mode::Draft(draft) = &mut this.works.mode
                    && draft.branches_for.as_ref() == Some(&cwd)
                {
                    if branches.is_empty() {
                        draft.base_branch = None;
                    }
                    draft.repo = repo;
                    draft.branches = branches;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn fetch_draft_branches(&mut self, cx: &mut Context<Self>) {
        let cwd = match &mut self.works.mode {
            Mode::Draft(draft) => {
                if draft.fetching_branches {
                    return;
                }
                let Some(cwd) = draft.cwd().cloned() else {
                    return;
                };
                draft.fetching_branches = true;
                cwd
            }
            _ => return,
        };
        self.works.calm();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let target = cwd.clone();
            let result = cx
                .background_spawn(async move {
                    worktree::fetch(&target)?;
                    Ok::<_, anyhow::Error>(worktree::list_branches(&target))
                })
                .await;
            this.update(cx, |this, cx| {
                if let Mode::Draft(draft) = &mut this.works.mode
                    && draft.branches_for.as_ref() == Some(&cwd)
                {
                    draft.fetching_branches = false;
                    match result {
                        Ok(branches) => {
                            draft.branches = branches;
                            draft.branch_pick = 0;
                        }
                        Err(e) => {
                            this.works.warning =
                                Some(Alert::failed(format!("원격 브랜치 새로고침 실패: {e:#}")));
                        }
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// 폴더를 고르다 그만두면 하위 피커에서는 폴더 목록으로, 폴더 목록에서는 글 고치기로 돌아간다.
    pub(crate) fn leave_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Mode::Draft(draft) = &mut self.works.mode else {
            return false;
        };
        if draft.panel != DraftPanel::Folders {
            draft.panel = DraftPanel::Folders;
            self.clear_input(window, cx);
            return true;
        }
        let prompt = std::mem::take(&mut draft.prompt);
        self.works.mode = Mode::Compose;
        self.type_text(&prompt, window, cx);
        true
    }

    pub(crate) fn pick_folder(
        &mut self,
        _: &PickFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.in_flows() {
            self.edit_flow_file(cx);
            return;
        }
        if self.in_draft() {
            let receiver = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("작업할 폴더 선택".into()),
            });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(Some(mut paths))) = receiver.await else {
                    return;
                };
                let Some(path) = paths.drain(..).next() else {
                    return;
                };
                this.update_in(cx, |this, window, cx| {
                    this.select_draft_folder(path, window, cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }
        if !matches!(self.purpose(), Purpose::Instruct | Purpose::Bot) {
            return;
        }
        let base_cwd = if self.purpose() == Purpose::Instruct {
            self.selected_node()
                .and_then(|n| n.cwd.as_deref())
                .map(PathBuf::from)
        } else {
            None
        };
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("첨부할 파일 선택".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                let tokens: Vec<String> = paths
                    .into_iter()
                    .map(|p| match &base_cwd {
                        Some(cwd) => match p.strip_prefix(cwd) {
                            Ok(rel) => format!("@{}", rel.display()),
                            Err(_) => format!("@{}", p.display()),
                        },
                        None => format!("@{}", p.display()),
                    })
                    .collect();
                let current = this.input.read(cx).text().to_owned();
                let sep = if current.is_empty() || current.ends_with(char::is_whitespace) {
                    ""
                } else {
                    " "
                };
                let next = format!("{current}{sep}{} ", tokens.join(" "));
                this.input
                    .update(cx, |input, cx| input.set_text(&next, window, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn pick_model_panel(
        &mut self,
        _: &PickModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Mode::Draft(draft) = &mut self.works.mode else {
            self.open_tune(1, window, cx);
            return;
        };
        draft.panel = if draft.panel == DraftPanel::Models {
            DraftPanel::Folders
        } else {
            DraftPanel::Models
        };
        draft.model_pick = 0;
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn pick_branch_panel(
        &mut self,
        _: &PickBranch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Mode::Draft(draft) = &mut self.works.mode else {
            return;
        };
        if draft.panel == DraftPanel::Branches {
            draft.panel = DraftPanel::Folders;
            self.clear_input(window, cx);
            cx.notify();
            return;
        }
        if draft.branches.is_empty() {
            self.works.warning = Some("git 저장소 폴더를 먼저 고르세요".into());
            cx.notify();
            return;
        }
        draft.panel = DraftPanel::Branches;
        draft.branch_pick = 0;
        self.clear_input(window, cx);
        cx.notify();
    }

    fn select_draft_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        settings.remember_folder(&path);
        self.keep(settings, cx);
        if let Mode::Draft(draft) = &mut self.works.mode {
            draft.known.retain(|p| p != &path);
            draft.known.insert(0, path);
            draft.folders = draft.known.clone();
            draft.create_path = None;
            draft.folder = 0;
            draft.panel = DraftPanel::Folders;
            draft.base_branch = None;
            draft.branches_for = None;
        }
        self.clear_input(window, cx);
        self.load_draft_branches(cx);
    }

    fn create_draft_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = std::fs::create_dir_all(&path) {
            self.works.warning = Some(Alert::failed(format!("폴더를 만들지 못함: {e}")));
            cx.notify();
            return;
        }
        self.works.calm();
        self.select_draft_folder(path, window, cx);
        cx.notify();
    }

    fn draft_model_candidates(&self) -> Vec<(usize, &Choice)> {
        let needle = self.input_query();
        self.usable()
            .into_iter()
            .filter(|(_, m)| {
                needle.is_empty()
                    || m.provider.name().to_lowercase().contains(needle)
                    || m.name.to_lowercase().contains(needle)
                    || m.model.to_lowercase().contains(needle)
            })
            .collect()
    }

    fn draft_branch_candidates(&self) -> Vec<Branch> {
        let Mode::Draft(draft) = &self.works.mode else {
            return Vec::new();
        };
        let needle = self.input_query();
        draft
            .branches
            .iter()
            .filter(|b| needle.is_empty() || b.name.to_lowercase().contains(needle))
            .cloned()
            .collect()
    }

    fn choose_draft_model(
        &mut self,
        model_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(choice) = self.works.models.get(model_index) {
            self.works.model = model_index;
            self.works.effort = choice.default_effort();
        }
        if let Mode::Draft(draft) = &mut self.works.mode {
            draft.reason = None;
            draft.unfit = false;
            draft.panel = DraftPanel::Folders;
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    fn choose_draft_branch(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Mode::Draft(draft) = &mut self.works.mode {
            draft.base_branch = Some(name);
            draft.site = Some(Site::Apart);
            draft.panel = DraftPanel::Folders;
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn find_folders(&mut self, query: &str) {
        if let Mode::Draft(draft) = &mut self.works.mode {
            match draft.panel {
                DraftPanel::Folders => {
                    let home = std::env::home_dir().unwrap_or_default();
                    draft.folders = session::folders(query, &draft.known, &home);
                    let expanded = match query.strip_prefix('~') {
                        Some(rest) => Some(home.join(rest.trim_start_matches('/'))),
                        None if query.starts_with('/') => Some(PathBuf::from(query)),
                        None => None,
                    };
                    draft.create_path = expanded
                        .filter(|p| p.is_absolute() && !p.exists() && p.file_name().is_some());
                    draft.folder = 0;
                }
                DraftPanel::Models => draft.model_pick = 0,
                DraftPanel::Branches => draft.branch_pick = 0,
                DraftPanel::Methods | DraftPanel::Grants | DraftPanel::Sites => {}
            }
        }
    }

    pub(crate) fn step_draft(&mut self, down: isize, right: isize, cx: &mut Context<Self>) {
        let panel = match &self.works.mode {
            Mode::Draft(draft) => draft.panel,
            _ => return,
        };
        match panel {
            DraftPanel::Folders => {
                let next = self.next_model(self.works.model, right);
                let works = &mut self.works;
                let mut folder_changed = false;
                if let Mode::Draft(draft) = &mut works.mode {
                    if right != 0 {
                        draft.reason = None;
                        draft.unfit = false;
                    }
                    let count = draft.folders.len() + usize::from(draft.create_path.is_some());
                    let last = count.saturating_sub(1);
                    let before = draft.folder;
                    draft.folder = draft.folder.saturating_add_signed(down).min(last);
                    folder_changed = draft.folder != before;
                }
                if let Some(next) = next.filter(|_| right != 0) {
                    works.model = next;
                    works.effort = works.models[works.model].default_effort();
                }
                if folder_changed {
                    self.load_draft_branches(cx);
                }
            }
            DraftPanel::Models => {
                let count = self.draft_model_candidates().len();
                if let Mode::Draft(draft) = &mut self.works.mode {
                    let last = count.saturating_sub(1);
                    draft.model_pick = draft.model_pick.saturating_add_signed(down).min(last);
                }
                if right != 0 {
                    self.next_effort();
                }
            }
            DraftPanel::Branches => {
                let count = self.draft_branch_candidates().len();
                if let Mode::Draft(draft) = &mut self.works.mode {
                    let last = count.saturating_sub(1);
                    draft.branch_pick = draft.branch_pick.saturating_add_signed(down).min(last);
                }
            }
            DraftPanel::Methods | DraftPanel::Grants | DraftPanel::Sites => self.step_manner(down),
        }
    }

    /// 자주 바꾸지 않는 선택을 펴거나 접는다.
    pub(crate) fn show_more(&mut self, _: &MoreOptions, _: &mut Window, cx: &mut Context<Self>) {
        if let Mode::Draft(draft) = &mut self.works.mode {
            draft.more = !draft.more;
            cx.notify();
        }
    }

    pub(crate) fn draft_tab(&mut self, cx: &mut Context<Self>) {
        if matches!(&self.works.mode, Mode::Draft(d) if d.panel == DraftPanel::Branches) {
            self.fetch_draft_branches(cx);
        } else {
            self.next_effort();
        }
    }

    pub(crate) fn next_effort(&mut self) {
        if let Some(model) = self.works.models.get(self.works.model) {
            self.works.effort = (self.works.effort + 1) % model.efforts.len().max(1);
            if let Mode::Draft(draft) = &mut self.works.mode {
                draft.reason = None;
            }
        }
    }

    pub(crate) fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = match &self.works.mode {
            Mode::Draft(draft) => draft.panel,
            _ => return,
        };
        if matches!(
            panel,
            DraftPanel::Methods | DraftPanel::Grants | DraftPanel::Sites
        ) {
            self.choose_manner(window, cx);
            return;
        }
        if panel == DraftPanel::Models {
            let picked = {
                let Mode::Draft(draft) = &self.works.mode else {
                    return;
                };
                self.draft_model_candidates()
                    .get(draft.model_pick)
                    .map(|(i, _)| *i)
            };
            if let Some(index) = picked {
                self.choose_draft_model(index, window, cx);
            }
            return;
        }
        if panel == DraftPanel::Branches {
            let picked = {
                let Mode::Draft(draft) = &self.works.mode else {
                    return;
                };
                self.draft_branch_candidates()
                    .get(draft.branch_pick)
                    .map(|b| b.name.clone())
            };
            if let Some(name) = picked {
                self.choose_draft_branch(name, window, cx);
            }
            return;
        }
        let create = match &self.works.mode {
            Mode::Draft(draft) if draft.folder == 0 => draft.create_path.clone(),
            _ => None,
        };
        if let Some(path) = create {
            self.create_draft_folder(path, window, cx);
            return;
        }
        if matches!(&self.works.mode, Mode::Draft(draft) if !draft.alone()) {
            self.plan_work(&PlanWork, window, cx);
            return;
        }
        // 폴더를 다 살피기 전에 눌렀을 수 있고, 그사이 바뀌었을 수도 있다.
        let folder = match &self.works.mode {
            Mode::Draft(draft) => draft.cwd().cloned(),
            _ => None,
        };
        let repo = folder.and_then(|f| worktree::Repo::find(&f));
        if let Mode::Draft(draft) = &mut self.works.mode {
            draft.repo = repo.map(|r| r.dirty);
            if draft.unfit {
                self.works.warning = Some(UNFIT.into());
                return;
            }
            if draft.cwd().is_none() || self.works.models.is_empty() {
                self.works.warning = Some("일할 폴더를 고르세요".into());
                return;
            }
        }
        let Some(site) = self.settle_site(window, cx) else {
            return;
        };
        let works = &self.works;
        let Mode::Draft(draft) = &works.mode else {
            return;
        };
        let (Some(cwd), Some(model)) = (draft.cwd(), works.models.get(works.model)) else {
            return;
        };
        let task = Later {
            id: jiff::Timestamp::now().as_nanosecond().to_string(),
            spec: Spec {
                provider: model.provider,
                model: Some(model.model.clone()),
                effort: model.efforts.get(works.effort).cloned(),
                cwd: cwd.clone(),
                resume: None,
                prompt: draft.prompt.clone(),
                read_only: false,
                grant: draft.grant,
                wide: works.settings.wide,
            },
            goal: draft.prompt.clone(),
            auto: draft.reason.is_some() && works.settings.model.is_none(),
            review: draft.review.clone(),
            qa: draft.qa.clone(),
            bot: draft.bot.clone(),
            check: None,
        };
        let from = draft.base_branch.clone();
        let mut settings = works.settings.clone();
        settings.remember_folder(&task.spec.cwd);
        self.keep(settings, cx);
        match site {
            Site::After => self.put_off(task, window, cx),
            Site::Apart => {
                self.run_apart(task, from.unwrap_or_else(|| "HEAD".into()), window, cx);
            }
            _ => {
                let folder = task.spec.cwd.clone();
                self.run_task(task, &folder, Some(window), cx);
            }
        }
    }

    pub(crate) fn launch(
        &mut self,
        spec: Spec,
        auto: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let (key, address) = self.open_session(spec, auto, cx)?;
        self.works.mode = Mode::Browse;
        self.works.scroll = ScrollHandle::new();
        self.clear_input(window, cx);
        self.selected = Some(address);
        self.detail = Detail::Open;
        self.refresh(cx);
        if let Some(index) = self.selected_index() {
            self.reveal(index, window, cx);
        }
        Some(key)
    }

    pub(crate) fn open_session(
        &mut self,
        spec: Spec,
        auto: bool,
        cx: &mut Context<Self>,
    ) -> Option<(usize, String)> {
        let works = &mut self.works;
        let key = works.next;
        let sink = Self::line(key, 0, cx);
        let agent = match (works.launch)(&spec, sink) {
            Ok(agent) => agent,
            Err(e) => {
                works.warning = Some(Alert::failed(format!("시작하지 못함: {e:#}")));
                cx.notify();
                return None;
            }
        };
        works.next += 1;
        let address = match &spec.resume {
            Some(id) => format!("{}:{id}", spec.provider.name()),
            None => format!("new:{key}"),
        };
        let task = spec.prompt.clone();
        let mut record = Record::new(spec, address.clone());
        // 이어받은 대화는 앞의 내용부터 이어 보여준다.
        if let Some((_, mut lines)) = self.history.take_if(|(a, _)| *a == address) {
            lines.append(&mut record.lines);
            record.lines = lines;
        }
        let mut work = Work::new(key, agent, record, task);
        work.auto = auto;
        works.list.push(work);
        Some((key, address))
    }

    /// CLI가 알리는 것을 그 세션의 `life`번째 프로세스의 말로 받는다.
    pub(crate) fn line(key: usize, life: usize, cx: &mut Context<Self>) -> Sink {
        let (sender, mut updates) = mpsc::unbounded();
        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.next().await {
                let heard = this.update(cx, |this, cx| {
                    if this.works.by_key(key).is_some_and(|w| w.life == life) {
                        this.apply(key, update, cx);
                    }
                });
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
        Box::new(move |update| {
            // 화면이 먼저 닫혔으면 받을 곳이 없다.
            sender.unbounded_send(update).ok();
        })
    }

    /// 옛 세션의 메모와 3계층 체크포인트를 새 세션에 넘긴다. 연결, 완료 확인, 지난 대화도 함께 옮긴다.
    fn hand_over(&mut self, key: usize, message: String, cx: &mut Context<Self>) {
        let memo = self
            .works
            .by_key(key)
            .and_then(|w| match w.record.lines.last() {
                Some(Line::Agent(memo)) => Some(memo.clone()),
                _ => None,
            });
        let Some(memo) = memo else {
            self.works.warning = Some("인계 메모를 받지 못해 기존 세션에 그대로 보냄".into());
            if let Some(work) = self.works.by_key_mut(key) {
                work.post(&message);
            }
            return;
        };
        self.hand_over_with_memo(key, message, Some(memo), cx);
    }

    fn hand_over_with_memo(
        &mut self,
        key: usize,
        message: String,
        memo: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(work) = self.works.by_key(key) else {
            return;
        };
        let (old, auto) = (work.record.address.clone(), work.auto);
        let task = work.task.clone();
        let (seat, member) = (work.seat.clone(), work.member.clone());
        let base_spec = work.record.spec.clone();
        let current_model = work.record.spec.model.clone().or(work.record.model.clone());
        let lines = work.record.lines.clone();

        let mut spec = Spec {
            resume: None,
            model: current_model,
            prompt: String::new(),
            ..base_spec
        };
        if spec.effort.is_none() {
            spec.effort = self.vitals.get(&old).and_then(|v| v.effort.clone());
        }
        let mut note = "새 세션으로 넘어옴".to_owned();
        // "계속해줘" 같은 말만 보면 어려운 일이 약한 모델로 갈 수 있다.
        let (first, last) = (
            self.works.rules.guess(&task),
            self.works.rules.guess(&message),
        );
        let mut need = if last.duty > first.duty {
            last.clone()
        } else {
            first.clone()
        };
        need.topics = first.topics.union(&last.topics).copied().collect();
        if auto && let Some(route) = self.choose(&need) {
            let choice = &self.works.models[route.model];
            spec.provider = choice.provider;
            spec.model = Some(choice.model.clone());
            spec.effort = choice.efforts.get(route.effort).cloned();
            note = format!("{note}. {}", route.reason);
        }

        let mut constraints = Vec::new();
        let latest_check = self.checks.get(&old).map(|check| {
            let status = match &check.state {
                CheckState::Running(_) => "실행 중",
                CheckState::Stale => "재실행 대기",
                CheckState::Broken(_) => "오류",
                CheckState::Done(o) if o.passed() => "통과",
                CheckState::Done(_) => "실패",
            };
            constraints.push(format!("완료 확인 명령: `{}`", check.command));
            format!("`{}` ({status})", check.command)
        });
        let run_summary = self
            .run_now()
            .map(|r| format!("{} ({}단계)", r.plan.task, r.parts.len()));
        let handoff_spec = HandoffSpec {
            from_session: old.clone(),
            next_model: spec.model.clone(),
            immutable_goal: task.clone(),
            constraints,
            cwd: spec.cwd.clone(),
            git: ledger::collect_git_facts(&spec.cwd),
            run_summary,
            latest_check,
            soft_memo: memo,
            next_message: message.clone(),
        };
        let (prompt, record) =
            ledger::build_handoff(self.runs.ledger_root().as_deref(), &handoff_spec);
        spec.prompt = prompt;

        let Some((new, address)) = self.open_session(spec, auto, cx) else {
            // 새 세션을 못 띄웠으면 하던 세션을 남겨 둔다.
            if let Some(work) = self.works.by_key_mut(key) {
                work.post(&message);
            }
            return;
        };
        if let Some(mut record) = record {
            record.to_session = address.clone();
            let detail = record.file_path.display().to_string();
            let id = record.id.clone();
            self.runs.record_handoff(&record);
            self.runs.record_event(
                "handoff",
                &old,
                &address,
                &format!("3계층 체크포인트 인계 ({id})"),
                &detail,
            );
            self.runs.refresh_ledger_file();
            note = format!("{note} · 체크포인트 저장됨");
        }
        if let Some(work) = self.works.by_key_mut(new) {
            work.record.lines = lines;
            work.record.push(Line::Tool(note));
            work.task = task;
            work.seat = seat;
            work.member = member;
        }
        for (from, to) in &mut self.works.links {
            for end in [from, to] {
                if *end == key {
                    *end = new;
                }
            }
        }
        if let Some(check) = self.checks.remove(&old) {
            self.checks.insert(address.clone(), check);
        }
        self.move_review(&old, &address);
        if let Some(work) = self.works.remove(key) {
            work.agent.close();
        }
        if self.selected.as_ref() == Some(&old) {
            self.selected = Some(address);
        }
    }

    /// 사람 대신 앱이 정할 수 있는 요청이면 그 답과 이유. 없으면 사람이 정한다.
    pub(crate) fn own_answer(&self, key: usize, ask: &Ask) -> Option<(bool, &'static str)> {
        const FITS: &str = "워크플로우에서 정한 범위라 앱이 허용함";
        const GRANTED: &str = "고른 권한 안이라 앱이 허용함";
        let work = self.works.by_key(key)?;
        let spec = &work.record.spec;
        let cwd = &spec.cwd;
        let granted = || {
            let fits = ask.harmless(spec.grant.auto(), cwd);
            fits.then_some((true, GRANTED))
        };
        let Some(seat) = work.seat.as_ref() else {
            return granted();
        };
        if !self.may_not_act(seat) {
            if self.run_of(seat).is_some_and(|r| r.origin.is_none()) {
                return granted();
            }
            self.may_allow(seat, ask, cwd).then_some((true, FITS))
        } else if self.may_look(seat, ask, cwd) {
            Some((true, FITS))
        } else {
            Some((false, "읽기만 하는 단계라 앱이 거부함"))
        }
    }

    pub(crate) fn apply(&mut self, key: usize, update: Update, cx: &mut Context<Self>) {
        let ended = update == Update::Idle;
        let answer = match &update {
            Update::Ask(ask) => self
                .own_answer(key, ask)
                .map(|(yes, why)| (ask.id.clone(), yes, format!("{why}: {}", ask.title))),
            _ => None,
        };
        let waits = match &update {
            Update::Ask(ask) if answer.is_none() => {
                let chooses = matches!(ask.wants, Wants::Choose(_));
                let how = if chooses { "답을" } else { "허락을" };
                Some((how, ask.title.clone()))
            }
            _ => None,
        };
        let answered_by = match &update {
            Update::Model(model) => Some(model.clone()),
            Update::Started { model, .. } => model.clone(),
            _ => None,
        };
        let now = cx.background_executor().now();
        let Some(work) = self.works.by_key_mut(key) else {
            return;
        };
        work.touched = Some(now);
        let place = work.seat.clone();
        let (before, old) = (work.record.fact(), work.record.address.clone());
        work.record.apply(update);
        if let Some((id, yes, note)) = answer {
            work.agent.answer(&id, yes);
            work.record.apply(Update::Settled(id));
            work.record.push(Line::Tool(note));
        }
        let run = place.as_ref().filter(|_| waits.is_some());
        let run = run.and_then(|p| self.run_of(p)?.origin.as_ref());
        if let (Some(origin), Some((how, what))) = (run, waits) {
            let title = format!("{} #{}: {how} 기다림", origin.name, origin.number);
            self.tell_person(&old, title, what, cx);
        }
        let Some(work) = self.works.by_key_mut(key) else {
            return;
        };
        if !matches!(work.record.state, State::Starting | State::Failed) {
            for text in std::mem::take(&mut work.waiting) {
                work.agent.send(&text);
            }
        }
        let address = work.record.address.clone();
        if address != old {
            self.move_review(&old, &address);
        }
        let Some(work) = self.works.by_key_mut(key) else {
            return;
        };
        if address != old
            && let Some(check) = self.checks.remove(&old)
        {
            self.checks.insert(address, check);
        }
        if ended && work.renew {
            work.rest();
        }
        let handoff = if ended { work.handoff.take() } else { None };
        let stopped = work.interrupted && handoff.is_some();
        let handoff = handoff.filter(|_| !work.interrupted);
        let over = ended || work.record.state == State::Failed;
        let judged = over && self.session_judged(key, cx);
        let Some(work) = self.works.by_key_mut(key) else {
            return;
        };
        if judged {
            self.judged.insert(work.record.address.clone());
        }
        let relays = ended && !work.interrupted && handoff.is_none() && !judged;
        let changed = work.record.fact() != before;
        let answered = work
            .seat
            .clone()
            .filter(|_| relays)
            .map(|seat| (seat, last_answer(&work.record.lines)));
        // 자리를 비워 두어야 같은 세션의 끝을 두 번 알리지 않는다.
        let left = if work.record.state == State::Failed {
            work.seat.take()
        } else {
            None
        };
        let left = left.map(|seat| (seat, last_answer(&work.record.lines)));
        // 메모를 쓰다가 세션이 끝나면 넘길 곳이 없다. 끝난 이유를 읽은 뒤에 적는다.
        let lost = work.record.state == State::Failed && work.handoff.take().is_some();
        if lost {
            let note = "인계 메모를 쓰다가 세션이 끝나 마지막 메시지를 넘기지 못함";
            work.record.push(Line::Error(note.into()));
        }
        let undelivered =
            work.record.state == State::Failed && !std::mem::take(&mut work.waiting).is_empty();
        if undelivered {
            let note = "세션이 시작하지 못해 미리 보낸 지시를 전달하지 못함";
            work.record.push(Line::Error(note.into()));
        }
        if self.selected.as_ref() == Some(&old) {
            self.selected = Some(work.record.address.clone());
            self.follow();
        }
        if stopped {
            self.works.warning = Some(Alert::info("넘기기를 멈춤. 마지막 메시지는 보내지 않음"));
        }
        if lost {
            self.works.warning = Some(Alert::failed(
                "세션이 끝나 마지막 메시지를 넘기지 못함. 글은 그 세션의 대화에 있음",
            ));
        }
        if undelivered {
            self.works.warning = Some(Alert::failed(
                "세션이 시작하지 못해 미리 보낸 지시를 전달하지 못함. 글은 그 세션의 대화에 있음",
            ));
        }
        if relays {
            let ledger_root = self.runs.ledger_root();
            let packets = self.works.relay(key, ledger_root.as_deref());
            if !packets.is_empty() {
                for packet in &packets {
                    self.runs.record_packet(packet);
                    self.runs.record_event(
                        "relay_packet",
                        &packet.sender,
                        &packet.receiver,
                        &format!("긴 릴레이 패킷화 ({})", packet.id),
                        &packet.file_path.display().to_string(),
                    );
                }
                self.runs.refresh_ledger_file();
            }
        }
        let changed = changed || handoff.is_some();
        if let Some(message) = handoff {
            self.hand_over(key, message, cx);
        }
        if let (Some(place), Some(model)) = (place, answered_by) {
            self.seat_replied(&place, model);
        }
        if let Some((seat, answer)) = answered {
            self.seat_answered(&seat, answer, cx);
        }
        if let Some((seat, reason)) = left {
            let reason = reason.err().unwrap_or_else(|| "세션이 끝남".into());
            self.seat_left(&seat, reason, false, cx);
        }
        // 글이 흐르는 동안에는 그래프를 다시 계산하지 않는다.
        if changed || relays || judged {
            self.refresh(cx);
        }
        cx.notify();
    }

    /// 맨 아래를 보고 있을 때만 새 글을 따라간다.
    fn follow(&self) {
        let scroll = &self.works.scroll;
        if -scroll.offset().y + px(60.0) >= scroll.max_offset().y {
            scroll.scroll_to_bottom();
        }
    }

    pub(crate) fn send_to_work(
        &mut self,
        address: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(key) = self
            .works
            .list
            .iter()
            .find(|w| w.record.address == address)
            .map(|w| w.key)
        else {
            return false;
        };
        self.person_spoke(address);
        let settings = self.works.settings.clone();
        if let Some(work) = self.works.by_key_mut(key) {
            work.send(text, &settings);
        }
        self.refresh(cx);
        true
    }

    pub(crate) fn take_over_and_send(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.instruct(text, window, cx);
    }

    fn instruct(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(addr) = self.selected.clone() {
            self.drafts.remove(&addr);
        }
        self.record_sent(&text);
        if let Some(address) = self.selected.clone() {
            self.person_spoke(&address);
        }
        if let Some(key) = self.selected_work().map(|w| w.key) {
            let settings = self.works.settings.clone();
            if let Some(work) = self.works.by_key_mut(key) {
                work.send(&text, &settings);
            }
            self.works.scroll.scroll_to_bottom();
            self.clear_input(window, cx);
            self.refresh(cx);
            return;
        }
        let Some((node, provider, id)) = self.resumable() else {
            return;
        };
        let Some(cwd) = node.cwd.as_ref().map(PathBuf::from) else {
            self.works.warning = Some(Alert::failed("폴더를 알 수 없어 이어받지 못함"));
            return;
        };
        let address = node.address.clone();
        let full = full_percent(self.vital(node).usage, &self.works.settings);
        let handoff = full.map(|percent| (percent, text.clone()));
        let grant = self.works.settings.grant;
        let spec = Spec {
            provider,
            model: None,
            effort: None,
            cwd,
            resume: Some(id.to_owned()),
            prompt: full.map_or(text, |_| HANDOFF.to_owned()),
            read_only: false,
            grant,
            wide: self.works.settings.wide,
        };
        let mut detail = vec![
            "원래 터미널의 세션을 끝내고 같은 대화를 여기서 이어 갑니다.".to_owned(),
            format!("권한은 설정의 ‘{}’입니다. {}.", grant.name(), grant.about()),
        ];
        if let Some(percent) = full {
            detail.push(format!(
                "컨텍스트가 {percent}% 차서 메모를 받은 뒤 새 세션에 넘깁니다."
            ));
        }
        detail.extend(self.end_effects());
        self.works.mode = Mode::Confirm(Confirm {
            act: None,
            go: None,
            title: format!("이어받기: {}", node_name(node)),
            detail,
            word: None,
            own: Vec::new(),
            scope: None,
            end: None,
            forget: false,
            jobs: vec![
                Job::CheckResume {
                    address: address.clone(),
                },
                Job::End {
                    address,
                    pid: node.pid,
                },
            ],
            resume: Some(spec),
            handoff,
            hide: Vec::new(),
            note: None,
            diff: None,
        });
        self.clear_input(window, cx);
    }

    /// 선택한 세션을 끝내면 함께 벌어지는 일
    fn end_effects(&self) -> Vec<String> {
        let Some(node) = self.selected_node() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if ["busy", "active", "active?", "waiting"].contains(&node.state.as_str()) {
            effects.push("하던 일이 중간에 끊깁니다.".to_owned());
        }
        let shared: Vec<String> = self
            .layout
            .nodes
            .iter()
            .filter(|n| node.pid.is_some() && n.node.pid == node.pid)
            .filter(|n| n.node.address != node.address)
            .map(|n| node_name(&n.node))
            .collect();
        if !shared.is_empty() {
            effects.push(format!(
                "같은 프로세스를 쓰는 세션 {}개도 함께 끝납니다: {}",
                shared.len(),
                shared.join(", ")
            ));
        }
        effects
    }

    pub(crate) fn finish(&mut self, _: &Finish, window: &mut Window, cx: &mut Context<Self>) {
        if self.browsing() && !self.picked.is_empty() {
            self.confirm_picked(false, window, cx);
            return;
        }
        let in_app = self.selected_node().filter(|n| self.in_app(n));
        let Some(node) = in_app.filter(|_| self.can_finish()) else {
            self.confirm_end(false, window, cx);
            return;
        };
        let address = node.address.clone();
        if matches!(tone(&node.state), Tone::Active | Tone::Attention) {
            self.works.warning = Some("다른 앱에서 일하는 중. 멈추려면 그 앱에서 멈추세요".into());
        } else {
            self.detail = Detail::Closed;
            self.works.warning = Some(Alert::info(
                "다른 앱이 연 세션이라 화면에서만 뺐습니다. 다시 일하면 나타납니다",
            ));
            self.hide(vec![address], cx);
        }
        cx.notify();
    }

    pub(crate) fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.purpose() == Purpose::Plan {
            self.remove_step(cx);
            return;
        }
        if self.browsing() && !self.picked.is_empty() {
            self.confirm_picked(true, window, cx);
            return;
        }
        if self.browsing() && self.selected_node().is_some_and(|n| self.in_app(n)) {
            self.works.warning = Some("다른 앱이 연 세션이라 그 앱에서 지워야 합니다".into());
            cx.notify();
            return;
        }
        if self.purpose() == Purpose::Run {
            self.ask_end(End::Discard, cx);
            return;
        }
        if self.purpose() == Purpose::Proofs {
            self.ask_forget(cx);
            return;
        }
        if self.in_crew() {
            self.delete_in_crew(window, cx);
            return;
        }
        if self.is_flow_purpose() {
            self.delete_in_flows(window, cx);
            return;
        }
        self.confirm_end(true, window, cx);
    }

    /// 끝내도 되는 세션. 일하는 세션을 띄웠거나 지휘하는 세션은 쉬고 있어도 뺀다.
    fn finished(&self, scope: Scope) -> Vec<&Node> {
        let nodes = &self.layout.nodes;
        let mut needed: Vec<bool> = nodes
            .iter()
            .map(|n| {
                let progress = self.progress(&n.node);
                use Progress::{Checking, Doubtful, Failed, Waiting, Working};
                matches!(progress, Working | Waiting | Checking | Failed | Doubtful)
                    || self.troubles.contains_key(&n.node.address)
                    || self.on_duty(&n.node.address)
            })
            .collect();
        for link in &self.layout.links {
            if link.kind == LinkKind::Asks {
                needed[link.from] = true;
                needed[link.to] = true;
            }
        }
        loop {
            let mut changed = false;
            for link in &self.layout.links {
                let holds = !matches!(link.kind, LinkKind::Messaged);
                if holds && needed[link.to] && !needed[link.from] {
                    needed[link.from] = true;
                    changed = true;
                }
                let waits = matches!(link.kind, LinkKind::Relays | LinkKind::Asks);
                if waits && needed[link.from] && !needed[link.to] {
                    needed[link.to] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let done = |i: usize| {
            let node = &nodes[i].node;
            let fits = match self.progress(node) {
                Progress::Passed => true,
                Progress::Answered => scope == Scope::Resting,
                Progress::Other => scope == Scope::Resting && node.state == "idle",
                _ => false,
            };
            let own = self.record(&node.address).is_some();
            let external = control::session_id(&node.address).is_some() && node.pid.is_some()
                || self.in_app(node);
            fits && !needed[i] && !self.on_duty(&node.address) && (own || external)
        };
        let indices = 0..nodes.len();
        let done: Vec<bool> = indices.clone().map(done).collect();
        // 프로세스를 함께 쓰는 다른 세션까지 끝나지 않게 한다.
        let shared = |i: usize| {
            let pid = nodes[i].node.pid;
            pid.is_some()
                && indices
                    .clone()
                    .any(|o| !done[o] && nodes[o].node.pid == pid)
        };
        indices
            .clone()
            .filter(|&i| done[i] && !shared(i))
            .map(|i| &nodes[i].node)
            .collect()
    }

    fn clean_jobs(&self, nodes: &[&Node]) -> (Vec<usize>, Vec<Job>) {
        let mut own = Vec::new();
        let mut jobs = Vec::new();
        for node in nodes {
            let mut works = self.works.list.iter();
            match works.find(|w| w.record.address == node.address) {
                Some(work) => own.push(work.key),
                None if self.in_app(node) => {}
                None => jobs.push(Job::End {
                    address: node.address.clone(),
                    pid: node.pid,
                }),
            }
        }
        (own, jobs)
    }

    pub(crate) fn empty_clean(&self) -> bool {
        matches!(
            &self.works.mode,
            Mode::Confirm(confirm)
                if confirm.scope == Some(Scope::Passed)
                    && confirm.own.is_empty()
                    && confirm.jobs.is_empty()
                    && confirm.hide.is_empty()
        )
    }

    pub(crate) fn can_clean_up(&self) -> bool {
        self.browsing() && !self.finished(Scope::Resting).is_empty()
    }

    pub(crate) fn clean_up(&mut self, _: &CleanUp, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_clean_up() {
            return;
        }
        // 완료를 확인하지 않은 쉬는 세션으로 저절로 넘어가지 않는다.
        self.works.mode = Mode::Confirm(self.confirm_clean(Scope::Passed));
        self.clear_input(window, cx);
        cx.notify();
    }

    fn confirm_clean(&self, scope: Scope) -> Confirm {
        const SHOWN: usize = 10;
        let nodes = self.finished(scope);
        if scope == Scope::Passed && nodes.is_empty() {
            let resting = self.finished(Scope::Resting).len();
            let mut detail = vec!["명령으로 완료를 확인한 세션이 없습니다.".into()];
            if resting > 0 {
                detail.push(format!(
                    "완료를 확인하지 않은 쉬는 세션 {resting}개가 있습니다."
                ));
            }
            detail.push("일하는 중인 세션과 그 세션을 지휘하는 세션은 뺐습니다.".into());
            return Confirm {
                title: "완료 확인된 세션이 없음".into(),
                detail,
                scope: Some(Scope::Passed),
                ..Confirm::default()
            };
        }
        let (own, jobs) = self.clean_jobs(&nodes);
        let hide: Vec<String> = nodes
            .iter()
            .filter(|n| self.in_app(n))
            .map(|n| n.address.clone())
            .collect();
        let mut detail: Vec<String> = nodes
            .iter()
            .take(SHOWN)
            .map(|n| format!("{}  {}", self.progress_label(n), node_name(n)))
            .collect();
        if nodes.len() > SHOWN {
            detail.push(format!("그 밖에 {}개", nodes.len() - SHOWN));
        }
        if scope == Scope::Resting {
            detail.push("완료를 확인하지 않은 세션도 들어 있습니다.".into());
        }
        detail.push("일하는 중인 세션과 그 세션을 지휘하는 세션은 뺐습니다.".into());
        if !hide.is_empty() {
            detail.push(format!(
                "다른 앱이 연 세션 {}개는 끝내지 않고 화면에서만 뺍니다.",
                hide.len()
            ));
        }
        detail.push("대화 기록은 남아 있어 각 CLI에서 다시 열 수 있습니다.".into());
        let kind = match scope {
            Scope::Passed => "완료 확인된 세션",
            Scope::Resting => "쉬는 세션",
        };
        Confirm {
            act: None,
            go: None,
            title: format!("{kind} {}개 정리", nodes.len()),
            detail,
            word: None,
            own,
            jobs,
            resume: None,
            handoff: None,
            scope: Some(scope),
            end: None,
            forget: false,
            hide,
            note: None,
            diff: None,
        }
    }

    fn next_scope(&self) -> Option<Scope> {
        let Mode::Confirm(Confirm {
            scope: Some(scope), ..
        }) = &self.works.mode
        else {
            return None;
        };
        let next = match scope {
            Scope::Passed => {
                return (self.finished(Scope::Resting).len() > self.finished(Scope::Passed).len())
                    .then_some(Scope::Resting);
            }
            Scope::Resting => Scope::Passed,
        };
        (!self.finished(next).is_empty()).then_some(next)
    }

    pub(crate) fn other_scope(&self) -> Option<&'static str> {
        match self.other_end() {
            Some(End::Pull) => return Some("PR로 올리기"),
            Some(_) => return Some("내 폴더에 합치기"),
            None => {}
        }
        Some(match self.next_scope()? {
            Scope::Passed => "완료 확인된 세션만",
            Scope::Resting => "쉬는 세션도 포함",
        })
    }

    pub(crate) fn switch_scope(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(end) = self.other_end() {
            self.works.mode = Mode::Run;
            self.ask_end(end, cx);
            return true;
        }
        let next = self.next_scope();
        if let Some(scope) = next {
            self.works.mode = Mode::Confirm(self.confirm_clean(scope));
        }
        next.is_some()
    }

    fn confirm_end(&mut self, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        let allowed = if delete {
            self.can_delete()
        } else {
            self.can_finish()
        };
        let Some(node) = self.selected_node().filter(|_| allowed) else {
            return;
        };
        let own = self.selected_work().map(|w| w.key);
        let address = node.address.clone();
        let mut jobs = Vec::new();
        if own.is_none() {
            jobs.push(Job::End {
                address: address.clone(),
                pid: node.pid,
            });
        }
        let mut detail = self.end_effects();
        if delete {
            detail.push(match control::session_id(&address) {
                Some((Provider::Claude, _)) => "대화 기록을 휴지통으로 옮깁니다.".into(),
                Some((Provider::Agy, _)) => {
                    "대화 기록을 영구히 지웁니다. agy가 만든 산출물 폴더는 남습니다.".into()
                }
                _ => "대화 기록을 영구히 지웁니다.".into(),
            });
            jobs.push(Job::Delete { address });
        } else if !node.address.starts_with("term_") {
            detail.push("대화 기록은 남아 있어 각 CLI에서 다시 열 수 있습니다.".into());
        }
        let action = if delete { "지우기" } else { "끝내기" };
        self.works.mode = Mode::Confirm(Confirm {
            act: None,
            go: None,
            title: format!("{action}: {}", node_name(node)),
            detail,
            word: delete.then_some("삭제"),
            own: own.into_iter().collect(),
            jobs,
            resume: None,
            handoff: None,
            scope: None,
            end: None,
            forget: false,
            hide: Vec::new(),
            note: None,
            diff: None,
        });
        self.clear_input(window, cx);
        cx.notify();
    }

    fn confirm_picked(&mut self, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        const SHOWN: usize = 10;
        let selected_nodes: Vec<&Node> = self
            .layout
            .nodes
            .iter()
            .filter(|p| self.picked.contains(&p.node.address))
            .map(|p| &p.node)
            .collect();
        if selected_nodes.is_empty() {
            return;
        }
        let mut targets: Vec<&Node> = Vec::new();
        let mut skipped_in_app = 0_usize;
        let mut hide = Vec::new();
        for node in selected_nodes {
            if delete {
                if self.in_app(node) {
                    skipped_in_app += 1;
                } else if control::session_id(&node.address).is_some()
                    && (self.record(&node.address).is_some()
                        || control::can_end(&node.address, node.pid))
                {
                    targets.push(node);
                }
            } else if self.in_app(node) {
                hide.push(node.address.clone());
                targets.push(node);
            } else if self.record(&node.address).is_some()
                || control::can_end(&node.address, node.pid)
            {
                targets.push(node);
            }
        }
        if targets.is_empty() {
            self.works.warning = Some(if skipped_in_app > 0 {
                "선택한 세션은 모두 다른 앱 세션이라 그 앱에서 지워야 합니다".into()
            } else {
                "처리할 수 있는 선택한 세션이 없습니다".into()
            });
            cx.notify();
            return;
        }
        let (own, mut jobs) = self.clean_jobs(&targets);
        if delete {
            for node in &targets {
                jobs.push(Job::Delete {
                    address: node.address.clone(),
                });
            }
        }
        let mut detail: Vec<String> = targets
            .iter()
            .take(SHOWN)
            .map(|n| format!("{}  {}", self.progress_label(n), node_name(n)))
            .collect();
        if targets.len() > SHOWN {
            detail.push(format!("그 밖에 {}개", targets.len() - SHOWN));
        }
        if delete {
            detail.push("선택한 세션의 대화 기록까지 함께 지웁니다.".into());
            if skipped_in_app > 0 {
                detail.push(format!(
                    "다른 앱 세션 {skipped_in_app}개는 지울 수 없어 뺐습니다."
                ));
            }
        } else {
            if !hide.is_empty() {
                detail.push(format!(
                    "다른 앱 세션 {}개는 끝내지 않고 화면에서만 뺍니다.",
                    hide.len()
                ));
            }
            detail.push("대화 기록은 남아 있어 각 CLI에서 다시 열 수 있습니다.".into());
        }
        let action = if delete { "지우기" } else { "끝내기" };
        self.works.mode = Mode::Confirm(Confirm {
            act: None,
            go: None,
            title: format!("선택한 세션 {}개 {action}", targets.len()),
            detail,
            word: delete.then_some("삭제"),
            own,
            jobs,
            resume: None,
            handoff: None,
            scope: None,
            end: None,
            forget: false,
            hide,
            note: None,
            diff: None,
        });
        self.clear_input(window, cx);
        cx.notify();
    }

    fn proceed(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Mode::Confirm(Confirm {
            word: Some(word), ..
        }) = &self.works.mode
            && text != *word
        {
            self.works.warning = Some(format!("{word}라고 입력해야 진행됩니다").into());
            return;
        }
        if self.empty_clean() {
            self.works.warning =
                Some("완료 확인된 세션이 없음. 쉬는 세션까지 정리하려면 tab".into());
            return;
        }
        let Mode::Confirm(mut confirm) = std::mem::take(&mut self.works.mode) else {
            return;
        };
        self.picked.clear();
        self.clear_input(window, cx);
        if confirm.forget {
            self.works.warning = Some(match self.runs.forget_proofs() {
                Ok(()) => Alert::info("확인 기록을 지움"),
                Err(e) => Alert::failed(format!("확인 기록을 지우지 못함. {e:#}")),
            });
            return;
        }
        match confirm.act.take() {
            Some(Act::Remove(gone)) => return self.remove_gone(&gone, cx),
            Some(Act::Wire(wire)) => return self.do_wire(wire, cx),
            None => {}
        }
        if let Some((id, end)) = confirm.end {
            self.end_run(&id, end, cx);
            return;
        }
        if let Some(scope) = confirm.scope {
            // 목록을 읽는 사이 다시 일을 시작한 세션은 끝내지 않는다.
            let finished = self.finished(scope);
            let (own, jobs) = self.clean_jobs(&finished);
            let in_app: HashSet<String> = finished
                .iter()
                .filter(|n| self.in_app(n))
                .map(|n| n.address.clone())
                .collect();
            confirm.own.retain(|key| own.contains(key));
            confirm.jobs.retain(|job| jobs.contains(job));
            confirm.hide.retain(|address| in_app.contains(address));
        }
        if !confirm.hide.is_empty() {
            self.hide(std::mem::take(&mut confirm.hide), cx);
        }
        let own = confirm.own.iter();
        let closing: Vec<Work> = own.filter_map(|key| self.works.remove(*key)).collect();
        for work in &closing {
            work.agent.close();
        }
        for seat in closing.iter().filter_map(|w| w.seat.as_ref()) {
            self.seat_left(seat, "사람이 세션을 끝냄".into(), true, cx);
        }
        if confirm.resume.is_none() {
            self.detail = Detail::Closed;
            let own = closing.iter().map(|w| w.record.address.clone());
            let jobs = confirm.jobs.iter().filter_map(|job| match job {
                Job::End { address, .. } | Job::Delete { address } => Some(address.clone()),
                Job::CheckResume { .. } => None,
            });
            self.end_reviews(&own.chain(jobs).collect::<Vec<_>>());
        }
        self.refresh(cx);
        if confirm.jobs.is_empty() {
            return;
        }
        self.works.warning = Some(Alert::info(format!("{} 진행 중", confirm.title)));
        let perform = self.works.perform.clone();
        cx.spawn_in(window, async move |this, cx| {
            // 쓰고 있는 기록을 지우지 않도록 끝날 때까지 기다린다.
            let mut waited = Duration::ZERO;
            let step = Duration::from_millis(100);
            let mut result = Ok(());
            while closing.iter().any(|w| !w.agent.closed()) {
                if waited >= EXIT_LIMIT {
                    result = Err(anyhow::anyhow!("세션이 아직 끝나지 않음"));
                    break;
                }
                cx.background_executor().timer(step).await;
                waited += step;
            }
            if result.is_ok() {
                let jobs = confirm.jobs;
                result = cx
                    .background_spawn(async move {
                        if confirm.scope.is_none() {
                            return jobs.iter().try_for_each(|j| perform(j));
                        }
                        // 하나를 끝내지 못해도 나머지는 정리한다.
                        let failed: Vec<String> = jobs
                            .iter()
                            .filter_map(|j| Some(format!("{:#}", perform(j).err()?)))
                            .collect();
                        anyhow::ensure!(
                            failed.is_empty(),
                            "{}개 실패, {}",
                            failed.len(),
                            failed.join(", ")
                        );
                        Ok(())
                    })
                    .await;
            }
            this.update_in(cx, |this, window, cx| {
                this.works.calm();
                match (result, confirm.resume) {
                    (Err(e), _) => {
                        this.works.warning = Some(Alert::failed(format!(
                            "{}: 하지 못함. {e:#}",
                            confirm.title
                        )));
                    }
                    (Ok(()), Some(spec)) => {
                        let key = this.launch(spec, false, window, cx);
                        let work = key.and_then(|key| this.works.by_key_mut(key));
                        if let (Some(work), Some((percent, message))) = (work, confirm.handoff) {
                            work.record.lines.pop();
                            work.record.push(Line::You(message.clone()));
                            work.record.push(relay_note(percent));
                            work.handoff = Some(message);
                        }
                    }
                    (Ok(()), None) => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn connect(&mut self, _: &Connect, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_link() {
            self.start_link(window, cx);
            return;
        }
        if !self.can_connect() {
            return;
        }
        if let Some(from) = self.selected_work().map(|w| w.key) {
            self.works.mode = Mode::Connect { from };
            self.clear_input(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn connected_to_selected(&self) -> bool {
        match (&self.works.mode, self.selected_work()) {
            (Mode::Connect { from }, Some(to)) => self.works.links.contains(&(*from, to.key)),
            _ => false,
        }
    }

    fn toggle_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Connect { from } = self.works.mode else {
            return;
        };
        let Some(to) = self.selected_work().map(|w| w.key) else {
            self.works.warning = Some("Jihwi에서 시작했거나 이어받은 세션만 연결할 수 있음".into());
            return;
        };
        if !self.link(from, to) {
            return;
        }
        self.works.mode = Mode::Browse;
        self.clear_input(window, cx);
        self.refresh(cx);
    }

    /// 이어져 있으면 끊고, 아니면 잇는다. 이을 수 없으면 `false`다.
    pub(crate) fn link(&mut self, from: usize, to: usize) -> bool {
        if self.works.links.contains(&(from, to)) {
            self.works.links.retain(|link| *link != (from, to));
        } else if self.works.reaches(to, from) {
            self.works.warning = Some(if from == to {
                "결과를 받을 다른 세션을 고르세요".into()
            } else {
                "서로 되돌아오는 연결은 끝없이 돌 수 있어 만들지 않음".into()
            });
            return false;
        } else {
            self.works.links.push((from, to));
        }
        true
    }

    pub(crate) fn approve(&mut self, _: &Approve, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_inbox() {
            self.answer_inbox(true, window, cx);
            return;
        }
        if self.purpose() == Purpose::Run {
            self.settle_step(true, cx);
            return;
        }
        if self.in_flows() {
            self.settle_flow_step(true, cx);
            return;
        }
        let text = self.typed(cx).to_lowercase();
        if let Some(risk) = self.selected_ask().and_then(|a| a.risk.as_ref())
            && self.can_answer()
            && text != risk.to_lowercase()
        {
            self.works.warning =
                Some(format!("되돌리기 어려운 명령입니다. {risk} 입력 후 ⌘Y").into());
            cx.notify();
            return;
        }
        self.answer(true, window, cx);
    }

    pub(crate) fn deny(&mut self, _: &Deny, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_inbox() {
            self.answer_inbox(false, window, cx);
            return;
        }
        if self.purpose() == Purpose::Run {
            self.settle_step(false, cx);
            return;
        }
        if self.in_flows() {
            self.settle_flow_step(false, cx);
            return;
        }
        self.answer(false, window, cx);
    }

    fn answer(&mut self, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_answer() {
            return;
        }
        let Some((key, id)) = self
            .selected_work()
            .and_then(|w| Some((w.key, w.record.asks.front()?.id.clone())))
        else {
            return;
        };
        let now = cx.background_executor().now();
        let shown = (key, id.clone());
        let read = matches!(&self.works.shown, Some((s, at)) if *s == ask_key(&shown) && now - *at >= READ_TIME);
        if !read {
            return;
        }
        if allow && self.choosing() {
            if !self.send_choice(window, cx) {
                cx.notify();
                return;
            }
        } else if let Some(work) = self.works.by_key_mut(key) {
            work.agent.answer(&id, allow);
            work.record.apply(Update::Settled(id));
        }
        self.works.calm();
        self.clear_input(window, cx);
        let left = self.works.asking().count();
        if left > 0 && self.selected_ask().is_none() {
            let text = format!("승인할 것이 {left}개 더 있음. ⌘I로 엽니다");
            self.works.warning = Some(text.into());
        }
        self.refresh(cx);
    }

    pub(crate) fn note_shown(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.note_requests(cx.background_executor().now()) {
            // 0.4초 잠금이 풀릴 때 단추를 다시 그려 비활성 상태를 해제한다.
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(415))
                    .await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        let ask = self
            .selected_work()
            .filter(|_| self.purpose() == Purpose::Answer)
            .and_then(|w| Some(ask_key(&(w.key, w.record.asks.front()?.id.clone()))));
        if self.works.shown.as_ref().map(|(shown, _)| shown) != ask.as_ref() {
            let now = cx.background_executor().now();
            let had = std::mem::replace(&mut self.works.shown, ask.map(|ask| (ask, now)));
            self.hold_draft(had.is_some(), window, cx);
        }
    }

    /// 메시지를 적는 중에 요청이 오면 그 글을 치워 두었다가 답한 뒤에 돌려준다.
    fn hold_draft(&mut self, had: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(address) = self.selected.clone() else {
            return;
        };
        let text = self.input.read(cx).text().to_owned();
        if self.works.shown.is_some() && !had && !text.trim().is_empty() {
            self.drafts.insert(address, text);
            self.clear_input(window, cx);
        } else if had
            && text.is_empty()
            && self.purpose() == Purpose::Instruct
            && let Some(kept) = self.drafts.remove(&address)
        {
            self.input
                .update(cx, |input, cx| input.set_text(&kept, window, cx));
        }
    }

    pub(crate) fn interrupt(&mut self, _: &Interrupt, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_halt() {
            self.halt_run(cx);
            self.refresh(cx);
            return;
        }
        if self.flow_running() {
            self.halt_flow(cx);
            self.refresh(cx);
            return;
        }
        if self.stop_check() {
            return;
        }
        let key = self.selected_work().map(|w| w.key);
        if let Some(work) = key.and_then(|key| self.works.by_key_mut(key)) {
            work.interrupted = true;
            work.agent.interrupt();
        }
    }

    /// 도는 세션이 있으면 한 번 더 확인한다.
    pub fn may_quit(&mut self, cx: &mut Context<Self>) -> bool {
        let working = self
            .works
            .list
            .iter()
            .filter(|w| w.record.working() && w.agent.host().is_none())
            .count();
        if working == 0 || self.works.quitting {
            return true;
        }
        self.works.quitting = true;
        self.works.warning =
            Some(format!("도는 세션 {working}개도 멈춥니다. 끝내려면 한 번 더").into());
        cx.notify();
        false
    }

    pub(crate) fn quit(&mut self, _: &Quit, _: &mut Window, cx: &mut Context<Self>) {
        if self.may_quit(cx) {
            cx.quit();
        }
    }

    /// 앱이 뒤에서 하던 일을 멈춘다.
    pub(crate) fn stop_helpers(&mut self) {
        self.stop_planning();
        self.stop_diagnosis();
        self.stop_bot();
        self.stop_drafting();
        for check in self.checks.values() {
            if let CheckState::Running(stop) = &check.state {
                stop.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }

    pub fn close_all(&mut self) {
        self.halt_all();
        self.stop_helpers();
        for work in self.works.list.drain(..) {
            work.agent.close();
        }
    }

    pub(crate) fn render_draft(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let Mode::Draft(draft) = &self.works.mode else {
            return None;
        };
        let model = self.works.models.get(self.works.model)?;
        let effort = model.efforts.get(self.works.effort).cloned();
        let muted = color(theme.muted);
        let attention = color(theme.attention);
        let chip = |id: &'static str, active: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .flex()
                .items_center()
                .gap(px(5.0))
                .px(px(9.0))
                .py(px(4.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(color(if active { theme.line } else { theme.border }))
                .bg(color(if active {
                    theme.selection
                } else {
                    theme.background
                }))
                .cursor_pointer()
                .hover(|el| el.bg(color(theme.selection)))
                .text_size(px(12.0))
                .line_height(px(16.0))
        };
        let key_tag = |k: &'static str| {
            div()
                .flex_none()
                .text_size(px(11.0))
                .text_color(muted)
                .child(k)
        };
        let folder_chip_label = draft
            .cwd()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "폴더 선택".into());
        // 여러 세션으로 나누면 단계마다 워크트리와 모델을 따로 쓴다.
        let alone = draft.alone();
        let has_git = alone && !draft.branches.is_empty();
        // 기본값과 다르게 고른 것은 끈 것이라도 보인다.
        let settings = &self.works.settings;
        let more = draft.more;
        let branches = draft.panel == DraftPanel::Branches || draft.base_branch.is_some();
        let (site, busy) = self.site_of(draft);
        let sites = draft.panel == DraftPanel::Sites || draft.site.is_some() || busy.is_some();
        let placed = alone && (sites || has_git && (more || settings.apart || branches));
        let clash = busy.is_some() && matches!(site, None | Some(Site::Here));
        let site_note = self.site_note(draft);
        let methods = draft.panel == DraftPanel::Methods;
        let branch_label = draft
            .base_branch
            .as_deref()
            .or_else(|| draft.current_branch())
            .unwrap_or("HEAD")
            .to_owned();
        let model_chip_text = match draft.unfit {
            _ if !alone => "모델은 단계마다".to_owned(),
            true => "모델 선택 필요".to_owned(),
            false => {
                let eff = effort
                    .as_deref()
                    .map(|e| format!(" {e}"))
                    .unwrap_or_default();
                format!("{} {}{eff}", model.provider.name(), model.name)
            }
        };

        let header = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .px(px(10.0))
                    .pb(px(6.0))
                    .flex()
                    .items_start()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(16.0))
                            .line_height(px(22.0))
                            .line_clamp(4)
                            .child(draft.prompt.clone()),
                    )
                    .child(
                        div()
                            .id("draft-edit-prompt")
                            .debug_selector(|| "draft-edit-prompt".into())
                            .role(Role::Button)
                            .aria_label("할 일 글 고치기")
                            .flex_none()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(color(theme.border))
                            .text_size(px(11.5))
                            .text_color(muted)
                            .cursor_pointer()
                            .hover(|el| el.bg(color(theme.selection)).text_color(color(theme.text)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.leave_draft(window, cx);
                                cx.notify();
                            }))
                            .child("글 고치기"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(10.0))
                    .py(px(2.0))
                    .child(
                        chip("draft-chip-folder", draft.panel == DraftPanel::Folders)
                            .aria_label("폴더 목록")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Mode::Draft(draft) = &mut this.works.mode {
                                    draft.panel = DraftPanel::Folders;
                                    this.clear_input(window, cx);
                                    cx.notify();
                                }
                            }))
                            .child(div().max_w(px(150.0)).truncate().child(folder_chip_label))
                            .child(key_tag("▾")),
                    )
                    .when(placed, |el| {
                        el.child(
                            chip("draft-chip-worktree", draft.panel == DraftPanel::Sites)
                                .debug_selector(|| "draft-chip-worktree".into())
                                .aria_label("실행 위치 고르기")
                                .when(clash, |el| el.text_color(attention))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.pick_site_panel(&PickSite, window, cx);
                                }))
                                .child(format!(
                                    "위치: {}",
                                    site.map_or("시작할 때 고르기", Site::name)
                                ))
                                .child(key_tag("⌘⇧G")),
                        )
                    })
                    .when(
                        has_git && (more || branches || site == Some(Site::Apart)),
                        |el| {
                            el.child(
                                chip("draft-chip-branch", draft.panel == DraftPanel::Branches)
                                    .aria_label("기준 브랜치 선택")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pick_branch_panel(&PickBranch, window, cx);
                                    }))
                                    .child(
                                        div()
                                            .max_w(px(180.0))
                                            .truncate()
                                            .child(format!("브랜치: {branch_label}")),
                                    )
                                    .child(key_tag("⌘G")),
                            )
                        },
                    )
                    .child(
                        chip("draft-chip-model", draft.panel == DraftPanel::Models)
                            .aria_label("모델 검색")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_model_panel(&PickModel, window, cx);
                            }))
                            .child(
                                div()
                                    .max_w(px(220.0))
                                    .truncate()
                                    .when(draft.unfit && alone, |d| d.text_color(attention))
                                    .child(model_chip_text),
                            )
                            .when(alone, |el| el.child(key_tag("⌘M"))),
                    )
                    .child(
                        chip("draft-chip-grant", draft.panel == DraftPanel::Grants)
                            .aria_label("세션 권한 고르기")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_grant_panel(&PickGrant, window, cx);
                            }))
                            .when(draft.grant == Grant::Full, |el| el.text_color(attention))
                            .child(format!("권한: {}", draft.grant.name()))
                            .child(key_tag("⌘⇧P")),
                    )
                    .when(
                        more || methods || !alone || settings.method != Some(Pattern::Alone),
                        |el| {
                            el.child(
                                chip("draft-chip-method", draft.panel == DraftPanel::Methods)
                                    .aria_label("처리 방식 고르기")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pick_method_panel(&PickMethod, window, cx);
                                    }))
                                    .child(format!("처리: {}", method_name(draft.method)))
                                    .child(key_tag("⌘⇧M")),
                            )
                        },
                    )
                    .when(alone, |el| {
                        let by = draft.review.as_ref();
                        let by = by.map_or("안 함".into(), |by| self.reviewer_name(by));
                        let bot = draft.bot.as_ref().and_then(|id| self.worker(id));
                        el.when(
                            more || draft.review.is_some() || settings.review.is_some(),
                            |el| {
                                el.child(
                                    chip("draft-chip-review", false)
                                        .debug_selector(|| "draft-chip-review".into())
                                        .aria_label("끝나면 할 리뷰 고르기")
                                        .on_click(cx.listener(
                                            |this, event: &gpui::ClickEvent, _, cx| {
                                                this.open_menu(event.position(), Page::Review, cx);
                                            },
                                        ))
                                        .child(format!("끝나면 리뷰: {by}")),
                                )
                            },
                        )
                        .when(more || draft.qa.is_some(), |el| {
                            el.child(
                                chip("draft-chip-qa", false)
                                    .debug_selector(|| "draft-chip-qa".into())
                                    .aria_label("끝나면 할 QA 고르기")
                                    .on_click(cx.listener(
                                        |this, event: &gpui::ClickEvent, _, cx| {
                                            this.open_menu(event.position(), Page::Qa, cx);
                                        },
                                    ))
                                    .child(format!(
                                        "끝나면 QA: {}",
                                        self.qa_name(draft.qa.as_ref())
                                    )),
                            )
                        })
                        .when(more || bot.is_some(), |el| {
                            el.child(
                                chip("draft-chip-bot", false)
                                    .debug_selector(|| "draft-chip-bot".into())
                                    .aria_label("일할 봇 고르기")
                                    .on_click(cx.listener(
                                        |this, event: &gpui::ClickEvent, _, cx| {
                                            this.open_menu(event.position(), Page::Worker, cx);
                                        },
                                    ))
                                    .child(format!(
                                        "봇: {}",
                                        bot.map_or_else(|| "없음".into(), |b| b.name.clone())
                                    )),
                            )
                        })
                    })
                    .child(
                        chip("draft-chip-more", more)
                            .debug_selector(|| "draft-chip-more".into())
                            .aria_label("자주 바꾸지 않는 것까지 보기")
                            .text_color(if more { color(theme.text) } else { muted })
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(MoreOptions), cx);
                            })
                            .child(if more { "접기 ▴" } else { "더 보기 ▾" }),
                    ),
            )
            .children(draft.reason.clone().filter(|_| alone).map(|reason| {
                div()
                    .flex_none()
                    .px(px(10.0))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(muted)
                    .truncate()
                    .child(reason)
            }))
            .children(site_note.map(|note| {
                div()
                    .debug_selector(|| "draft-site-note".into())
                    .flex_none()
                    .px(px(10.0))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(if clash { attention } else { muted })
                    .child(note)
            }))
            .when(draft.unfit && alone, |el| {
                el.child(
                    div()
                        .flex_none()
                        .px(px(10.0))
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .text_color(attention)
                        .child(UNFIT),
                )
            });

        let mut list = div()
            .id("draft-list")
            .flex_1()
            .min_h_0()
            .max_h(px(300.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .pt(px(4.0));

        match draft.panel {
            DraftPanel::Methods | DraftPanel::Grants | DraftPanel::Sites => {
                list = list.children(self.manner_rows(draft, theme, cx));
            }
            DraftPanel::Folders => {
                let offset = usize::from(draft.create_path.is_some());
                if let Some(path) = draft.create_path.clone() {
                    let display = shorten(&path.display().to_string());
                    list = list.child(
                        row(theme, draft.folder == 0)
                            .id("draft-create-folder")
                            .role(Role::ListBoxOption)
                            .flex_none()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.create_draft_folder(path.clone(), window, cx);
                            }))
                            .child(
                                div()
                                    .text_color(color(theme.active))
                                    .child("+ 새 폴더 만들기"),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(display)),
                    );
                }
                for (i, path_buf) in draft.folders.iter().take(DRAFT_LIST_MAX).enumerate() {
                    let row_index = i + offset;
                    let path = path_buf.display().to_string();
                    let busy = self
                        .layout
                        .nodes
                        .iter()
                        .filter(|n| !is_group(&n.node) && n.node.cwd.as_ref() == Some(&path))
                        .count();
                    list =
                        list.child(
                            row(theme, row_index == draft.folder)
                                .id(("folder", i))
                                .role(Role::ListBoxOption)
                                .flex_none()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Mode::Draft(draft) = &mut this.works.mode {
                                        draft.folder = row_index;
                                        this.load_draft_branches(cx);
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    div().flex_none().max_w(px(220.0)).truncate().child(
                                        path.rsplit('/').next().unwrap_or_default().to_owned(),
                                    ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(muted)
                                        .child(shorten(&path)),
                                )
                                .when(busy > 0, |el| {
                                    el.child(
                                        div()
                                            .flex_none()
                                            .text_color(muted)
                                            .child(format!("세션 {busy}개")),
                                    )
                                }),
                        );
                }
                if draft.folders.is_empty() && draft.create_path.is_none() {
                    list = list.child(
                        row(theme, false)
                            .flex_none()
                            .text_color(muted)
                            .child("맞는 폴더가 없음. ~/경로를 치거나 Finder(⌘O)에서 고르세요"),
                    );
                }
                list = list.child(
                    row(theme, false)
                        .id("draft-open-finder")
                        .role(Role::Button)
                        .flex_none()
                        .cursor_pointer()
                        .hover(|el| el.bg(color(theme.selection)))
                        .text_color(muted)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.pick_folder(&PickFolder, window, cx);
                        }))
                        .child("Finder에서 폴더 찾기...")
                        .child(div().flex_1())
                        .child("⌘O"),
                );
            }
            DraftPanel::Models => {
                let budgets = self.budget_states();
                let candidates = self.draft_model_candidates();
                if candidates.is_empty() {
                    list = list.child(
                        row(theme, false)
                            .flex_none()
                            .text_color(muted)
                            .child("맞는 모델이 없음"),
                    );
                }
                for (row_i, (model_i, choice)) in candidates.into_iter().enumerate() {
                    let is_current = model_i == self.works.model;
                    let eff = if is_current {
                        choice.efforts.get(self.works.effort).cloned()
                    } else {
                        choice.efforts.get(choice.default_effort()).cloned()
                    };
                    let budget = budgets.get(&choice.provider).copied();
                    let (b_label, b_ink) = match budget {
                        Some(BudgetState::Ample) => (Some("여유"), theme.muted),
                        Some(BudgetState::Normal) => (Some("보통"), theme.muted),
                        Some(BudgetState::Low) => (Some("부족"), theme.attention),
                        Some(BudgetState::Exhausted) => (Some("소진"), theme.attention),
                        _ => (None, theme.muted),
                    };
                    list = list.child(
                        row(theme, row_i == draft.model_pick)
                            .id(("draft-model", row_i))
                            .role(Role::ListBoxOption)
                            .flex_none()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_draft_model(model_i, window, cx);
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(52.0))
                                    .text_color(muted)
                                    .child(choice.provider.name()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(is_current, |el| el.font_weight(FontWeight::MEDIUM))
                                    .child(choice.name.clone()),
                            )
                            .children(eff.map(|e| div().flex_none().text_color(muted).child(e)))
                            .children(
                                b_label
                                    .map(|l| div().flex_none().text_color(color(b_ink)).child(l)),
                            )
                            .when(is_current, |el| {
                                el.child(
                                    div().flex_none().text_color(color(theme.active)).child("✓"),
                                )
                            }),
                    );
                }
            }
            DraftPanel::Branches => {
                let fetch_text = if draft.fetching_branches {
                    "원격 브랜치 가져오는 중…"
                } else {
                    "원격 브랜치 새로고침 (git fetch)"
                };
                list = list.child(
                    row(theme, false)
                        .id("draft-fetch-branches")
                        .role(Role::Button)
                        .flex_none()
                        .cursor_pointer()
                        .hover(|el| el.bg(color(theme.selection)))
                        .text_color(muted)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.fetch_draft_branches(cx);
                        }))
                        .child(fetch_text)
                        .child(div().flex_1())
                        .child("tab"),
                );
                let selected_name = draft
                    .base_branch
                    .as_deref()
                    .or_else(|| draft.current_branch());
                let candidates = self.draft_branch_candidates();
                if candidates.is_empty() {
                    list = list.child(
                        row(theme, false)
                            .flex_none()
                            .text_color(muted)
                            .child("맞는 브랜치가 없음"),
                    );
                }
                for (row_i, branch) in candidates.into_iter().take(DRAFT_LIST_MAX).enumerate() {
                    let is_selected = selected_name == Some(branch.name.as_str());
                    let branch_name = branch.name.clone();
                    let badge = if branch.current {
                        Some("현재")
                    } else if branch.remote {
                        Some("원격")
                    } else {
                        None
                    };
                    list = list.child(
                        row(theme, row_i == draft.branch_pick)
                            .id(("draft-branch", row_i))
                            .role(Role::ListBoxOption)
                            .flex_none()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_draft_branch(branch_name.clone(), window, cx);
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(is_selected, |el| el.font_weight(FontWeight::MEDIUM))
                                    .child(branch.name),
                            )
                            .children(badge.map(|b| div().flex_none().text_color(muted).child(b)))
                            .when(is_selected, |el| {
                                el.child(
                                    div().flex_none().text_color(color(theme.active)).child("✓"),
                                )
                            }),
                    );
                }
            }
        }

        let choosing = match draft.panel {
            DraftPanel::Sites => Some("실행 위치. 어디에서 언제 시작할지 고르세요"),
            DraftPanel::Grants => Some("권한. 어디까지 묻지 않고 하게 할지 고르세요"),
            DraftPanel::Methods => Some("처리 방식. 몇 세션이 어떻게 나눠 할지 고르세요"),
            _ => None,
        };
        Some(
            div()
                .id("draft")
                .role(Role::ListBox)
                .aria_label("새 작업의 폴더, 모델, 처리 방식, 권한")
                .flex()
                .flex_col()
                .gap(px(10.0))
                .text_size(px(13.0))
                .child(
                    card(theme)
                        .p(px(10.0))
                        .flex()
                        .items_end()
                        .gap(px(8.0))
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_send("시작", theme)),
                )
                .child(
                    card(theme)
                        .p(px(6.0))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(10.0))
                                .py(px(6.0))
                                .border_b_1()
                                .border_color(color(theme.border))
                                // 고르기만 하는 목록에서는 찾는 칸 대신 무엇을 고르는지 적는다.
                                .map(|el| match choosing {
                                    Some(name) => el
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(color(theme.muted))
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .h(px(0.0))
                                                .overflow_hidden()
                                                .child(self.input.clone()),
                                        ),
                                    None => el
                                        .child(icon(Icon::Search, 15.0, theme.muted))
                                        .child(div().flex_1().min_w_0().child(self.input.clone())),
                                }),
                        )
                        .child(list),
                )
                .child(
                    div()
                        .px(px(10.0))
                        .flex()
                        .child(self.render_hints(theme, cx)),
                )
                .with_animation(
                    "draft-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }

    /// 세션과 나눈 대화, 진행 상태, 승인 요청
    pub(crate) fn render_chat(
        &self,
        node: &Node,
        links: Vec<AnyElement>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let work = self.selected_work();
        let muted = color(theme.muted);
        let vital = self.vital(node);
        let asked = work.and_then(|w| w.record.spec.model.as_deref());
        let model = vital
            .model
            .clone()
            .unwrap_or_else(|| "모델 알 수 없음".into());
        let other = asked
            .filter(|asked| !session::answers_as(asked, &model))
            .map(str::to_owned);
        let effort = vital.effort.clone().unwrap_or_default();
        let progress = self.progress(node);
        let lines = self.chat();
        let empty = lines.is_empty();
        let copy_btn = |id: SharedString, payload: String, cx: &mut Context<Self>| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label("복사")
                .flex_none()
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(muted)
                .hover(|el| el.text_color(color(theme.text)).bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(payload.clone()));
                    this.works.warning = Some(Alert::info("클립보드에 복사함"));
                    cx.notify();
                }))
                .child("복사")
        };
        let mut rendered_lines: Vec<AnyElement> = Vec::new();
        for (group_idx, group) in fold_tools(lines).into_iter().enumerate() {
            let elem = match group {
                ChatItem::Single(Line::You(text)) => div()
                    .ml_auto()
                    .max_w(relative(0.85))
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(14.0))
                    .bg(color(theme.selection))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.0))
                            .text_color(muted)
                            .child("나")
                            .child(copy_btn(
                                SharedString::from(format!("copy-you-{group_idx}")),
                                text.clone(),
                                cx,
                            )),
                    )
                    .child(text.clone())
                    .into_any_element(),
                ChatItem::Single(Line::Agent(text)) => {
                    let body =
                        prose::render(&format!("chat-{group_idx}"), text, theme, |at, code| {
                            let id = format!("copy-code-{group_idx}-{at}");
                            let made = copy_btn(id.into(), code.to_owned(), cx);
                            Some(made.into_any_element())
                        });
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(12.0))
                                .text_color(muted)
                                .child(service(&node.agent).to_owned())
                                .child(copy_btn(
                                    SharedString::from(format!("copy-agent-{group_idx}")),
                                    text.clone(),
                                    cx,
                                )),
                        )
                        .child(body)
                        .into_any_element()
                }
                ChatItem::Single(Line::Error(text)) => div()
                    .text_color(color(theme.danger))
                    .child(text.clone())
                    .into_any_element(),
                ChatItem::Tools(tools) => {
                    let expanded = self.works.expanded_tools.contains(&group_idx);
                    if tools.len() == 1 {
                        div()
                            .font_family(MONO)
                            .text_size(px(12.0))
                            .text_color(muted)
                            .truncate()
                            .child(tools[0].replace('\n', " "))
                            .into_any_element()
                    } else {
                        let last = tools.last().copied().unwrap_or_default().replace('\n', " ");
                        let marker = if expanded { "▾" } else { "▸" };
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id(("tools-toggle", group_idx))
                                    .role(Role::Button)
                                    .cursor_pointer()
                                    .font_family(MONO)
                                    .text_size(px(12.0))
                                    .text_color(muted)
                                    .hover(|el| el.text_color(color(theme.text)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.works.expanded_tools.remove(&group_idx) {
                                            this.works.expanded_tools.insert(group_idx);
                                        }
                                        cx.notify();
                                    }))
                                    .truncate()
                                    .child(format!(
                                        "{marker} 명령 {}개, 마지막은 {last}",
                                        tools.len()
                                    )),
                            )
                            .when(expanded, |el| {
                                el.children(tools.into_iter().map(|t| {
                                    div()
                                        .pl(px(12.0))
                                        .font_family(MONO)
                                        .text_size(px(12.0))
                                        .text_color(muted)
                                        .truncate()
                                        .child(t.replace('\n', " "))
                                }))
                            })
                            .into_any_element()
                    }
                }
                ChatItem::Single(Line::Tool(text)) => div()
                    .font_family(MONO)
                    .text_size(px(12.0))
                    .text_color(muted)
                    .truncate()
                    .child(text.replace('\n', " "))
                    .into_any_element(),
            };
            // 스크롤 위치를 줄 단위로 기억하므로 줄마다 가운데로 모은다.
            let line = div()
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .max_w(px(COLUMN))
                .mx_auto()
                .px(px(20.0));
            rendered_lines.push(line.child(elem).into_any_element());
        }
        let small = || {
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(muted)
        };
        let check = self.checks.get(&node.address).map(|check| {
            let (ink, result, output) = match &check.state {
                CheckState::Running(_) => (theme.muted, "실행 중".to_owned(), ""),
                CheckState::Stale => (theme.muted, "응답이 끝나면 다시 실행".into(), ""),
                CheckState::Broken(e) => (theme.danger, e.clone(), ""),
                CheckState::Done(o) if o.passed() => (theme.active, "성공".into(), ""),
                CheckState::Done(o) => {
                    let code = o.code.map_or("없음".into(), |c| c.to_string());
                    (
                        theme.danger,
                        format!("실패, 종료 코드 {code}"),
                        o.output.as_str(),
                    )
                }
            };
            div()
                .mt(px(6.0))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(div().flex_none().text_color(muted).child("확인"))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(MONO)
                                .child(check.command.clone()),
                        )
                        .child(div().flex_none().text_color(color(ink)).child(result)),
                )
                .when(!output.is_empty(), |el| {
                    // 실패한 이유는 보통 출력의 끝에 있다.
                    let from = output.lines().count().saturating_sub(8);
                    let end: Vec<&str> = output.lines().skip(from).collect();
                    el.child(
                        div()
                            .mt(px(4.0))
                            .p(px(8.0))
                            .rounded(px(6.0))
                            .bg(color(theme.background))
                            .font_family(MONO)
                            .children(
                                end.into_iter()
                                    .map(|line| div().truncate().child(format!("{line} "))),
                            ),
                    )
                })
        });
        let review = self.render_review(node, theme, cx);
        let talks = self.render_talks(node, theme, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .border_b_1()
                    .border_color(color(theme.border))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(COLUMN))
                            .mx_auto()
                            .px(px(20.0))
                            .pt(px(14.0))
                            .pb(px(12.0))
                            // 넓게 볼 때는 머리말에 제목이 있다.
                            .when(!self.chat_wide, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.0))
                                        .child(self.render_node_icon(node, 22.0, theme))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(16.0))
                                                .line_height(px(21.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(
                                                    node.label
                                                        .lines()
                                                        .next()
                                                        .unwrap_or_default()
                                                        .to_owned(),
                                                ),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .mt(px(6.0))
                                    .flex()
                                    .items_start()
                                    .gap(px(8.0))
                                    .child(
                                        small()
                                            .flex_1()
                                            .min_w_0()
                                            .min_h(px(26.0))
                                            .flex_wrap()
                                            .child(mark(progress, &node.state, self.glow, theme))
                                            .child(self.progress_label(node))
                                            .child(model)
                                            .child(effort)
                                            .children(
                                                vital.usage.and_then(|usage| usage.percent()).map(
                                                    |p| {
                                                        div()
                                                            .id("context")
                                                            .flex()
                                                            .flex_none()
                                                            .items_center()
                                                            .gap(px(6.0))
                                                            .aria_label(SharedString::from(
                                                                format!("컨텍스트 {p}%"),
                                                            ))
                                                            .child(gauge(p, 56.0, theme))
                                                    },
                                                ),
                                            )
                                            // 위험하거나 이상한 것만 여기에 남기고 나머지는 `세션 설정`에 있다.
                                            .when(
                                                work.is_some_and(|w| w.record.spec.unchecked()),
                                                |el| {
                                                    el.child(
                                                        div()
                                                            .flex_none()
                                                            .text_color(color(theme.attention))
                                                            .child("모두 허용"),
                                                    )
                                                },
                                            )
                                            .children(
                                                self.metrics
                                                    .sessions
                                                    .get(&node.address)
                                                    .filter(|m| m.high())
                                                    .map(|m| {
                                                        div()
                                                            .flex_none()
                                                            .text_color(color(theme.attention))
                                                            .child(format!(
                                                                "CPU {} · 메모리 {}",
                                                                format_cpu(m.cpu_percent),
                                                                format_bytes(m.memory_bytes)
                                                            ))
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .when(self.in_git_folder(node.cwd.as_deref()), |el| {
                                                el.child(
                                                    div()
                                                        .id("chat-diff")
                                                        .debug_selector(|| "chat-diff".into())
                                                        .role(Role::Button)
                                                        .aria_label("이 세션의 코드 변경 보기")
                                                        .flex()
                                                        .flex_none()
                                                        .items_center()
                                                        .gap(px(5.0))
                                                        .h(px(26.0))
                                                        .px(px(9.0))
                                                        .rounded(px(7.0))
                                                        .border_1()
                                                        .border_color(color(theme.border))
                                                        .bg(color(theme.panel))
                                                        .text_size(px(12.0))
                                                        .cursor_pointer()
                                                        .hover(|el| el.bg(color(theme.selection)))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.open_session_diff(cx);
                                                        }))
                                                        .child(crate::frame::icon(
                                                            crate::frame::Icon::Branch,
                                                            13.0,
                                                            theme.muted,
                                                        ))
                                                        .child("변경 보기"),
                                                )
                                            })
                                            .when(node.cwd.is_some(), |el| {
                                                el.child(
                                                    div()
                                                        .id("chat-open-external")
                                                        .debug_selector(|| {
                                                            "chat-open-external".into()
                                                        })
                                                        .role(Role::Button)
                                                        .aria_label("외부 앱으로 폴더 열기")
                                                        .flex()
                                                        .flex_none()
                                                        .items_center()
                                                        .gap(px(5.0))
                                                        .h(px(26.0))
                                                        .px(px(9.0))
                                                        .rounded(px(7.0))
                                                        .border_1()
                                                        .border_color(color(theme.border))
                                                        .bg(color(theme.panel))
                                                        .text_size(px(12.0))
                                                        .cursor_pointer()
                                                        .hover(|el| el.bg(color(theme.selection)))
                                                        .on_click(cx.listener(
                                                            |this,
                                                             event: &gpui::ClickEvent,
                                                             _,
                                                             cx| {
                                                                let pos = gpui::point(
                                                                    event.position().x,
                                                                    event.position().y + px(18.0),
                                                                );
                                                                this.open_menu(
                                                                    pos,
                                                                    Page::External,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("열기 ▾"),
                                                )
                                            })
                                            .child(self.render_menu_button(theme, cx)),
                                    ),
                            )
                            .children(other.map(|asked| {
                                small()
                                    .text_color(color(theme.attention))
                                    .child(format!("요청한 모델은 {asked}"))
                            }))
                            .children(self.troubles.get(&node.address).map(|trouble| {
                                div()
                                    .mt(px(6.0))
                                    .text_size(px(12.0))
                                    .line_height(px(18.0))
                                    .text_color(color(theme.attention))
                                    .child(trouble.advice())
                            }))
                            .children(talks)
                            .children(links)
                            .children(check)
                            .children(review),
                    ),
            )
            .child(
                div()
                    .id("transcript")
                    .role(Role::Log)
                    .aria_label("오간 말")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.works.scroll)
                    .pt(px(14.0))
                    .pb(px(20.0))
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .text_size(px(13.0))
                    .line_height(px(22.0))
                    .children(rendered_lines)
                    .when(empty, |el| {
                        el.child(div().text_color(muted).child("읽을 수 있는 대화가 없음"))
                    }),
            )
            .children(work.and_then(|work| {
                let ask = work.record.asks.front()?;
                let more = work.record.asks.len() - 1;
                let asked = match &ask.wants {
                    Wants::Choose(questions) => Some(questions),
                    _ => None,
                };
                let title = match asked {
                    Some(_) => "골라 주세요".to_owned(),
                    None => format!("허용할까요?  {}", ask.title),
                };
                let on = self.purpose() == Purpose::Answer;
                Some(
                    div()
                        .flex_none()
                        .w_full()
                        .max_w(px(COLUMN - 40.0))
                        .mx_auto()
                        .mb(px(12.0))
                        .p(px(14.0))
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(color(theme.attention))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .text_size(px(12.0))
                                .text_color(color(theme.attention))
                                .child(title)
                                .when(more > 0, |el| el.child(format!("뒤에 {more}개"))),
                        )
                        .children(asked.map(|questions| {
                            div()
                                .id("ask-choice")
                                .max_h(px(420.0))
                                .overflow_y_scroll()
                                .child(self.render_choice(questions, on, None, theme, cx))
                        }))
                        .children(asked.is_none().then(|| {
                            div()
                                .id("ask")
                                .max_h(px(300.0))
                                .overflow_y_scroll()
                                .font_family(MONO)
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .child(ask.detail.clone())
                        }))
                        .when(on, |el| {
                            el.child(match asked {
                                Some(_) => self.render_choice_buttons(theme),
                                None => self.render_answer(theme),
                            })
                        }),
                )
            }))
            .into_any_element()
    }
}

enum ChatItem<'a> {
    Single(&'a Line),
    Tools(Vec<&'a str>),
}

/// 연달아 실행한 명령은 하나의 그룹으로 묶는다.
fn fold_tools(lines: &[Line]) -> Vec<ChatItem<'_>> {
    let mut folded: Vec<ChatItem<'_>> = Vec::new();
    for line in lines {
        match (folded.last_mut(), line) {
            (Some(ChatItem::Tools(items)), Line::Tool(text)) => items.push(text.as_str()),
            (_, Line::Tool(text)) => folded.push(ChatItem::Tools(vec![text.as_str()])),
            _ => folded.push(ChatItem::Single(line)),
        }
    }
    folded
}

/// 입력줄 끝부분의 `@파일` 멘션 시작 바이트 위치와 검색어를 돌려준다.
pub(crate) fn parse_file_mention(input: &str) -> Option<(usize, String)> {
    let at_pos = input.rfind('@')?;
    if at_pos > 0
        && !input[..at_pos]
            .chars()
            .last()
            .is_some_and(char::is_whitespace)
    {
        return None;
    }
    let query = &input[at_pos + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    Some((at_pos, query.to_lowercase()))
}

/// 작업 폴더 안의 파일 상대 경로를 검색한다. 무거운 폴더는 건너뛴다.
pub(crate) fn scan_workspace_files(cwd: &Path, query: &str, limit: usize) -> Vec<String> {
    const SKIP: [&str; 7] = [
        ".git",
        "node_modules",
        "target",
        ".venv",
        "venv",
        "dist",
        ".next",
    ];
    const MAX_DEPTH: usize = 4;
    const MAX_ENTRIES: usize = 2000;
    let mut collected = Vec::new();
    let mut stack = vec![(cwd.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && name != ".env.example" {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if depth < MAX_DEPTH && !SKIP.contains(&name.as_str()) {
                    stack.push((entry.path(), depth + 1));
                }
                continue;
            }
            seen += 1;
            if seen > MAX_ENTRIES {
                break;
            }
            if let Ok(rel) = entry.path().strip_prefix(cwd) {
                collected.push(rel.to_string_lossy().into_owned());
            }
        }
        if seen > MAX_ENTRIES {
            break;
        }
    }
    collected.sort();
    let needle = query.to_lowercase();
    collected
        .into_iter()
        .filter(|rel| needle.is_empty() || rel.to_lowercase().contains(&needle))
        .take(limit)
        .collect()
}

pub(crate) fn shorten(path: &str) -> String {
    let home = std::env::home_dir().unwrap_or_default();
    match path.strip_prefix(&*home.to_string_lossy()) {
        Some(rest) if home.is_absolute() => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

pub(crate) fn ask_key((work, ask): &(usize, String)) -> String {
    format!("{work}/{ask}")
}

fn one_line_clip(text: &str, max_chars: usize) -> String {
    let single = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match single.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &single[..end]),
        None => single,
    }
}

fn node_name(node: &Node) -> String {
    let label = node.label.lines().next().unwrap_or_default();
    let label: String = label.chars().take(60).collect();
    format!("{} {label}", node.agent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_neighbouring_commands_are_folded() {
        let tool = |t: &str| Line::Tool(t.into());
        let lines = [tool("a"), tool("b"), Line::Agent("말".into()), tool("c")];
        let folded = fold_tools(&lines);
        assert_eq!(folded.len(), 3);
        assert!(matches!(&folded[0], ChatItem::Tools(v) if v == &["a", "b"]));
        assert!(matches!(&folded[1], ChatItem::Single(Line::Agent(_))));
        assert!(matches!(&folded[2], ChatItem::Tools(v) if v == &["c"]));
    }

    #[test]
    fn parse_file_mention_matches_trailing_token() {
        assert_eq!(parse_file_mention("고쳐줘"), None);
        assert_eq!(parse_file_mention("a@b.com"), None);
        assert_eq!(parse_file_mention("@"), Some((0, String::new())));
        assert_eq!(
            parse_file_mention("봐줘 @Src/Ma"),
            Some((7, "src/ma".into()))
        );
        assert_eq!(parse_file_mention("봐줘 @main.rs 계속"), None);
    }
}
