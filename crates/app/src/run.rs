//! 여러 세션이 나눠 하는 작업을 실행하고 보여주는 화면. 무엇을 할지는 `core::run`이 정한다.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result};
use gpui::{
    Animation, AnimationExt, Context, FontWeight, Role, ScrollHandle, Window, div, ease_out_quint,
    prelude::*, px,
};
use jihwi_core::{
    budget::BudgetState,
    github,
    ledger::{self, HandoffRecord, LedgerSummary, Packet, WorkEvent},
    metrics::effective_session_limit,
    model::{Certainty, Fact, LinkKind},
    plan::{Kind, Pattern},
    pull::Watch,
    run::{Action, Journal, MAX_ATTEMPTS, Phase, Proof, Run},
    session::{Line, Provider, Spec, outbound},
    verify::Outcome,
    worktree::{self, Clash, Ground, Repo},
};

use crate::{
    alert::Alert,
    command::{
        Approve, Delete, Deny, Dismiss, Inbox, Interrupt, MoveRight, NextAttention, Open, PlanWork,
        Verify,
    },
    dialog::act_bar,
    flows::by_agent,
    plan::{turn_effort, turn_model},
    progress::short_model,
    theme::{Theme, color},
    view::{ActionOf, Detail, Jihwi, LEAVE, row, side_panel},
    work::{Confirm, Mode, Purpose, full_percent, shorten},
};

/// 작업을 끝맺는 방법. 둘 다 사람이 확인한 뒤에 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    /// 결과를 사용자의 폴더에 합친다.
    Merge,
    /// 결과를 새 브랜치로 올려 PR을 만든다.
    Pull,
    /// 결과를 버린다.
    Discard,
    /// 합치다 만난 충돌을 새 세션에 맡긴다. 작업은 끝나지 않는다.
    Resolve,
}

/// 세션이 맡은 자리. 자리 번호는 작업마다 0부터 센다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub run: String,
    pub seat: usize,
    /// 토론 순번. 보통은 0이다.
    pub who: usize,
}

/// 끝맺지 않은 작업 하나와 그 작업이 뒤에서 하는 일
pub(crate) struct Live {
    run: Run,
    /// 확인 중인 세션의 주소와 단계
    checking: HashMap<String, usize>,
    /// 뒤에서 도는 git 명령과 검토의 수
    pending: usize,
    /// 도는 검토를 멈추는 표시
    reviews: Vec<Arc<AtomicBool>>,
    pub(crate) row: usize,
    /// 선택한 단계의 완료 명령을 고치는 중인지
    editing: bool,
    /// 앱이 스스로 끝맺어 봤는지. 안 되면 되풀이하지 않고 사람에게 맡긴다.
    tried: bool,
    /// 단계를 맡은 봇의 활동으로 이미 적은 것
    seen: crate::trace::Steps,
}

impl Live {
    fn new(run: Run) -> Self {
        Self {
            seen: crate::trace::steps_now(&run),
            run,
            checking: HashMap::new(),
            pending: 0,
            reviews: Vec::new(),
            row: 0,
            editing: false,
            tried: false,
        }
    }

    fn place(&self, seat: usize, who: usize) -> Place {
        Place {
            run: self.run.id.clone(),
            seat,
            who,
        }
    }
}

#[derive(Default)]
pub(crate) struct Runs {
    /// 먼저 시작한 것부터
    list: Vec<Live>,
    /// 작업 화면에 보이거나 목록에서 고른 작업
    shown: Option<String>,
    pub(crate) journal: Option<Journal>,
    /// worktree를 만들 폴더
    grounds: PathBuf,
    /// 시작하거나 끝맺는 중. 같은 저장소에 둘이 함께 합치지 않게 전체에서 하나만 한다.
    pub(crate) busy: bool,
    pub scroll: ScrollHandle,
}

impl Runs {
    fn get(&self, id: &str) -> Option<&Live> {
        self.list.iter().find(|l| l.run.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Live> {
        self.list.iter_mut().find(|l| l.run.id == id)
    }

    pub(crate) fn now(&self) -> Option<&Live> {
        let shown = self.shown.as_ref().and_then(|id| self.get(id));
        shown.or(self.list.first())
    }

    fn now_mut(&mut self) -> Option<&mut Live> {
        let id = self.now()?.run.id.clone();
        self.get_mut(&id)
    }

    pub(crate) fn find_mut(&mut self, id: &str) -> Option<&mut Run> {
        self.get_mut(id).map(|l| &mut l.run)
    }

    /// 뒤에서 도는 git 명령과 검토의 수
    pub(crate) fn pending(&self, id: &str) -> usize {
        self.get(id).map_or(0, |l| l.pending)
    }

    pub(crate) fn runs_mut(&mut self) -> impl Iterator<Item = &mut Run> {
        self.list.iter_mut().map(|l| &mut l.run)
    }

    pub(crate) fn tried(&self, id: &str) -> bool {
        self.get(id).is_some_and(|l| l.tried || l.pending > 0)
    }

    pub(crate) fn try_once(&mut self, id: &str) {
        if let Some(live) = self.get_mut(id) {
            live.tried = true;
        }
    }

    /// 작업 화면이 이 작업의 이 줄을 보게 한다.
    pub(crate) fn look_at(&mut self, id: &str, row: usize) {
        self.shown = Some(id.to_owned());
        if let Some(live) = self.get_mut(id) {
            live.row = row;
            live.editing = false;
        }
    }

    pub(crate) fn editing_check(&self) -> bool {
        self.now().is_some_and(|l| l.editing)
    }

    /// 목록에서 지금 작업의 자리
    pub(crate) fn place_of_now(&self) -> usize {
        let now = self.now().map(|l| &l.run.id);
        let order = self.order();
        let at = order.iter().position(|l| Some(&l.run.id) == now);
        at.unwrap_or(0)
    }

    /// 목록에 보이는 순서. 사람이 봐야 하는 작업을 앞에 놓는다.
    fn order(&self) -> Vec<&Live> {
        let mut order: Vec<&Live> = self.list.iter().collect();
        order.sort_by_key(|l| summary(&l.run).1 == Need::None);
        order
    }

    pub(crate) fn folder(&self, id: &str) -> PathBuf {
        self.grounds.join(id)
    }

    pub(crate) fn grounds(&self) -> PathBuf {
        if !self.grounds.as_os_str().is_empty() {
            self.grounds.clone()
        } else {
            // 앱은 켤 때 자리를 정한다. 정하지 않은 테스트가 사용자의 폴더를 건드리지 않게 한다.
            std::env::temp_dir().join("jihwi-worktrees")
        }
    }

    /// 패킷·인계 체크포인트·공유 원장(`ledger.md`)을 둘 상위 폴더.
    /// `load_runs`를 부르지 않은 테스트에서는 `None`이다.
    pub(crate) fn ledger_root(&self) -> Option<PathBuf> {
        self.journal.as_ref()?;
        (!self.grounds.as_os_str().is_empty())
            .then(|| self.grounds.parent().map(Path::to_path_buf))
            .flatten()
    }

    pub(crate) fn record_packet(&self, packet: &Packet) {
        if let Some(journal) = &self.journal {
            let _ = journal.record_packet(packet);
        }
    }

    pub(crate) fn record_handoff(&self, handoff: &HandoffRecord) {
        if let Some(journal) = &self.journal {
            let _ = journal.record_handoff(handoff);
        }
    }

    pub(crate) fn record_event(
        &self,
        kind: &str,
        actor: &str,
        target: &str,
        summary: &str,
        detail: &str,
    ) {
        if let Some(journal) = &self.journal {
            let _ = journal.record_event(&WorkEvent {
                at: ledger::now_secs(),
                kind: kind.to_owned(),
                actor: actor.to_owned(),
                target: target.to_owned(),
                summary: summary.to_owned(),
                detail: detail.to_owned(),
            });
        }
    }

    pub(crate) fn ledger_summary(&self) -> LedgerSummary {
        let ledger_file = self.ledger_root().map(|root| root.join("ledger.md"));
        let runs: Vec<String> = self
            .list
            .iter()
            .map(|live| {
                let (state, _) = summary(&live.run);
                format!("{}: {state}", title(&live.run.plan.task))
            })
            .collect();
        let (proofs, packets, handoffs, rules) = match &self.journal {
            Some(journal) => {
                let proofs = journal
                    .proofs(8)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| {
                        let status = if p.ok { "통과" } else { "실패" };
                        format!("[{status}] {} · {} ({})", p.kind, p.step, title(&p.task))
                    })
                    .collect();
                let packets = journal
                    .recent_packets(6)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| format!("{}: {} → {} ({})", p.id, p.sender, p.receiver, p.goal))
                    .collect();
                let handoffs = journal
                    .recent_handoffs(6)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|h| {
                        format!(
                            "{}: {} → {} ({})",
                            h.id, h.from_session, h.to_session, h.goal
                        )
                    })
                    .collect();
                let rules = journal
                    .active_rules()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| format!("[{}] {}", r.category, r.title))
                    .collect();
                (proofs, packets, handoffs, rules)
            }
            None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
        };
        LedgerSummary {
            ledger_file,
            runs,
            proofs,
            packets,
            handoffs,
            rules,
        }
    }

    pub(crate) fn refresh_ledger_file(&self) {
        let Some(root) = self.ledger_root() else {
            return;
        };
        let summary = self.ledger_summary();
        let events = self
            .journal
            .as_ref()
            .and_then(|j| j.recent_events(12).ok())
            .unwrap_or_default();
        let _ = ledger::write_ledger_markdown(&root, &summary, &events);
    }

    /// 나눈 작업의 단계를 확인하는 중인지
    pub fn checks(&self, address: &str) -> bool {
        self.list.iter().any(|l| l.checking.contains_key(address))
    }

    pub fn proofs(&self, limit: usize) -> Result<Vec<Proof>> {
        let journal = self.journal.as_ref();
        journal.map_or(Ok(Vec::new()), |j| j.proofs(limit))
    }

    pub fn prove(&self, proof: &Proof) -> Result<()> {
        self.journal.as_ref().map_or(Ok(()), |j| j.prove(proof))
    }

    pub fn forget_proofs(&self) -> Result<()> {
        self.journal.as_ref().map_or(Ok(()), Journal::forget_proofs)
    }

    /// 세션 사이의 순서와 토론을 그래프의 선으로 보여준다.
    pub fn links(&self, find: impl Fn(&Place) -> Option<String>) -> Vec<Fact> {
        let mut pairs = Vec::new();
        for live in &self.list {
            let run = &live.run;
            let address = |seat, who| find(&live.place(seat, who));
            for (at, part) in run.parts.iter().enumerate() {
                let Some(seat) = part.seat else {
                    continue;
                };
                let to = address(seat, 0);
                for who in 1..jihwi_core::plan::DEBATERS {
                    pairs.push((address(seat, who), to.clone(), "의견을 모음"));
                }
                for &before in &run.plan.steps[at].after {
                    let from = run.parts[before].seat.and_then(|s| address(s, 0));
                    pairs.push((from, to.clone(), "앞 단계의 결과를 넘김"));
                }
            }
        }
        let mut links: Vec<Fact> = Vec::new();
        for (from, to, evidence) in pairs {
            if let (Some(from), Some(to)) = (from, to)
                && from != to
            {
                links.push(Fact::Link {
                    id: format!("run/{from}/{to}"),
                    from,
                    to,
                    kind: LinkKind::Relays,
                    certainty: Certainty::Confirmed,
                    evidence: evidence.into(),
                    at: None,
                });
            }
        }
        links
    }
}

pub(crate) fn title(task: &str) -> String {
    let line = task.trim().lines().next().unwrap_or_default();
    line.chars().take(60).collect()
}

/// 사람이 그 작업을 봐야 하는지. 뒤로 갈수록 급하다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Need {
    None,
    Look,
    Failed,
}

impl Need {
    fn ink(self, calm: u32, theme: Theme) -> u32 {
        match self {
            Need::None => calm,
            Need::Look => theme.attention,
            Need::Failed => theme.danger,
        }
    }
}

/// 지금 작업이 어디까지 왔는지 한 줄로
fn summary(run: &Run) -> (String, Need) {
    let done = run.parts.iter().filter(|p| p.phase.done()).count();
    let failed = run
        .parts
        .iter()
        .any(|p| matches!(p.phase, Phase::Failed(_)));
    let doubtful = run
        .parts
        .iter()
        .any(|p| matches!(p.phase, Phase::Doubtful(_)));
    let dropped = run.origin.as_ref().and_then(|o| o.dropped.as_ref());
    if let Some(watch) = run.watch.as_ref().filter(|_| run.resting()) {
        let need = match watch.trouble() {
            Some(_) => Need::Look,
            None => Need::None,
        };
        return (watch.status(), need);
    }
    let (state, need) = if dropped.is_some() {
        ("이슈가 취소돼 멈춤", Need::Look)
    } else if run.reworked() {
        ("고침, PR에 올리기 전", Need::Look)
    } else if run.done() && run.clash.is_some() {
        ("모두 끝남, 충돌해서 합치지 못함", Need::Look)
    } else if run.done() && main_end(run) == End::Pull {
        ("모두 끝남, PR 만들기 전", Need::Look)
    } else if run.done() {
        ("모두 끝남, 합치기 전", Need::Look)
    } else if run.halted {
        ("멈춤", Need::Look)
    } else if doubtful {
        ("확인할 단계 있음", Need::Look)
    } else if failed {
        ("실패한 단계 있음", Need::Failed)
    } else {
        ("진행 중", Need::None)
    };
    (format!("작업 {done}/{} {state}", run.parts.len()), need)
}

impl Jihwi {
    /// 저장해 둔 작업을 불러온다. 사람이 이어 하기를 고를 때까지 아무것도 실행하지 않는다.
    pub fn load_runs(&mut self, file: &Path, grounds: PathBuf) {
        self.runs.grounds = grounds;
        let loaded = Journal::open(file).and_then(|journal| {
            let _ = journal.sync_rules(&ledger::default_rules(ledger::now_secs()));
            let runs = journal.open_runs();
            self.runs.journal = Some(journal);
            runs
        });
        self.load_errands();
        self.load_deeds();
        let (runs, broken) = match loaded {
            Ok(loaded) => loaded,
            Err(e) => {
                self.works.warning = Some(Alert::failed(format!("{e:#}")));
                return;
            }
        };
        self.runs.record_event(
            "boot",
            "jihwi",
            "ledger",
            "규칙 동기화 및 작업 기록 로드",
            &format!("진행 중 작업 {}개", runs.len()),
        );
        let mut notes = match &runs[..] {
            [] => Vec::new(),
            [run] => vec![format!(
                "끝맺지 않은 작업이 있음: {}. ⌘P로 보기",
                title(&run.plan.task)
            )],
            runs => vec![format!(
                "끝맺지 않은 작업이 {}개 있음. ⌘P로 보기",
                runs.len()
            )],
        };
        if broken > 0 {
            notes.push(format!("저장된 작업 {broken}개를 해석할 수 없음"));
        }
        if !notes.is_empty() {
            self.works.warning = Some(notes.join(". ").into());
        }
        // 세션이 남아 있을 수 있으면 `load_sessions`가 확인한 뒤에 정한다.
        let runs = runs.into_iter();
        self.runs.list = match self.stay {
            Some(_) => runs.map(Live::new).collect(),
            None => runs.map(|r| Live::new(r.restore())).collect(),
        };
        self.runs.shown = None;
        self.runs.refresh_ledger_file();
    }

    /// 지금 보거나 고른 작업
    pub fn run_now(&self) -> Option<&Run> {
        self.runs.now().map(|l| &l.run)
    }

    /// 끝맺지 않은 모든 작업. 먼저 시작한 것부터
    pub fn all_runs(&self) -> impl Iterator<Item = &Run> {
        self.runs.list.iter().map(|l| &l.run)
    }

    pub(crate) fn run_of(&self, place: &Place) -> Option<&Run> {
        self.runs.get(&place.run).map(|l| &l.run)
    }

    pub(crate) fn has_run(&self) -> bool {
        !self.runs.list.is_empty()
    }

    /// 작업이 하나면 바로 열고, 여럿이면 목록에서 고르게 한다.
    pub(crate) fn show_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_run() {
            if let Some(live) = self.runs.now_mut() {
                live.editing = false;
            }
            self.works.mode = if self.runs.list.len() > 1 {
                Mode::Runs
            } else {
                Mode::Run
            };
            self.clear_input(window, cx);
            cx.notify();
        }
    }

    /// 작업 화면에서 목록으로 돌아간다. 작업이 하나면 목록이 없다.
    pub(crate) fn leave_run(&mut self) -> bool {
        let leaves = matches!(self.works.mode, Mode::Run) && self.runs.list.len() > 1;
        if leaves {
            if let Some(live) = self.runs.now_mut() {
                live.editing = false;
            }
            self.works.mode = Mode::Runs;
        }
        leaves
    }

    pub(crate) fn step_runs(&mut self, by: isize) {
        let order = self.runs.order();
        let now = self.runs.now().map(|l| &l.run.id);
        let at = order.iter().position(|l| Some(&l.run.id) == now);
        let next = at.unwrap_or(0).saturating_add_signed(by);
        let next = order.get(next.min(order.len().saturating_sub(1)));
        self.runs.shown = next.map(|l| l.run.id.clone());
    }

    pub(crate) fn open_run(&mut self, cx: &mut Context<Self>) {
        if self.has_run() {
            if let Some(live) = self.runs.now_mut() {
                live.editing = false;
            }
            self.works.mode = Mode::Run;
            cx.notify();
        }
    }

    /// 계획 화면의 계획을 시작한다. 시작하지 못하면 계획을 그대로 둔다.
    pub(crate) fn begin_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Plan(planned) = &self.works.mode else {
            return;
        };
        if self.runs.busy {
            self.works.warning = Some("다른 작업을 시작하거나 끝맺는 중. 잠시 뒤에 다시".into());
            return;
        }
        if planned.plan.steps.iter().any(|s| s.assigned.is_none()) {
            self.works.warning = Some("모델을 고르지 않은 단계가 있음".into());
            return;
        }
        let Mode::Plan(planned) = std::mem::take(&mut self.works.mode) else {
            return;
        };
        let (mut plan, root) = (planned.plan.clone(), planned.cwd.clone());
        let grant = planned.draft.grant;
        plan.assign_others(
            &self.works.rules,
            &self.usable_models(),
            &self.budget_states(),
        );
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let id = now.map_or(0, |d| d.as_millis()).to_string();
        self.runs.busy = true;
        self.clear_input(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let folder = root.clone();
            let repo = cx
                .background_spawn(async move { Repo::find(&folder) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.runs.busy = false;
                if repo.is_none() && this.works_in(&root) {
                    this.works.warning = Some(
                        "git 저장소가 아닌 폴더에서는 한 작업씩만 할 수 있음. 앞의 작업을 먼저 끝맺으세요"
                            .into(),
                    );
                    if this.browsing() {
                        this.works.mode = Mode::Plan(planned);
                    }
                    cx.notify();
                    return;
                }
                let shared = repo.as_ref().is_some_and(|new| {
                    this.all_runs()
                        .any(|r| r.repo.as_ref().is_some_and(|old| old.top == new.top))
                });
                let mut run = Run::new(id.clone(), plan, root, repo);
                run.grant = grant;
                if shared {
                    let note = "같은 저장소의 다른 작업이 바꾼 것은 합칠 때까지 보이지 않음";
                    run.note = Some(match run.note.take() {
                        Some(old) => format!("{old}. {note}"),
                        None => note.into(),
                    });
                    this.works.warning = Some(Alert::info(note));
                }
                this.runs.list.push(Live::new(run));
                this.runs.shown = Some(id.clone());
                this.slow_run();
                // 그사이 다른 화면을 열었으면 그대로 두고 뒤에서 시작한다.
                if this.browsing() {
                    this.works.mode = Mode::Run;
                    this.clear_input(window, cx);
                }
                this.drive(&id, Vec::new(), cx);
            })
            .ok();
        })
        .detach();
    }

    /// 워크플로우의 실행을 뒤에서 시작한다. 보고 있는 화면은 바꾸지 않는다.
    pub(crate) fn begin_with(
        &mut self,
        root: PathBuf,
        // PR로 낼 일은 올리지 않은 내 커밋이 섞이지 않게 원격의 최신 커밋에서 시작한다.
        latest: bool,
        make: impl FnOnce(String, Option<Repo>) -> Run + 'static,
        cx: &mut Context<Self>,
    ) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let id = now.map_or(0, |d| d.as_millis()).to_string();
        self.runs.busy = true;
        cx.spawn(async move |this, cx| {
            let folder = root.clone();
            let repo = cx
                .background_spawn(async move {
                    let repo = Repo::find(&folder);
                    if latest {
                        repo.map(Repo::from_origin)
                    } else {
                        repo
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.runs.busy = false;
                if repo.is_none() && this.works_in(&root) {
                    let why = "git 저장소가 아닌 폴더에서 다른 작업이 돌고 있어 시작하지 않음";
                    this.works.warning = Some(why.into());
                    if let Some(address) = make(id, None).origin.and_then(|o| o.back) {
                        this.handler_failed(&address, why, cx);
                    }
                    cx.notify();
                    return;
                }
                this.runs.list.push(Live::new(make(id.clone(), repo)));
                this.slow_run();
                this.drive(&id, Vec::new(), cx);
            })
            .ok();
        })
        .detach();
    }

    /// 격리하지 못하는 작업이 이미 그 폴더나 그 안팎에서 도는지
    fn works_in(&self, root: &Path) -> bool {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
        let root = real(root);
        self.all_runs().filter(|r| r.repo.is_none()).any(|r| {
            let other = real(&r.root);
            root.starts_with(&other) || other.starts_with(&root)
        })
    }

    /// 엔진이 시킨 일을 하고, 더 시작할 단계가 있으면 이어서 시작한다.
    pub(crate) fn drive(&mut self, id: &str, actions: Vec<Action>, cx: &mut Context<Self>) {
        let mut touched = BTreeSet::from([id.to_owned()]);
        let mut queue: VecDeque<(String, Action)> =
            actions.into_iter().map(|a| (id.to_owned(), a)).collect();
        loop {
            let Some((id, action)) = queue.pop_front() else {
                let more = self.next_steps();
                if more.is_empty() {
                    break;
                }
                queue.extend(more);
                continue;
            };
            let more = match self.keep_before(&id, &action) {
                Ok(()) => self.act(&id, action, cx),
                Err((part, why)) => {
                    let live = self.runs.get_mut(&id);
                    live.map(|l| l.run.checked(part, Err(why)))
                        .unwrap_or_default()
                }
            };
            queue.extend(more.into_iter().map(|a| (id.clone(), a)));
            touched.insert(id);
        }
        for id in &touched {
            self.save_run(id);
        }
        self.refresh(cx);
    }

    /// 명령 단계는 배포처럼 두 번 하면 안 되는 일일 수 있다. 시작했다고 먼저 적어 두어, 그사이
    /// 앱이 꺼져도 다시 켰을 때 저절로 되풀이하지 않게 한다. 적지 못하면 실행하지 않는다.
    fn keep_before(&self, id: &str, action: &Action) -> Result<(), (usize, String)> {
        let Action::Check { part, .. } = action else {
            return Ok(());
        };
        let (Some(journal), Some(live)) = (&self.runs.journal, self.runs.get(id)) else {
            return Ok(());
        };
        if live.run.plan.steps[*part].flow.kind != Kind::Command {
            return Ok(());
        }
        let saved = journal.save(&live.run);
        saved.map_err(|e| {
            let why = format!("시작했다고 적어 두지 못해 명령을 실행하지 않음. {e:#}");
            (*part, why)
        })
    }

    /// 자리가 났을 때 기다리던 단계를 시작한다.
    pub(crate) fn start_waiting(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.runs.list.first().map(|l| l.run.id.clone()) {
            self.drive(&id, Vec::new(), cx);
        }
    }

    /// PC 자원 압박도를 반영한 현재 동시 실행 세션 상한.
    pub(crate) fn effective_sessions(&self) -> usize {
        effective_session_limit(self.works.settings.sessions, self.metrics.host.pressure())
    }

    /// 남은 세션 수만큼 먼저 시작한 작업부터 다음 단계를 고른다.
    fn next_steps(&mut self) -> Vec<(String, Action)> {
        let limit = self.effective_sessions();
        let mut used: usize = self.all_runs().map(Run::sessions).sum();
        let mut found = Vec::new();
        for live in &mut self.runs.list {
            let run = &mut live.run;
            let elsewhere = used - run.sessions();
            let actions = run.start_ready(limit, elsewhere);
            found.extend(actions.into_iter().map(|a| (run.id.clone(), a)));
            used = elsewhere + run.sessions();
            // 앞 작업의 토론이 자리 셋을 기다리는데 뒤 작업이 하나씩 채가지 않게 한다.
            if run.waits_for_room() {
                break;
            }
        }
        found
    }

    pub(crate) fn save_run(&mut self, id: &str) {
        let proofs = self.runs.get_mut(id).map(|l| l.run.take_proofs());
        for proof in proofs.unwrap_or_default() {
            if let Err(e) = self.runs.prove(&proof) {
                self.works.warning = Some(Alert::failed(format!("확인 기록을 남기지 못함. {e:#}")));
            }
        }
        if let (Some(journal), Some(live)) = (&self.runs.journal, self.runs.get(id))
            && let Err(e) = journal.save(&live.run)
        {
            self.works.warning = Some(Alert::failed(format!("작업을 저장하지 못함. {e:#}")));
        }
        if let Some(run) = self.runs.get(id).map(|l| &l.run)
            && run.origin.is_some()
        {
            let run = run.clone();
            self.log_flow(&run, None);
        }
        if let Some(live) = self.runs.get_mut(id) {
            let (run, mut seen) = (live.run.clone(), std::mem::take(&mut live.seen));
            self.steps_changed(&run, &mut seen);
            if let Some(live) = self.runs.get_mut(id) {
                live.seen = seen;
            }
        }
        self.runs.refresh_ledger_file();
    }

    fn act(&mut self, id: &str, action: Action, cx: &mut Context<Self>) -> Vec<Action> {
        let ledger_root = self.runs.ledger_root();
        let Some(live) = self.runs.get_mut(id) else {
            return Vec::new();
        };
        let run = &mut live.run;
        let (id, repo, root, run_goal) = (
            run.id.clone(),
            run.repo.clone(),
            run.root.clone(),
            run.plan.task.clone(),
        );
        let grant = run.grant;
        let place = |seat, who| Place {
            run: id.clone(),
            seat,
            who,
        };
        match action {
            Action::Prepare {
                part,
                turn,
                seat,
                commits,
            } => {
                let folder = self.runs.folder(&id).join(seat.to_string());
                self.in_background(
                    id,
                    cx,
                    move || match repo {
                        Some(repo) => repo.prepare(&folder, &commits),
                        None => Ok(Ground {
                            cwd: root,
                            conflicts: Vec::new(),
                            start: None,
                        }),
                    },
                    move |run, ground| run.prepared(part, turn, ground),
                );
                Vec::new()
            }
            Action::Seal {
                part,
                turn,
                seat,
                title,
                wanted,
                start,
                hush,
            } => {
                let folder = self.runs.folder(&id).join(seat.to_string());
                self.in_background(
                    id,
                    cx,
                    move || {
                        let repo = repo.as_ref();
                        repo.map(|r| r.seal(&folder, &title, &wanted, start.as_deref(), &hush))
                            .transpose()
                    },
                    move |run, commit| run.sealed(part, turn, commit),
                );
                Vec::new()
            }
            Action::Review {
                part,
                turn,
                by,
                cwd,
                prompt,
            } => {
                let stop = Arc::new(AtomicBool::new(false));
                live.reviews.push(stop.clone());
                let review = self.works.review.clone();
                self.in_background(
                    id,
                    cx,
                    move || review(&by, cwd, &prompt, &stop),
                    move |run, verdict| run.reviewed(part, turn, verdict),
                );
                Vec::new()
            }
            Action::Start {
                seat,
                who,
                assigned,
                cwd,
                prompt,
            } => {
                let root = ledger_root.as_deref();
                let root = root.filter(|_| !run.needs_whole_prompt(seat));
                let prompt = self.brief(
                    root,
                    &format!("run:{id}:seat-{seat}"),
                    &run_goal,
                    "긴 단계 지시",
                    &prompt,
                );
                self.leave_seat(&place(seat, who));
                let spec = Spec {
                    provider: assigned.provider,
                    model: Some(assigned.model),
                    effort: assigned.effort,
                    cwd,
                    resume: None,
                    prompt,
                    read_only: self.may_not_act(&place(seat, who)),
                    grant,
                    wide: self.works.settings.wide,
                };
                if let Some((key, _)) = self.open_session(spec, false, cx) {
                    self.works.seat(key, place(seat, who));
                    return Vec::new();
                }
                let reason = self.works.warning.as_deref().unwrap_or_default().to_owned();
                let live = self.runs.get_mut(&id);
                live.map(|l| l.run.exited(seat, who, reason, false))
                    .unwrap_or_default()
            }
            Action::Send { seat, who, prompt } => {
                let Some(work) = self.works.seated(&place(seat, who)) else {
                    return run.exited(seat, who, "세션이 없음".into(), false);
                };
                if !run.debating(seat)
                    && full_percent(work.record.usage, &self.works.settings).is_some()
                {
                    return run.renew(seat);
                }
                let key = work.key;
                let receiver = work.record.address.clone();
                let root = ledger_root.as_deref();
                let root = root.filter(|_| !run.needs_whole_prompt(seat));
                let prompt = self.brief(root, &receiver, &run_goal, "긴 추가 지시", &prompt);
                self.works.tell(key, &prompt);
                Vec::new()
            }
            Action::Check {
                part,
                seat,
                command,
                cwd,
            } => {
                let work = self.works.seated(&place(seat, 0));
                let address =
                    work.map_or_else(|| format!("run:{id}:{part}"), |w| w.record.address.clone());
                live.checking.insert(address.clone(), part);
                let sends = live.run.plan.steps[part].flow.kind == Kind::Command
                    && outbound(&command).is_some();
                self.set_check(&address, &command, cwd.clone());
                if !sends {
                    self.run_check(&address, cx);
                    return Vec::new();
                }
                self.look_before_sending(id, part, address, command, cwd, cx);
                Vec::new()
            }
            Action::Close { seat, who } => {
                self.leave_seat(&place(seat, who));
                Vec::new()
            }
        }
    }

    /// 밖으로 나간 비밀값은 되돌릴 수 없으므로 올리는 명령을 실행하기 전에 커밋을 본다.
    fn look_before_sending(
        &mut self,
        id: String,
        part: usize,
        address: String,
        command: String,
        cwd: PathBuf,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { worktree::leaks_to_push(&cwd, &command) })
                .await;
            this.update(cx, |this, cx| {
                // 그사이 멈췄거나 버렸으면 실행하지 않는다.
                let Some(live) = this.runs.get_mut(&id) else {
                    return;
                };
                if live.checking.get(&address) != Some(&part) {
                    return;
                }
                // 저장소가 아니면 올릴 커밋이 없다.
                let leaks = live.run.unseen(found.unwrap_or_default());
                if leaks.is_empty() {
                    this.run_check(&address, cx);
                    return;
                }
                live.checking.remove(&address);
                let actions = live.run.leaked(part, leaks);
                this.drop_check(&address);
                this.drive(&id, actions, cx);
            })
            .ok();
        })
        .detach();
    }

    /// 느린 git 명령을 뒤에서 실행하고 결과를 엔진에 알린다.
    fn in_background<T: Send + 'static>(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        then: impl FnOnce(&mut Run, Result<T>) -> Vec<Action> + 'static,
    ) {
        if let Some(live) = self.runs.get_mut(&id) {
            live.pending += 1;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { work() }).await;
            this.update(cx, |this, cx| {
                // 그사이 버린 작업이면 할 일이 없다.
                if let Some(live) = this.runs.get_mut(&id) {
                    live.pending -= 1;
                    let actions = then(&mut live.run, result);
                    this.drive(&id, actions, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn leave_seat(&mut self, place: &Place) {
        let key = self.works.seated(place).map(|w| w.key);
        if let Some(work) = key.and_then(|key| self.works.remove(key)) {
            self.drop_check(&work.record.address);
            work.agent.close();
        }
    }

    /// 작업에 속한 세션의 한 차례가 끝났다.
    pub(crate) fn seat_answered(
        &mut self,
        place: &Place,
        answer: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = self.runs.get_mut(&place.run) {
            let actions = live.run.answered(place.seat, place.who, answer);
            self.drive(&place.run, actions, cx);
        }
    }

    pub(crate) fn seat_left(
        &mut self,
        place: &Place,
        reason: String,
        by_hand: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = self.runs.get_mut(&place.run) {
            let actions = live.run.exited(place.seat, place.who, reason, by_hand);
            self.drive(&place.run, actions, cx);
        }
    }

    pub(crate) fn seat_checked(
        &mut self,
        address: &str,
        outcome: Result<Outcome, String>,
        cx: &mut Context<Self>,
    ) {
        for live in &mut self.runs.list {
            if let Some(part) = live.checking.remove(address) {
                let id = live.run.id.clone();
                let actions = live.run.checked(part, outcome);
                self.drive(&id, actions, cx);
                return;
            }
        }
    }

    /// 긴 지시는 파일로 남기고 짧은 글로 바꾼다. `root`가 없으면 원문을 그대로 쓴다.
    fn brief(
        &mut self,
        root: Option<&Path>,
        receiver: &str,
        goal: &str,
        what: &str,
        prompt: &str,
    ) -> String {
        let (prompt, packet) =
            ledger::prompt_or_packet(root, "step", "coordinator", receiver, goal, None, prompt);
        if let Some(packet) = packet {
            self.runs.record_packet(&packet);
            self.runs.record_event(
                "packet",
                "coordinator",
                receiver,
                &format!("{what} 패킷화 ({})", packet.id),
                &packet.file_path.display().to_string(),
            );
            self.runs.refresh_ledger_file();
        }
        prompt
    }

    /// 토론하거나 조사만 하는 세션은 파일을 고칠 수 없으므로 승인 요청을 앱이 거부한다.
    pub(crate) fn may_not_act(&self, place: &Place) -> bool {
        self.run_of(place).is_some_and(|r| r.reads_only(place.seat))
    }

    /// 끝맺지 않은 작업에 속한 세션. 작업을 합치거나 버리기 전에는 정리하지 않는다.
    pub(crate) fn on_duty(&self, address: &str) -> bool {
        self.works
            .member_of(address)
            .is_some_and(|id| self.runs.get(id).is_some())
            || self
                .works
                .seat_of(address)
                .and_then(|place| self.run_of(place)?.part_at(place.seat))
                .is_some()
    }

    /// 대기 중인 단계의 모델·effort를 현재 구독 예산, 프로바이더 부하, PC 자원에 맞춰 재배치한다.
    pub(crate) fn rebalance_runs(&mut self) {
        let models = self.usable_models();
        if models.is_empty() {
            return;
        }
        let budgets = self.budget_states();
        let resources = self.resource_context();
        let rules = self.works.rules.clone();
        let mut updates: Vec<(String, Vec<String>)> = Vec::new();
        for live in &mut self.runs.list {
            let changed = live
                .run
                .rebalance_waiting(&rules, &models, &budgets, &resources);
            if !changed.is_empty() {
                updates.push((
                    live.run.id.clone(),
                    changed.into_iter().map(|(_, s)| s).collect(),
                ));
            }
        }
        if updates.is_empty() {
            return;
        }
        for (id, summaries) in updates {
            for summary in summaries {
                self.runs
                    .record_event("rebalance", "router", &id, &summary, "");
            }
            self.save_run(&id);
        }
        self.runs.refresh_ledger_file();
    }

    /// 구독 사용량이 부족해지면 동시에 도는 세션을 줄이고 대기 단계를 재배치한다.
    pub(crate) fn slow_run(&mut self) {
        let budgets = self.budget_states();
        let low = |s: &BudgetState| matches!(s, BudgetState::Low | BudgetState::Exhausted);
        let short: Vec<Provider> = budgets
            .into_iter()
            .filter(|(_, s)| low(s))
            .map(|(p, _)| p)
            .collect();
        let runs = self.runs.list.iter_mut().map(|l| &mut l.run);
        let slowed: Vec<String> = runs
            .filter_map(|r| r.slow_down(&short).then(|| r.id.clone()))
            .collect();
        for id in slowed {
            self.save_run(&id);
        }
        self.rebalance_runs();
    }

    pub(crate) fn close_seats(&mut self, id: &str) -> Vec<crate::work::Work> {
        let mut checking = HashMap::new();
        if let Some(live) = self.runs.get_mut(id) {
            for stop in live.reviews.drain(..) {
                stop.store(true, Ordering::Release);
            }
            checking = std::mem::take(&mut live.checking);
        }
        let closing = self.works.take_seated(id);
        for work in &closing {
            self.drop_check(&work.record.address);
            work.agent.close();
        }
        for address in checking.into_keys() {
            self.drop_check(&address);
        }
        closing
    }

    /// 그 작업의 세션을 모두 끝낸다. 하던 변경은 worktree에 남아 이어 할 수 있다.
    pub(crate) fn halt(&mut self, id: &str) {
        if let Some(live) = self.runs.get_mut(id).filter(|l| !l.run.done()) {
            live.run.halt();
            self.close_seats(id);
            self.save_run(id);
        }
    }

    /// 보고 있는 작업을 멈춘다. 비는 자리는 다른 작업이 쓴다.
    pub(crate) fn halt_run(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.run_now().map(|r| r.id.clone()) {
            self.halt(&id);
            self.start_waiting(cx);
        }
    }

    /// 다시 붙은 세션의 자리를 보고 작업을 하던 곳부터 잇는다. 이을 수 없는 작업은 사람을 기다린다.
    pub(crate) fn recover_runs(&mut self) -> Vec<(String, Vec<Action>)> {
        let mut found = Vec::new();
        for live in std::mem::take(&mut self.runs.list) {
            let id = live.run.id.clone();
            let alive = |seat, who| {
                let run = id.clone();
                self.works.seated(&Place { run, seat, who }).is_some()
            };
            let (run, actions) = live.run.recover(alive);
            let halted = run.halted;
            self.runs.list.push(Live::new(run));
            if halted {
                self.close_seats(&id);
            }
            self.save_run(&id);
            found.push((id, actions));
        }
        found
    }

    pub(crate) fn halt_all(&mut self) {
        let ids: Vec<String> = self.all_runs().map(|r| r.id.clone()).collect();
        for id in ids {
            self.halt(&id);
        }
    }

    pub(crate) fn can_halt(&self) -> bool {
        self.purpose() == Purpose::Run && self.run_now().is_some_and(|r| !r.halted && !r.done())
    }

    pub(crate) fn edit_run_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = self.runs.now_mut() else {
            return;
        };
        let Some(part) = live.row.checked_sub(1) else {
            return;
        };
        if live.run.can_reassign(part) {
            live.editing = true;
            let cmd = live.run.plan.steps[part].check.clone().unwrap_or_default();
            self.type_text(&cmd, window, cx);
        } else {
            self.works.warning = Some("도는 단계와 끝난 단계의 완료 명령은 바꿀 수 없음".into());
        }
        cx.notify();
    }

    pub(crate) fn finish_run_check(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = self.runs.now_mut() else {
            return;
        };
        live.editing = false;
        let id = live.run.id.clone();
        if let Some(part) = live.row.checked_sub(1) {
            if live.run.set_check(part, Some(text.to_owned())) {
                self.save_run(&id);
            } else {
                self.works.warning =
                    Some("도는 단계와 끝난 단계의 완료 명령은 바꿀 수 없음".into());
            }
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn leave_run_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !matches!(self.works.mode, Mode::Run) || !self.runs.editing_check() {
            return false;
        }
        if let Some(live) = self.runs.now_mut() {
            live.editing = false;
        }
        self.clear_input(window, cx);
        cx.notify();
        true
    }

    /// 고른 단계가 사람의 판단을 기다리는지
    pub(crate) fn doubtful_row(&self) -> Option<usize> {
        let live = self.runs.now()?;
        let (part, run) = (live.row.checked_sub(1)?, &live.run);
        matches!(run.parts.get(part)?.phase, Phase::Doubtful(_)).then_some(part)
    }

    /// 확인이 필요한 단계를 받아들이거나 다시 맡긴다.
    pub(crate) fn settle_step(&mut self, accept: bool, cx: &mut Context<Self>) {
        let part = self.doubtful_row();
        if let (Some(part), Some(live)) = (part, self.runs.now_mut()) {
            let run = &mut live.run;
            let id = run.id.clone();
            if accept {
                run.accept(part);
            } else if !run.reject(part) {
                run.retry(part);
            }
            self.works.calm();
            self.drive(&id, Vec::new(), cx);
        }
    }

    /// 검토가 한 말에 사람의 말을 붙여 고친 단계를 다시 시킨다.
    pub(crate) fn object_run(&mut self, note: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Object(id) = std::mem::replace(&mut self.works.mode, Mode::Inbox) else {
            return;
        };
        if self.runs.get_mut(&id).is_some_and(|l| l.run.object(note)) {
            self.works.calm();
            self.drive(&id, Vec::new(), cx);
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn seat_replied(&mut self, place: &Place, model: String) {
        if let Some(live) = self.runs.get_mut(&place.run) {
            live.run.replied(place.seat, place.who, model);
            self.save_run(&place.run);
        }
    }

    pub(crate) fn step_run(&mut self, down: isize, right: isize, cx: &mut Context<Self>) {
        let models = self.usable_models();
        let Some(live) = self.runs.now_mut() else {
            return;
        };
        let run = &mut live.run;
        let at = live.row.saturating_add_signed(down);
        live.row = at.min(run.parts.len());
        if right != 0 {
            let id = run.id.clone();
            match live.row.checked_sub(1) {
                None => run.turn_pattern(right),
                Some(part) if !by_agent(run, part) => {
                    self.works.warning = Some("모델을 쓰지 않는 단계".into());
                }
                Some(part) if run.can_reassign(part) => {
                    let step = &mut run.plan.steps[part];
                    step.assigned = turn_model(step.assigned.as_ref(), &models, right);
                }
                Some(_) => {
                    self.works.warning = Some("도는 단계와 끝난 단계는 바꿀 수 없음".into());
                }
            }
            self.drive(&id, Vec::new(), cx);
        }
        cx.notify();
    }

    /// 패턴 줄에서는 동시 세션 수를, 실패한 단계는 다시 맡기고, 기다리는 단계는 effort를 바꾼다.
    pub(crate) fn turn_run(&mut self, cx: &mut Context<Self>) {
        let models = self.usable_models();
        let Some(live) = self.runs.now_mut() else {
            return;
        };
        let run = &mut live.run;
        let id = run.id.clone();
        match live.row.checked_sub(1) {
            None if run.repo.is_none() => {
                self.works.warning = Some("git 저장소가 아니면 한 단계씩만 실행할 수 있음".into());
            }
            None => run.plan.turn_together(),
            Some(part) if run.retry(part) => {}
            Some(part) if run.can_reassign(part) => {
                if let Some(assigned) = &mut run.plan.steps[part].assigned {
                    turn_effort(assigned, &models);
                }
            }
            Some(_) => {}
        }
        self.drive(&id, Vec::new(), cx);
    }

    pub(crate) fn enter_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = self.runs.now_mut() else {
            return;
        };
        let id = live.run.id.clone();
        if let Some(part) = live.row.checked_sub(1) {
            let work = live.run.parts[part]
                .seat
                .and_then(|seat| self.works.seated(&live.place(seat, 0)));
            let Some(address) = work.map(|w| w.record.address.clone()) else {
                self.works.warning = Some("이 단계의 세션이 지금은 없음".into());
                return;
            };
            self.works.mode = Mode::Browse;
            self.selected = Some(address);
            self.detail = Detail::Open;
            if let Some(index) = self.selected_index() {
                self.reveal(index, window, cx);
            }
        } else if live.run.resting() {
            if let Some(watch) = &live.run.watch {
                cx.open_url(&watch.url);
            }
        } else if live.run.done() {
            let end = main_end(&live.run);
            self.ask_end(end, cx);
        } else if live.run.halted && live.pending > 0 {
            self.works.warning = Some("하던 일을 정리하는 중. 잠시 뒤에 다시".into());
        } else if live.run.halted {
            // 이슈가 취소돼 멈춘 것도 사람이 이어 하기로 한 것이다.
            if let Some(origin) = live.run.origin.as_mut().filter(|o| o.dropped.is_some()) {
                (origin.dropped, origin.kept) = (None, true);
            }
            live.run.resume();
            self.drive(&id, Vec::new(), cx);
        }
        cx.notify();
    }

    /// 이슈로 시작한 작업의 확인 창에서 바꿔 고를 수 있는 끝맺기
    pub(crate) fn other_end(&self) -> Option<End> {
        let Mode::Confirm(Confirm {
            end: Some((id, end)),
            ..
        }) = &self.works.mode
        else {
            return None;
        };
        let run = &self.runs.get(id)?.run;
        run.issue().filter(|_| run.watch.is_none())?;
        match end {
            End::Pull => Some(End::Merge),
            End::Merge => Some(End::Pull),
            End::Discard | End::Resolve => None,
        }
    }

    /// 합치거나 버리기 전에 무엇이 바뀌는지 보여준다.
    pub(crate) fn ask_end(&mut self, end: End, cx: &mut Context<Self>) {
        if self.runs.busy {
            self.works.warning = Some("다른 작업을 시작하거나 끝맺는 중. 잠시 뒤에 다시".into());
            cx.notify();
            return;
        }
        let Some(run) = self.run_now() else {
            return;
        };
        let (id, repo, results) = (run.id.clone(), run.repo.clone(), run.results());
        let clash = run.clash.clone().filter(|_| end == End::Merge);
        // PR을 올리다 만난 충돌은 원격에서 난 것이라 내 폴더의 커밋과 견줄 수 없다.
        let stuck = end == End::Pull && run.clash.is_some();
        let from = run.rework_start().unwrap_or("HEAD").to_owned();
        cx.spawn(async move |this, cx| {
            let found = repo.clone();
            let (changes, diff_stat, diff, same, slug) = cx
                .background_spawn(async move {
                    // 그사이 사용자가 커밋했으면 충돌이 없어졌을 수 있어 먼저 다시 합쳐 본다.
                    let now = found.as_ref().and_then(|r| r.head().ok());
                    let same = stuck || clash.is_some_and(|c| Some(c.head) == now);
                    let stat = if matches!(end, End::Merge | End::Pull) {
                        found
                            .as_ref()
                            .and_then(|r| r.diff_stat(&from, &results).ok().flatten())
                    } else {
                        None
                    };
                    let diff = if matches!(end, End::Merge | End::Pull) {
                        found
                            .as_ref()
                            .and_then(|r| r.diff_bundle(&from, &results).ok())
                            .filter(|b| !b.is_empty())
                    } else {
                        None
                    };
                    let slug = found.as_ref().filter(|_| end == End::Pull);
                    let slug = slug.map(|r| github::repo_of(&r.top));
                    let sum = found.map(|r| r.summary(&from, &results)).transpose();
                    (sum, stat, diff, same, slug)
                })
                .await;
            let end = if same { End::Resolve } else { end };
            this.update(cx, |this, cx| {
                let here = matches!(this.works.mode, Mode::Run);
                let same = this.run_now().is_some_and(|r| r.id == id);
                if here && same {
                    let slug = match slug.transpose() {
                        Ok(slug) => slug,
                        Err(e) => {
                            let why = format!("PR을 만들 수 없음. {e:#}");
                            this.works.warning = Some(Alert::failed(why));
                            cx.notify();
                            return;
                        }
                    };
                    let changes = changes.map(Option::flatten);
                    let confirm = this.confirm_run(end, repo, changes, diff_stat, diff, slug);
                    this.works.mode = Mode::Confirm(confirm);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn confirm_run(
        &self,
        end: End,
        repo: Option<Repo>,
        changes: Result<Option<String>>,
        diff_stat: Option<String>,
        diff: Option<jihwi_core::diff::DiffBundle>,
        slug: Option<String>,
    ) -> Confirm {
        let mut detail = Vec::new();
        let run = self.run_now();
        if end == End::Resolve {
            let clash = run.and_then(|r| r.clash.as_ref());
            let why = clash.map(|c| c.reason()).unwrap_or_default();
            let note = clash.map(|c| c.why.clone()).filter(|w| !w.is_empty());
            let name = run.map(|r| title(&r.plan.task)).unwrap_or_default();
            return Confirm {
                title: format!("충돌 풀기: {name}"),
                detail: vec![
                    why,
                    "새 세션이 양쪽의 변경을 함께 살려 고칩니다. 구독 사용량이 듭니다.".into(),
                    "작업용 폴더에서만 고칩니다. 끝나면 합칠지 다시 묻습니다.".into(),
                ],
                end: run.map(|r| (r.id.clone(), end)),
                note,
                ..Confirm::default()
            };
        }
        match (&repo, end) {
            (None, _) => detail.push("파일은 이미 폴더에 있고 그대로 둡니다.".to_owned()),
            (Some(repo), End::Merge) => {
                detail.push(format!(
                    "폴더: {}",
                    shorten(&repo.top.display().to_string())
                ));
                detail.push(format!(
                    "브랜치: {}",
                    repo.branch.as_deref().unwrap_or("없음")
                ));
            }
            (Some(_), End::Pull) if run.is_some_and(Run::reworked) => {
                let watch = run.and_then(|r| r.watch.as_ref());
                detail.extend(watch.map(|w| format!("GitHub: {} PR #{}", w.slug, w.number)));
                detail.extend(watch.map(|w| format!("브랜치: {}", w.branch)));
                detail.push(
                    "이미 올린 PR에 커밋 하나를 더 올립니다. 원래 폴더는 바뀌지 않습니다.".into(),
                );
            }
            (Some(repo), End::Pull) => {
                let branch = run.and_then(Run::pull_text).map(|(branch, ..)| branch);
                detail.push(format!("GitHub: {}", slug.unwrap_or_default()));
                detail.push(format!(
                    "새 브랜치: {} → {}",
                    branch.unwrap_or_default(),
                    repo.branch.as_deref().unwrap_or("없음")
                ));
                detail.push(
                    "이 저장소를 볼 수 있는 사람 모두에게 보입니다. 원래 폴더는 바뀌지 않습니다."
                        .into(),
                );
                detail.push(
                    "올린 뒤 CI 실패, 충돌, 리뷰가 생기면 새 세션이 고치고 다시 올릴지 묻습니다. 그때 구독 사용량이 듭니다."
                        .into(),
                );
            }
            (Some(_), End::Discard) => {
                detail.push("작업용 폴더와 그 안의 변경을 지웁니다. 되돌릴 수 없습니다.".into());
                detail.push("원래 폴더는 바뀌지 않습니다.".into());
                if let Some(watch) = run.and_then(|r| r.watch.as_ref()) {
                    let text = format!(
                        "PR #{}은 GitHub에 그대로 두고 더 지켜보지 않습니다.",
                        watch.number
                    );
                    detail.push(text);
                }
            }
            (Some(_), End::Resolve) => {}
        }
        if repo.is_some() {
            detail.push(match changes {
                Ok(Some(changes)) => format!("변경: {changes}"),
                Ok(None) => "변경: 없음".into(),
                Err(e) => format!("변경을 읽지 못함. {e:#}"),
            });
        }
        let unchecked = run.map_or(0, |r| {
            let unchecked = |&i: &usize| r.parts[i].phase == Phase::Unchecked && !r.told(i);
            (0..r.parts.len()).filter(unchecked).count()
        });
        let keeps = matches!(end, End::Merge | End::Pull);
        if keeps && unchecked > 0 {
            detail.push(format!(
                "명령으로 확인하지 않은 단계가 {unchecked}개 있습니다."
            ));
        }
        let count = |f: fn(&jihwi_core::run::Part) -> bool| {
            run.map_or(0, |r| r.parts.iter().filter(|p| f(p)).count())
        };
        let accepted = count(|p| p.phase == Phase::Accepted);
        let unreviewed = count(|p| p.unreviewed);
        if keeps && accepted > 0 {
            detail.push(format!(
                "문제를 보고도 받아들인 단계가 {accepted}개 있습니다."
            ));
        }
        if keeps && unreviewed > 0 {
            detail.push(format!(
                "교차 검토를 받지 못한 단계가 {unreviewed}개 있습니다."
            ));
        }
        let guards = run.map_or(Vec::new(), |r| {
            r.parts
                .iter()
                .flat_map(|p| p.guards.clone())
                .collect::<Vec<_>>()
        });
        if keeps && !guards.is_empty() {
            detail.push(format!(
                "검사를 정하는 파일을 고쳤습니다: {}",
                guards.join(", ")
            ));
        }
        let mut notes = Vec::new();
        if end == End::Pull
            && run.is_some_and(|r| r.watch.is_none())
            && let Some((_, title, body)) = run.and_then(Run::pull_text)
        {
            notes.push(format!("제목: {title}\n\n{body}"));
        }
        if keeps && let Some(run) = run {
            let resolved = run.resolved_notes();
            if !resolved.is_empty() {
                let written: Vec<&str> = resolved.into_iter().filter(|n| !n.is_empty()).collect();
                // PR을 고친 단계는 CI나 리뷰 때문일 수도 있다.
                let who = match run.reworked() {
                    true => "고친 세션",
                    false => "충돌을 푼 세션",
                };
                if written.is_empty() {
                    detail.push(format!("{who}이 답을 남기지 않았습니다."));
                } else {
                    detail.push(format!("{who}의 답:"));
                    notes.push(written.join("\n---\n"));
                }
            }
        }
        if let Some(stat) = diff_stat {
            notes.push(format!("변경 파일:\n{stat}"));
        }
        let note = (!notes.is_empty()).then(|| notes.join("\n\n"));
        detail.push("이 작업의 세션을 모두 끝냅니다. 대화 기록은 남습니다.".into());
        let name = run.map(|r| title(&r.plan.task)).unwrap_or_default();
        let (action, word) = match (end, &repo) {
            (End::Merge, Some(_)) => ("작업 합치기", None),
            (End::Pull, Some(_)) if run.is_some_and(Run::reworked) => ("PR에 더 올리기", None),
            (End::Pull, Some(_)) => ("PR 만들기", None),
            (End::Discard, Some(_)) => ("작업 버리기", Some("삭제")),
            (End::Resolve, _) | (_, None) => ("작업 끝맺기", None),
        };
        Confirm {
            title: format!("{action}: {name}"),
            detail,
            word,
            end: run.map(|r| (r.id.clone(), end)),
            go: match end {
                _ if repo.is_none() => Some("끝맺기"),
                End::Pull if run.is_some_and(Run::reworked) => Some("더 올리기"),
                _ => None,
            },
            note,
            diff,
            ..Confirm::default()
        }
    }

    /// 충돌을 푸는 단계를 붙이고 바로 시작한다.
    fn resolve_run(&mut self, id: &str, cx: &mut Context<Self>) {
        let (models, budgets) = (self.usable_models(), self.budget_states());
        let Some(live) = self.runs.get_mut(id) else {
            return;
        };
        if live.run.resolve(&self.works.rules, &models, &budgets) {
            live.row = live.run.parts.len();
            self.runs.shown = Some(id.to_owned());
            self.works.mode = Mode::Run;
            self.drive(id, Vec::new(), cx);
        }
    }

    pub(crate) fn end_run(&mut self, id: &str, end: End, cx: &mut Context<Self>) {
        if end == End::Resolve {
            self.resolve_run(id, cx);
            return;
        }
        if self.runs.busy {
            self.works.warning = Some("다른 작업을 시작하거나 끝맺는 중. 잠시 뒤에 다시".into());
            return;
        }
        let Some(live) = self.runs.get_mut(id) else {
            return;
        };
        if end == End::Discard {
            live.run.halt();
            self.save_run(id);
        }
        let Some(run) = self.runs.get(id).map(|l| &l.run) else {
            return;
        };
        let (repo, results) = (run.repo.clone(), run.results());
        let busy = repo.as_ref().filter(|_| end == End::Merge);
        if busy.is_some_and(|r| self.settling(&r.top)) {
            self.works.warning = Some("앞에서 합친 결과를 확인하는 중. 끝난 뒤에 다시".into());
            cx.notify();
            return;
        }
        if let Some((_, name)) = busy.and_then(|r| self.busy_in(&r.top)) {
            let why = format!("‘{name}’ 세션이 합칠 폴더에서 일하는 중. 끝난 뒤에 다시");
            self.works.warning = Some(why.into());
            cx.notify();
            return;
        }
        let command = run.landing_check();
        let check = crate::ground::checker(self.run.clone(), command.clone());
        let (id, name) = (run.id.clone(), title(&run.plan.task));
        let folder = self.runs.folder(&id);
        let (text, gh) = (run.pull_text(), self.flows.gh.clone());
        let more = run.rework_result().zip(run.watch.clone());
        let parts = run.parts.len();
        let fresh = run.watch.is_none();
        self.runs.busy = true;
        let mut closing = Vec::new();
        if end == End::Discard {
            closing = self.close_seats(&id);
        }
        self.works.warning = Some(Alert::info(match end {
            End::Pull if !fresh => "고친 것을 PR에 올리는 중",
            End::Pull => "브랜치를 올리고 PR을 만드는 중",
            _ => "작업을 끝맺는 중",
        }));
        cx.spawn(async move |this, cx| {
            if end == End::Merge
                && let Some(repo) = repo.clone()
            {
                let place = folder.join("merge");
                let message = name.clone();
                let (merged, joined) = cx
                    .background_spawn(async move {
                        crate::undo::joining(&repo, || {
                            repo.merge(&results, &message, &place, check)
                        })
                    })
                    .await;
                let stopped = this.update(cx, |this, cx| {
                    this.keep_landed(joined, name, command, None);
                    let reason = match merged {
                        Ok(None) => return false,
                        Ok(Some(clash)) => this.note_clash(&id, clash),
                        Err(e) => format!("{e:#}"),
                    };
                    this.runs.busy = false;
                    this.works.warning = Some(Alert::failed(reason));
                    cx.notify();
                    true
                });
                if stopped.unwrap_or(true) {
                    return;
                }
            } else if end == End::Pull && !fresh {
                let Some((((commit, onto), watch), repo)) = more.zip(repo.clone()) else {
                    this.update(cx, |this, _| this.runs.busy = false).ok();
                    return;
                };
                let pushed = cx
                    .background_spawn(async move {
                        let fixing = watch.fixing.map_or("고치기", |f| f.title());
                        let message = format!("{fixing} (#{})", watch.number);
                        repo.offer_more(&commit, &watch.head, &onto, &message, &watch.branch)
                    })
                    .await;
                let stopped = this.update(cx, |this, cx| match pushed {
                    Ok(head) => {
                        let live = this.runs.get_mut(&id);
                        if let Some(watch) = live.and_then(|l| l.run.watch.as_mut()) {
                            watch.pushed(head, parts);
                        }
                        this.save_run(&id);
                        false
                    }
                    Err(e) => {
                        this.runs.busy = false;
                        let why = format!("PR에 올리지 못함. {e:#}");
                        this.works.warning = Some(Alert::failed(why));
                        cx.notify();
                        true
                    }
                });
                if stopped.unwrap_or(true) {
                    return;
                }
            } else if end == End::Pull
                && let (Some(repo), Some((branch, name, body))) = (repo.clone(), text)
            {
                let place = folder.join("merge");
                let made = cx
                    .background_spawn(async move {
                        let slug = github::repo_of(&repo.top)?;
                        let head = match repo.offer(&results, &name, &place, &branch, check)? {
                            Ok(head) => head,
                            Err(clash) => return Ok(Err(clash)),
                        };
                        let base = repo.branch.unwrap_or_default();
                        let url = gh.pull(&slug, &branch, &base, &name, &body)?;
                        let watch = crate::pulls::number_of(&url).map(|number| Watch {
                            slug,
                            number,
                            url: url.clone(),
                            branch,
                            head,
                            parts,
                            ..Watch::default()
                        });
                        anyhow::Ok(Ok((url, watch)))
                    })
                    .await;
                let stopped = this.update(cx, |this, cx| match made {
                    Ok(Ok((url, watch))) => {
                        if let Some(live) = this.runs.get_mut(&id) {
                            live.run.watch = watch;
                            if let Some(origin) = live.run.origin.as_mut() {
                                origin.pull = Some(url);
                            }
                        }
                        this.save_run(&id);
                        false
                    }
                    Ok(Err(clash)) => {
                        this.runs.busy = false;
                        let reason = this.note_clash(&id, clash);
                        this.works.warning = Some(Alert::failed(reason));
                        cx.notify();
                        true
                    }
                    Err(e) => {
                        this.runs.busy = false;
                        let why = format!("PR을 만들지 못함. {e:#}");
                        this.works.warning = Some(Alert::failed(why));
                        cx.notify();
                        true
                    }
                });
                if stopped.unwrap_or(true) {
                    return;
                }
            }
            if matches!(end, End::Merge | End::Pull) {
                let Ok(works) = this.update(cx, |this, _| this.close_seats(&id)) else {
                    return;
                };
                closing = works;
            }
            Self::wait_closed(&this, cx, &id, &closing).await;
            let left = folder.clone();
            let removed = cx
                .background_spawn(async move {
                    let removed = repo.map(|repo| repo.remove(&folder));
                    removed.transpose().map(drop)
                })
                .await;
            this.update(cx, |this, cx| {
                this.runs.busy = false;
                let run = this.runs.get(&id).map(|l| l.run.clone());
                let run = run.filter(|r| r.origin.is_some());
                let watched = end == End::Pull && run.as_ref().is_some_and(|r| r.watch.is_some());
                let closed = if watched {
                    if let Some(live) = this.runs.get_mut(&id) {
                        live.run.leave_seats();
                    }
                    this.save_run(&id);
                    // 작업 화면에서 올렸으면 닫는다. 이제 할 일은 승인과 워크플로우 화면에 나온다.
                    if this.run_now().is_some_and(|r| r.id == id)
                        && matches!(this.works.mode, Mode::Run)
                    {
                        this.runs.shown = None;
                        this.works.mode = Mode::Browse;
                    }
                    Ok(())
                } else {
                    this.close_record(&id)
                };
                let result = removed
                    .with_context(|| format!("작업용 폴더가 남음: {}", left.display()))
                    .and(closed);
                this.works.warning = Some(match (result, end) {
                    (Err(e), _) => Alert::failed(format!("{e:#}")),
                    (Ok(()), End::Merge) => Alert::info("작업을 끝맺음"),
                    (Ok(()), End::Pull) if !fresh => Alert::info("고친 것을 PR에 올림"),
                    (Ok(()), End::Pull) => {
                        let url = run.as_ref().and_then(|r| r.origin.as_ref()?.pull.clone());
                        Alert::info(format!("PR을 만듦: {}", url.unwrap_or_default()))
                    }
                    (Ok(()), _) if run.as_ref().is_some_and(|r| r.done() && !r.changed()) => {
                        Alert::info("바꾼 것 없이 끝남")
                    }
                    (Ok(()), _) => Alert::info("작업을 버림"),
                });
                // PR을 만든 것은 한 번만 알린다.
                if let Some(run) = run.filter(|_| end != End::Pull || fresh) {
                    this.flow_ended(&run, end != End::Discard, cx);
                }
                this.refresh(cx);
                this.start_waiting(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// 충돌을 적어 두고, 다른 화면을 열지 않았으면 풀 수 있는 화면을 보여준다.
    fn note_clash(&mut self, id: &str, clash: Clash) -> String {
        let reason = format!("합치지 않음. {}", clash.reason());
        if let Some(live) = self.runs.get_mut(id) {
            live.run.clash = Some(clash);
            live.row = 0;
        }
        self.save_run(id);
        if self.browsing() {
            self.runs.shown = Some(id.to_owned());
            self.works.mode = Mode::Run;
        }
        reason
    }

    pub(crate) fn forget_run(&mut self, id: &str) {
        let shown = self.run_now().is_some_and(|r| r.id == id);
        self.runs.list.retain(|l| l.run.id != id);
        // 보던 작업이 사라진 자리에 다른 작업이 슬쩍 나타나지 않게 한다.
        if shown {
            self.runs.shown = None;
            if matches!(self.works.mode, Mode::Run) {
                self.works.mode = Mode::Browse;
            }
        }
        if self.runs.list.is_empty() && matches!(self.works.mode, Mode::Runs) {
            self.works.mode = Mode::Browse;
        }
    }

    pub(crate) fn runs_hints(&self) -> Vec<(String, &'static str, Option<ActionOf>)> {
        let hint = |key: &str, label, action| (key.to_owned(), label, action);
        let mut hints = vec![
            hint("↑↓", "고르기", None),
            hint("↩", "열기", Some((|| Box::new(Open)) as ActionOf)),
        ];
        if !self.waits().is_empty() {
            hints.push(hint("⌘I", "승인", Some(|| Box::new(Inbox))));
        }
        hints.push(hint("esc", "닫기", Some(|| Box::new(Dismiss))));
        hints
    }

    pub(crate) fn run_hints(&self) -> Vec<(String, &'static str, Option<ActionOf>)> {
        let Some(live) = self.runs.now() else {
            return Vec::new();
        };
        let run = &live.run;
        let hint = |key: &str, label, action| (key.to_owned(), label, action);
        let mut hints = vec![hint("↑↓", "고르기", None)];
        let open: Option<ActionOf> = Some(|| Box::new(Open));
        let side: Option<ActionOf> = Some(|| Box::new(MoveRight));
        let tab: Option<ActionOf> = Some(|| Box::new(NextAttention));
        match live.row.checked_sub(1) {
            None => {
                if run.resting() {
                    hints.push(hint("↩", "PR 열기", open));
                } else if run.done() {
                    let clashed = run.clash.is_some();
                    let label = if clashed {
                        "충돌 풀기"
                    } else if run.repo.is_none() {
                        "끝맺기"
                    } else if run.reworked() {
                        "PR에 더 올리기"
                    } else if main_end(run) == End::Pull {
                        "PR 만들기"
                    } else {
                        "합치기"
                    };
                    hints.push(hint("↩", label, open));
                } else {
                    if run.halted {
                        hints.push(hint("↩", "이어 하기", open));
                    }
                    if run.repo.is_some() && run.parts.len() > 1 {
                        hints.push(hint("←→", "남은 단계의 패턴", side));
                    }
                    if run.repo.is_some()
                        && matches!(run.plan.pattern, Pattern::Split | Pattern::Board)
                    {
                        hints.push(hint("tab", "동시 세션 수", tab));
                    }
                }
            }
            Some(part) => {
                let seat = run.parts[part].seat;
                if seat.is_some_and(|s| self.works.seated(&live.place(s, 0)).is_some()) {
                    hints.push(hint("↩", "세션 보기", open));
                }
                if self.doubtful_row().is_some() {
                    let accept: Option<ActionOf> = Some(|| Box::new(Approve));
                    hints.push(hint("⌘Y", "받아들이기", accept));
                }
                if self.doubtful_row().is_some() && !by_agent(run, part) {
                    let refuse: Option<ActionOf> = Some(|| Box::new(Deny));
                    hints.push(hint("⌘⇧Y", "거절", refuse));
                } else if run.can_reassign(part) && by_agent(run, part) {
                    hints.push(hint("←→", "모델", side));
                    let failed =
                        matches!(run.parts[part].phase, Phase::Failed(_) | Phase::Doubtful(_));
                    hints.push(hint(
                        "tab",
                        if failed { "다시 맡기기" } else { "effort" },
                        tab,
                    ));
                    hints.push(hint("⌘T", "완료 명령", Some(|| Box::new(Verify))));
                }
            }
        }
        if self.can_halt() {
            hints.push(hint("⌘.", "이 작업 멈추기", Some(|| Box::new(Interrupt))));
        }
        if !self.waits().is_empty() {
            hints.push(hint("⌘I", "승인", Some(|| Box::new(Inbox))));
        }
        hints.push(hint("⌘⌫", "작업 버리기", Some(|| Box::new(Delete))));
        hints.push(hint("esc", "닫기", Some(|| Box::new(Dismiss))));
        hints
    }

    /// 창 위쪽에 늘 보이는 작업 상태. 누르면 작업 화면이 열린다.
    pub(crate) fn render_run_line(&self, theme: Theme) -> Option<impl IntoElement + use<>> {
        let quiet = |r: &&Run| r.resting() && summary(r).1 == Need::None;
        let pulls = self.all_runs().filter(quiet).count();
        let list: Vec<&Run> = self.all_runs().filter(|r| !quiet(r)).collect();
        let (text, need) = match &list[..] {
            [] if pulls == 0 => return None,
            [] => (format!("PR {pulls}개 지켜보는 중"), Need::None),
            [run] => summary(run),
            list => {
                let needs = || list.iter().map(|r| summary(r).1);
                let needy = needs().filter(|n| *n != Need::None).count();
                let text = match needy {
                    0 => format!("작업 {}개 진행 중", list.len()),
                    _ => format!("작업 {}개, 확인할 것 {needy}개", list.len()),
                };
                (text, needs().max().unwrap_or(Need::None))
            }
        };
        let ink = need.ink(theme.text, theme);
        Some(
            div()
                .id("run-line")
                .role(Role::Button)
                .aria_label(text.clone())
                .flex_none()
                .text_color(color(ink))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(PlanWork), cx))
                .child(text),
        )
    }

    pub(crate) fn render_run(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !matches!(self.works.mode, Mode::Run) {
            return None;
        }
        let live = self.runs.now()?;
        let run = &live.run;
        let muted = color(theme.muted);
        let (state, need) = summary(run);
        let together = run.together();
        let head = row(theme, live.row == 0)
            .id(("run", 0_usize))
            .role(Role::ListBoxOption)
            .flex_none()
            .on_click(cx.listener(|this, _, _, cx| this.select_run(0, cx)))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(run.plan.pattern.name()),
            )
            .child(div().flex_1().min_w_0().truncate().text_color(muted).child(
                if run.waits_for_room() {
                    let limit = self.works.settings.sessions.max(1);
                    format!("동시 세션 상한 {limit}개를 다 써서 자리를 기다림")
                } else if let Some(clash) = &run.clash {
                    clash.reason()
                } else {
                    run.note.clone().unwrap_or_else(|| run.plan.reason.clone())
                },
            ))
            .child(div().flex_none().child(format!("동시에 {together}개")));
        let mut steps = Vec::new();
        for (at, (step, part)) in run.plan.steps.iter().zip(&run.parts).enumerate() {
            let selected = live.row == at + 1;
            let asks = part.seat.is_some_and(|seat| {
                part.phase == Phase::Running && self.works.asks_at(&run.id, seat)
            });
            let trouble = part
                .seat
                .filter(|_| part.phase == Phase::Running)
                .and_then(|seat| self.works.seated(&live.place(seat, 0)))
                .and_then(|w| self.troubles.get(&w.record.address));
            let (label, ink) = match &part.phase {
                _ if asks => ("승인 대기", theme.attention),
                Phase::Failed(_) => (part.phase.label(), theme.danger),
                Phase::Doubtful(_) => (part.phase.label(), theme.attention),
                Phase::Passed => (part.phase.label(), theme.active),
                phase if phase.active() => (phase.label(), theme.active),
                _ => (run.state(at), theme.muted),
            };
            let tries = if part.attempts > 0 && !part.phase.done() {
                format!("{}/{MAX_ATTEMPTS}번 실패", part.attempts)
            } else {
                String::new()
            };
            let model = step.assigned.as_ref().map(|a| {
                let effort = a.effort.clone().unwrap_or_default();
                format!("{} {effort}", short_model(&a.model))
            });
            let label = trouble.map_or_else(|| label.to_owned(), |t| t.label());
            let ink = if trouble.is_some() {
                theme.attention
            } else {
                ink
            };
            let mut more = Vec::new();
            let mut review = part.review.clone();
            match &part.phase {
                Phase::Failed(reason) => more.push(reason.clone()),
                Phase::Doubtful(reason) => {
                    more.push(reason.clone());
                    // 검토 때문에 멈췄으면 이유가 곧 검토 결과다.
                    review = review.filter(|r| r != reason);
                    if !part.result.is_empty() {
                        more.push(format!("세션의 답\n{}", part.result));
                    }
                }
                _ if !part.result.is_empty() => more.push(part.result.clone()),
                _ => more.push(step.task.clone()),
            }
            if let Some(answered) = &part.answered_by {
                more.insert(0, format!("요청과 다른 모델이 답함: {answered}"));
            }
            more.extend(trouble.map(|t| t.advice()));
            more.extend(review);
            more.push(match &step.check {
                Some(cmd) => format!("완료 명령: $ {cmd}"),
                None => "완료 명령 없음".into(),
            });
            let more = more.join("\n\n");
            let element = div()
                .id(("run", at + 1))
                .role(Role::ListBoxOption)
                .flex_none()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .when(selected, |el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, _, cx| this.select_run(at + 1, cx)))
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .line_height(px(20.0))
                        .child(
                            div()
                                .flex_none()
                                .w(px(14.0))
                                .text_color(muted)
                                .child(format!("{}", at + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(step.title.clone()),
                        )
                        .child(div().flex_none().text_color(muted).child(tries))
                        .child(div().flex_none().text_color(muted).children(model))
                        .child(div().flex_none().text_color(color(ink)).child(label)),
                )
                .when(selected, |el| {
                    el.child(
                        div()
                            .id(("run-more", at))
                            .pl(px(24.0))
                            .pt(px(4.0))
                            .max_h(px(160.0))
                            .overflow_y_scroll()
                            .line_height(px(19.0))
                            .text_color(muted)
                            .child(more),
                    )
                });
            steps.push(element);
        }
        Some(
            side_panel("run-panel", "작업 진행")
                .role(Role::ListBox)
                .child(
                    row(theme, false)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(run.plan.task.replace('\n', " ")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(color(need.ink(theme.muted, theme)))
                                .child(state),
                        ),
                )
                .child(
                    div()
                        .id("run-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.side_scroll)
                        .flex()
                        .flex_col()
                        .child(head)
                        .children(
                            self.render_pull(run, theme, cx)
                                .map(|el| div().px(px(10.0)).py(px(8.0)).child(el)),
                        )
                        .children(steps),
                )
                .child(
                    act_bar(
                        self.run_hints(),
                        &[
                            "작업 버리기",
                            "이 작업 멈추기",
                            "세션 보기",
                            "다시 맡기기",
                            "거절",
                            "받아들이기",
                            "이어 하기",
                            "충돌 풀기",
                            "끝맺기",
                            "합치기",
                            "PR 만들기",
                            "PR에 더 올리기",
                        ],
                        &[
                            "받아들이기",
                            "이어 하기",
                            "충돌 풀기",
                            "끝맺기",
                            "합치기",
                            "PR 만들기",
                            "PR에 더 올리기",
                        ],
                        theme,
                    )
                    .justify_end()
                    .p(px(10.0)),
                )
                .with_animation(
                    "run-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }

    fn select_run(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(live) = self.runs.now_mut()
            && !live.editing
        {
            live.row = row;
        }
        cx.notify();
    }

    /// 끝맺지 않은 작업이 여럿일 때의 목록
    pub(crate) fn render_runs(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !matches!(self.works.mode, Mode::Runs) {
            return None;
        }
        let now = self.run_now().map(|r| r.id.clone());
        let used: usize = self.all_runs().map(Run::sessions).sum();
        let mut rows = Vec::new();
        for (at, live) in self.runs.order().into_iter().enumerate() {
            let run = &live.run;
            let id = run.id.clone();
            let (state, need) = summary(run);
            let state = if run.waits_for_room() && run.sessions() == 0 {
                "자리를 기다림".to_owned()
            } else {
                state
            };
            let folder = run.root.file_name().unwrap_or_default().to_string_lossy();
            rows.push(
                row(theme, Some(&id) == now.as_ref())
                    .id(("run-row", at))
                    .role(Role::ListBoxOption)
                    .flex_none()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.runs.shown = Some(id.clone());
                        this.open_run(cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(run.plan.task.replace('\n', " ")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(color(theme.muted))
                            .child(folder.into_owned()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(color(need.ink(theme.active, theme)))
                            .child(state),
                    ),
            );
        }
        Some(
            side_panel("runs", "나눈 작업")
                .role(Role::ListBox)
                .child(
                    row(theme, false)
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::MEDIUM)
                                .child(format!("나눈 작업 {}개", rows.len())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(color(theme.muted))
                                .child(format!(
                                    "세션 {used}/{}개 도는 중",
                                    self.works.settings.sessions.max(1)
                                )),
                        ),
                )
                .child(
                    div()
                        .id("run-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.side_scroll)
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .with_animation(
                    "runs-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }

    pub(crate) fn can_open_inbox(&self) -> bool {
        !self.asking() && !self.runs.editing_check()
    }

    pub(crate) fn open_run_at(
        &mut self,
        id: &str,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.detail = Detail::Closed;
        self.runs.look_at(id, row);
        self.works.mode = Mode::Run;
        self.clear_input(window, cx);
    }
}

/// 이번 차례의 마지막 답. 오류로 끝났거나 아무것도 하지 않았으면 그 이유
pub(crate) fn last_answer(lines: &[Line]) -> Result<String, String> {
    if let Some(Line::Error(e)) = lines.last() {
        return Err(e.clone());
    }
    let mut worked = false;
    for line in lines.iter().rev() {
        match line {
            Line::Agent(text) => return Ok(text.clone()),
            Line::Tool(_) => worked = true,
            Line::You(_) => break,
            Line::Error(_) => {}
        }
    }
    if worked {
        Ok(String::new())
    } else {
        Err("답이 없음".into())
    }
}

/// 끝난 작업을 끝맺을 때 먼저 권하는 방법
pub(crate) fn main_end(run: &Run) -> End {
    match run.issue() {
        Some(_) if run.changed() => End::Pull,
        _ => End::Merge,
    }
}
