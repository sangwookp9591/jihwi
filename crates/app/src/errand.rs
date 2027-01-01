//! 봇이 맡은 일을 장부에 올리고, 세션에 맡기고, 끝났는지 확인한다.
//!
//! 장부의 규칙은 `core::errand`에 있고 여기서는 세션과 잇는다.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context as _, Result};
use gpui::{Context, Window, prelude::*};
use jiff::Zoned;
use jihwi_core::{
    deed::Deed,
    errand::{self, Claim, Errand, LEASE, Mark, Status, Task, Verdict},
    keeper, ledger,
    plan::Assigned,
    ran::Runs,
    review::Reviewer,
    routing::Duty,
    run::{Journal, MAX_ATTEMPTS, Proof},
    session::{Line, Spec, State},
    transcript,
    workflow::PER_DAY,
    worktree,
};

use crate::{
    alert::Alert,
    crew::last_said,
    progress::Progress,
    view::{Jihwi, one_line},
};

pub type InspectTask =
    Arc<dyn Fn(&Assigned, PathBuf, &str, &AtomicBool) -> Result<Verdict> + Send + Sync>;

/// 세션의 주소로 실행한 명령을 읽는다.
pub type RunsTask = Arc<dyn Fn(&str) -> Result<Runs> + Send + Sync>;

/// 화면에 보여 줄 끝난 일의 수
const SHOWN: usize = 100;
/// 세션을 띄우기 전에 잠깐 쓰는 담당 이름
pub(crate) const STARTING: &str = "new:start:";
/// 폴더를 쓰는 다른 세션이 끝났는지 다시 볼 때까지(초)
const BUSY: i64 = 5;
/// 모델이 없어 시작하지 못한 일을 다시 볼 때까지(초)
const HOLD: i64 = 60;

pub(crate) struct Errands {
    pub list: Vec<Errand>,
    /// 장부를 한 번이라도 읽었는지
    loaded: bool,
    /// 끝났는지 확인하는 중인 일
    judging: HashMap<i64, Arc<AtomicBool>>,
    /// 확인을 통과한 뒤로 세션이 다시 일하지 않은 일
    fresh: HashSet<i64>,
    /// 앱에 붙어 있지 않은 세션의 마지막 답. 다시 확인하려고 기록에서 읽는다.
    heard: HashMap<String, String>,
    /// 지금 시작할 수 없는 일과 다시 볼 때, 이유
    held: HashMap<i64, (i64, String)>,
    /// 사람이 눌러 맡긴 일. 멈춰 둔 동안에도 시작한다.
    pub pressed: HashSet<i64>,
    pub inspect: InspectTask,
    pub ran: RunsTask,
}

impl Default for Errands {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            loaded: false,
            judging: HashMap::new(),
            fresh: HashSet::new(),
            heard: HashMap::new(),
            pressed: HashSet::new(),
            held: HashMap::new(),
            inspect: Arc::new(|by, cwd, prompt, stop| errand::inspect(by, &cwd, prompt, stop)),
            ran: Arc::new(transcript::runs),
        }
    }
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

impl Jihwi {
    pub fn replace_inspect(&mut self, inspect: InspectTask) {
        self.errands.inspect = inspect;
    }

    pub fn replace_runs(&mut self, ran: RunsTask) {
        self.errands.ran = ran;
    }

    pub fn errands(&self) -> &[Errand] {
        &self.errands.list
    }

    /// 장부를 고치고 화면의 목록을 다시 읽는다.
    fn book<T>(&mut self, edit: impl FnOnce(&Journal) -> Result<T>) -> Option<T> {
        let journal = self.runs.journal.as_ref()?;
        let done = edit(journal);
        match journal.errands(SHOWN) {
            Ok(list) => {
                let before = std::mem::replace(&mut self.errands.list, list);
                // 앱을 켜며 처음 읽은 것은 새로 한 일이 아니다.
                if std::mem::replace(&mut self.errands.loaded, true) {
                    self.errands_changed(&before);
                }
            }
            Err(e) => self.works.warning = Some(Alert::failed(format!("장부를 읽지 못함. {e:#}"))),
        }
        match done {
            Ok(done) => Some(done),
            Err(e) => {
                self.works.warning = Some(Alert::failed(format!("장부에 적지 못함. {e:#}")));
                None
            }
        }
    }

    pub(crate) fn load_errands(&mut self) {
        self.errands.loaded = false;
        self.book(Journal::clear_errand_owners);
    }

    /// 새로 올렸으면 번호, 이미 있던 일이면 `None`
    pub(crate) fn add_errand(&mut self, task: &Task) -> Option<i64> {
        self.book(|j| j.add_errand(task, now())).flatten()
    }

    /// 사람이 새 작업 화면에서 봇에게 맡겨 이미 띄운 세션을 장부에 적는다.
    pub(crate) fn note_errand(&mut self, task: &Task, address: &str, cwd: &Path) {
        let Some(id) = self.add_errand(task) else {
            return;
        };
        self.book(|j| j.claim_errand(id, address, now()));
        self.settle_in(id, address, &task.folder, cwd);
    }

    /// 담당 세션에 완료 명령과 시작한 커밋을 적어 둔다.
    fn settle_in(&mut self, id: i64, address: &str, folder: &Path, cwd: &Path) {
        let base = worktree::Repo::find(cwd).map(|r| r.base);
        let ground = (cwd != folder).then_some(cwd);
        self.book(|j| j.start_errand(id, base.as_deref(), ground));
        self.arm_check(address);
    }

    /// 담당 세션의 완료 명령을 봇과 폴더에 정해 둔 것으로 맞춘다. 봇의 것이 먼저다.
    fn arm_check(&mut self, address: &str) {
        let Some(errand) = self.errand_of(address) else {
            return;
        };
        let (folder, place) = (errand.folder.clone(), errand.place().to_owned());
        let own = self.worker(&errand.bot).map(|b| b.check);
        let own = own.filter(|c| !c.trim().is_empty());
        let now = self.checks.get(address).map(|c| c.command.clone());
        let shared = || {
            let key = folder.to_string_lossy();
            self.works.settings.folder_checks.get(&*key).cloned()
        };
        // 세션에서 따로 정한 명령은 봇에 정한 것이 없을 때만 그대로 둔다.
        let Some(command) = own.or_else(|| now.is_none().then(shared).flatten()) else {
            return;
        };
        if now.as_ref() != Some(&command) {
            self.set_check(address, &command, place);
        }
    }

    fn errand_of(&self, address: &str) -> Option<&Errand> {
        let mut list = self.errands.list.iter();
        list.find(|e| e.owner.as_deref() == Some(address))
    }

    pub(crate) fn move_errands(&mut self, old: &str, new: &str) {
        let here = |e: &Errand| {
            [&e.owner, &e.back]
                .iter()
                .any(|a| a.as_deref() == Some(old))
        };
        if self.errands.list.iter().any(here) {
            self.book(|j| j.move_errands(old, new));
        }
    }

    /// 저절로 이어 갈 수 없게 됐다. 도는 중인 일일 때만 사람에게 넘긴다.
    pub(crate) fn stick_errand(&mut self, address: &str, why: &str) {
        let found = self.errand_of(address);
        if let Some(id) = found.filter(|e| e.status == Status::Running).map(|e| e.id) {
            self.book(|j| j.stop_errand(id, address, why));
        }
    }

    /// 세션이 다시 일하면 하던 확인은 옛 결과를 본 것이다.
    pub(crate) fn stir_errand(&mut self, address: &str) {
        let Some(id) = self.errand_of(address).map(|e| e.id) else {
            return;
        };
        self.errands.fresh.remove(&id);
        if let Some(stop) = self.errands.judging.remove(&id) {
            stop.store(true, Ordering::Release);
        }
    }

    pub(crate) fn errand_judging(&self, address: &str) -> bool {
        let id = self.errand_of(address).map(|e| e.id);
        id.is_some_and(|id| self.errands.judging.contains_key(&id))
    }

    pub(crate) fn errand_passed(&self, address: &str) -> bool {
        let id = self.errand_of(address).map(|e| e.id);
        id.is_some_and(|id| self.errands.fresh.contains(&id))
    }

    pub(crate) fn errand_waits(&self, address: &str) -> bool {
        self.errand_of(address)
            .is_some_and(|e| e.status == Status::Person)
    }

    /// 사람을 기다리는 일의 수
    pub(crate) fn errand_label(&self, address: &str) -> Option<String> {
        let label = match self.errand_of(address)?.status {
            _ if self.errand_judging(address) => "완료 기준 확인 중",
            _ if self.errand_passed(address) => "완료 기준 확인됨",
            Status::Person => "사람이 정해야 함",
            _ => return None,
        };
        Some(label.into())
    }

    /// 상태를 적은 말과 자세한 이유
    pub(crate) fn errand_state(&self, errand: &Errand) -> (String, String) {
        let state = match errand.status {
            Status::Ready => match self.errands.held.get(&errand.id) {
                Some((_, why)) => return ("기다림".into(), why.clone()),
                None => "차례를 기다림".into(),
            },
            Status::Running if self.errands.judging.contains_key(&errand.id) => {
                "완료 기준 확인 중".into()
            }
            Status::Running if errand.attempts > 1 => {
                format!("작업 중, {}번째 시도", errand.attempts)
            }
            Status::Running => "작업 중".into(),
            Status::Done => "끝냄".into(),
            Status::Person if self.errands.judging.contains_key(&errand.id) => {
                "다시 확인 중".into()
            }
            Status::Person => "사람이 정해야 함".into(),
            Status::Dropped => "그만둠".into(),
        };
        (state, errand.note.clone())
    }

    /// 1초마다 부른다.
    pub(crate) fn errand_tick(&mut self, now: &Zoned, cx: &mut Context<Self>) {
        if self.runs.journal.is_none() {
            return;
        }
        let second = now.timestamp().as_second();
        self.schedule_errands(now);
        self.watch_errands(second, cx);
        if self
            .book(|j| j.lapse_errands(second))
            .is_some_and(|n| n > 0)
        {
            cx.notify();
        }
        self.start_errands(second, cx);
        self.hand_back(cx);
        if self.in_crew() {
            cx.notify();
        }
    }

    fn schedule_errands(&mut self, now: &Zoned) {
        let bots = self.flows.bots.iter();
        let bots: Vec<_> = bots
            .filter(|b| b.on && !b.duty.trim().is_empty())
            .cloned()
            .collect();
        for bot in bots {
            let (Some(cron), Some(folder)) = (&bot.cron, &bot.folder) else {
                continue;
            };
            let Some((at, _)) = self.due(&errand::schedule_mark(&bot.id), cron, now) else {
                continue;
            };
            if self.works.settings.hold {
                let why = "멈춰 두어 이번 차례를 거름";
                self.runs
                    .record_event("errand", "scheduler", &bot.id, why, "");
                continue;
            }
            let mut mine = self.errands.list.iter().filter(|e| e.bot == bot.id);
            // 앞의 것이 남았으면 거른다. 쌓아 두면 밀린 일이 한꺼번에 돈다.
            let busy = |e: &Errand| {
                e.key.starts_with("cron:") && matches!(e.status, Status::Ready | Status::Running)
            };
            if mine.any(busy) {
                self.runs.record_event(
                    "errand",
                    "scheduler",
                    &bot.id,
                    "앞의 일이 끝나지 않아 이번 차례를 거름",
                    "",
                );
                continue;
            }
            let second = now.timestamp().as_second();
            let count = self.runs.journal.as_ref();
            let count = count.and_then(|j| j.scheduled_today(&bot.id, second).ok());
            if count.is_none_or(|n| n >= PER_DAY) {
                self.works.warning = Some(
                    format!(
                        "{}: 하루 상한 {PER_DAY}번을 다 써서 시작하지 않음",
                        bot.name
                    )
                    .into(),
                );
                continue;
            }
            let task = Task {
                key: format!("cron:{}:{at}", bot.id),
                bot: bot.id.clone(),
                goal: bot.duty.clone(),
                done_when: bot.done_when.clone(),
                folder: folder.clone(),
                grant: bot.grant,
                back: None,
            };
            self.book(|j| j.add_errand(&task, second));
        }
    }

    /// 담당 세션이 살아 있으면 기한을 늘리고, 멈췄으면 무엇 때문인지 가린다.
    fn watch_errands(&mut self, second: i64, cx: &mut Context<Self>) {
        let list = self.errands.list.iter();
        let running: Vec<Errand> = list
            .filter(|e| e.status == Status::Running)
            .cloned()
            .collect();
        for errand in running {
            let Some(owner) = &errand.owner else {
                continue;
            };
            let mut works = self.works.list.iter();
            let Some(work) = works.find(|w| w.record.address == *owner) else {
                continue;
            };
            let busy = self.reviewing(owner) || self.errand_judging(owner) || self.checking(owner);
            match work.record.state {
                State::Failed => {
                    let mut lines = work.record.lines.iter().rev();
                    let why = lines.find_map(|l| match l {
                        Line::Error(text) => Some(one_line(text)),
                        _ => None,
                    });
                    let why = why.unwrap_or_else(|| "세션이 실패함".into());
                    self.book(|j| j.release_errand(errand.id, owner, &why));
                    continue;
                }
                // 이어지지 않으면 기한이 지난 뒤 새 세션이 맡는다.
                State::Cut => continue,
                State::Idle if work.interrupted => {
                    self.stick_errand(owner, "사람이 멈춤");
                    continue;
                }
                State::Idle if !busy => {
                    if last_said(&work.record.lines).is_none() {
                        continue;
                    }
                    // 앱을 껐다 켜서 확인을 놓쳤으면 다시 한다.
                    self.judge_errand(owner, cx);
                }
                _ => {}
            }
            if errand.lease - second < LEASE / 2 {
                self.book(|j| j.renew_errand(errand.id, owner, second));
            }
        }
    }

    /// 봇마다 한 번에 하나씩, 먼저 올린 일부터 시작한다.
    pub(crate) fn start_errands(&mut self, second: i64, cx: &mut Context<Self>) {
        if !self.flows.ready {
            return;
        }
        loop {
            let working = |w: &&crate::work::Work| w.record.working();
            // worktree를 만드는 중이라 아직 세션이 없는 것도 센다.
            let making = self.errands.list.iter().filter(|e| {
                e.status == Status::Running
                    && e.owner.as_ref().is_some_and(|o| o.starts_with(STARTING))
            });
            let used = self.works.list.iter().filter(working).count() + making.count();
            if used >= self.effective_sessions() {
                return;
            }
            let list = &self.errands.list;
            let next = list.iter().rev().find(|e| {
                e.status == Status::Ready
                    && (!self.works.settings.hold
                        || e.key.starts_with("hand:")
                        || self.errands.pressed.contains(&e.id))
                    && !list
                        .iter()
                        .any(|o| o.bot == e.bot && o.status == Status::Running)
                    && self
                        .errands
                        .held
                        .get(&e.id)
                        .is_none_or(|(until, _)| *until <= second)
            });
            let Some(errand) = next.cloned() else {
                return;
            };
            self.errands.held.remove(&errand.id);
            if let Err(e) = self.start_errand(&errand, second, cx) {
                let hold = (second + HOLD, format!("{e:#}"));
                self.errands.held.insert(errand.id, hold);
            }
        }
    }

    fn start_errand(&mut self, errand: &Errand, second: i64, cx: &mut Context<Self>) -> Result<()> {
        let bot = self.worker(&errand.bot);
        let missing = match bot {
            None => Some("맡은 봇이 지워짐".to_owned()),
            Some(_) if !errand.folder.is_dir() => {
                Some(format!("폴더가 없음: {}", errand.folder.display()))
            }
            Some(_) => None,
        };
        if let Some(why) = missing {
            self.book(|j| j.settle_errand(errand.id, Status::Person, &why, second));
            return Ok(());
        }
        let bot = bot.context("맡은 봇이 지워짐")?;
        let by = self.assigned_to(&bot, Duty::T2Code)?;
        // 앞에서 따로 하던 폴더가 남아 있으면 거기서 이어 한다.
        let place = Some(errand.place()).filter(|p| p.is_dir());
        let place = place.unwrap_or(&errand.folder).to_owned();
        let busy = self.busy_in(&place).map(|(_, name)| name);
        if let Some(name) = &busy {
            let repo = worktree::Repo::find(&place);
            if place != errand.folder || repo.is_none_or(|r| r.dirty) {
                let why = format!("‘{name}’ 세션이 끝나기를 기다림");
                self.errands.held.insert(errand.id, (second + BUSY, why));
                return Ok(());
            }
        }
        let starting = format!("{STARTING}{}", errand.id);
        let claimed = self.book(|j| j.claim_errand(errand.id, &starting, second));
        anyhow::ensure!(claimed == Some(true), "장부에 담당을 적지 못함");
        let before = match errand.note.as_str() {
            "" if errand.attempts > 0 => "알 수 없음",
            note => note,
        };
        let spec = Spec {
            provider: by.provider,
            model: Some(by.model),
            effort: by.effort,
            cwd: place,
            resume: None,
            prompt: keeper::job(&bot, &self.flows.memory(&bot.id), &errand.goal, before),
            read_only: false,
            grant: errand.grant,
            wide: self.works.settings.wide,
        };
        if busy.is_none() {
            self.open_errand(errand, spec, cx);
            return Ok(());
        }
        let (errand, grounds) = (errand.clone(), self.runs.grounds());
        cx.spawn(async move |this, cx| {
            let (folder, hint) = (errand.folder.clone(), errand.title().to_owned());
            let made = cx
                .background_spawn(async move {
                    worktree::create_session_worktree(&folder, "HEAD", "HEAD", &grounds, &hint)
                })
                .await;
            this.update(cx, |this, cx| {
                match made {
                    Ok(cwd) => this.open_errand(&errand, Spec { cwd, ..spec }, cx),
                    Err(e) => {
                        let why = format!("워크트리를 만들지 못함: {e:#}");
                        this.book(|j| j.release_errand(errand.id, &starting, &why));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        Ok(())
    }

    /// 담당 이름을 적어 둔 일의 세션을 띄운다.
    fn open_errand(&mut self, errand: &Errand, spec: Spec, cx: &mut Context<Self>) {
        let starting = format!("{STARTING}{}", errand.id);
        // worktree를 만드는 사이 사람이 그만두었을 수 있다.
        if self
            .errand_of(&starting)
            .is_none_or(|e| e.status != Status::Running)
        {
            return;
        }
        let cwd = spec.cwd.clone();
        let Some((_, address)) = self.open_session(spec, false, cx) else {
            let why = self.works.warning.as_deref().unwrap_or_default().to_owned();
            self.book(|j| j.release_errand(errand.id, &starting, &why));
            return;
        };
        self.book(|j| j.move_errands(&starting, &address));
        self.set_hand(&address, &errand.bot);
        self.settle_in(errand.id, &address, &errand.folder, &cwd);
        self.refresh(cx);
    }

    /// 세션이 끝났다고 했고 완료 명령, 리뷰, QA도 지났다. 다른 모델이 완료 기준을 확인한다.
    pub(crate) fn judge_errand(&mut self, address: &str, cx: &mut Context<Self>) {
        let found = self.errand_of(address);
        let found = found.filter(|e| matches!(e.status, Status::Running | Status::Person));
        let Some(errand) = found.cloned() else {
            return;
        };
        if self.errands.judging.contains_key(&errand.id) || self.halted(address) {
            return;
        }
        let answer = self.record(address).and_then(|r| last_said(&r.lines));
        let Some(answer) = answer.or_else(|| self.errands.heard.get(address).cloned()) else {
            return;
        };
        // 앱을 껐다 켰거나 봇의 명령을 바꿨으면 지금 결과로 먼저 실행한다. 끝나면 다시 온다.
        self.arm_check(address);
        if self.check_stale(address) {
            self.run_check(address, cx);
        }
        if self.checking(address) {
            return;
        }
        let by = match self.judge_model(address) {
            Ok(by) => by,
            Err(e) => {
                let why = format!("완료 기준을 확인하지 못함. {e:#}");
                self.call_person(address, why, cx);
                return;
            }
        };
        let mut claim = Claim {
            goal: errand.goal.clone(),
            done_when: errand.done_when.clone(),
            answer: answer.clone(),
            checked: self.checked_facts(address),
            ran: String::new(),
            diff: String::new(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.errands.judging.insert(errand.id, stop.clone());
        cx.notify();
        let (inspect, mine) = (self.errands.inspect.clone(), stop.clone());
        let address = address.to_owned();
        let (ran, wanted) = (self.errands.ran.clone(), address.clone());
        cx.spawn(async move |this, cx| {
            let (cwd, base) = (errand.place().to_owned(), errand.base.clone());
            let (used, verdict) = cx
                .background_spawn(async move {
                    let mut used = Vec::new();
                    match ran(&wanted) {
                        Ok(runs) => {
                            used.extend(runs.list.iter().map(|r| r.command.clone()));
                            claim.checked.extend(runs.sent_out());
                            claim.ran = runs.shown();
                        }
                        Err(e) => claim
                            .checked
                            .push(format!("세션이 실행한 명령의 기록을 읽지 못함. {e:#}")),
                    }
                    let base_facts = base.as_deref().map(|b| worktree::since(&cwd, b));
                    claim.checked.extend(base_facts.and_then(Result::ok));
                    // 저장소가 아니면 답과 파일만 보고 판단한다.
                    claim.diff = worktree::changes(&cwd, base.as_deref()).unwrap_or_default();
                    let files = claim.diff.lines();
                    let files = files.filter(|l| l.starts_with("diff --git ")).count();
                    let verdict = inspect(&by, cwd, &errand::prompt(&claim), &stop);
                    ((used, files), verdict)
                })
                .await;
            this.update(cx, |this, cx| {
                let now = this.errands.judging.get(&errand.id);
                if now.is_some_and(|now| Arc::ptr_eq(now, &mine)) {
                    this.errands.judging.remove(&errand.id);
                    let (commands, files) = used;
                    if commands.len() + files > 0 {
                        let about = format!(
                            "명령 {}개 실행, 파일 {files}개 바꿈: {}",
                            commands.len(),
                            errand.title()
                        );
                        let last = commands.len().saturating_sub(20);
                        let detail = commands[last..].join("\n");
                        this.deed(&errand.bot, Deed::Worked, &address, &about, &detail);
                    }
                    this.errand_judged(&errand, &address, verdict, &answer, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// 만든 쪽과 다른 구독의 모델을 먼저 고른다.
    fn judge_model(&self, address: &str) -> Result<Assigned> {
        match self.judge_of(address, &Reviewer::Auto, false)? {
            crate::after::Judge::Model { by, .. } => Ok(by),
            crate::after::Judge::Session(_) => anyhow::bail!("확인할 모델이 없음"),
        }
    }

    fn errand_judged(
        &mut self,
        errand: &Errand,
        address: &str,
        verdict: Result<Verdict>,
        answer: &str,
        cx: &mut Context<Self>,
    ) {
        let (mark, text) = match &verdict {
            Ok(verdict) => (verdict.mark(), verdict.text()),
            Err(e) => (Mark::Unknown, format!("판정을 받지 못함. {e:#}")),
        };
        let ok = mark == Mark::Pass;
        let proof = Proof::now(&one_line(errand.title()), "", "완료 기준", ok, text.clone());
        if let Err(e) = self.runs.prove(&proof) {
            self.works.warning = Some(Alert::failed(format!("확인 기록을 남기지 못함. {e:#}")));
        }
        self.note(address, &format!("완료 기준 확인\n{text}"));
        let second = now();
        match mark {
            Mark::Pass => {
                let done =
                    self.book(|j| j.finish_errand(errand.id, address, &text, answer, second));
                if done == Some(true) {
                    self.errands.fresh.insert(errand.id);
                    let name = self.worker(&errand.bot).map_or("봇".into(), |b| b.name);
                    let title = format!("{name}: 일을 끝냄");
                    self.tell_person(address, title, one_line(errand.title()), cx);
                }
            }
            Mark::Fail if self.record(address).is_none() => {
                self.leave_errand(address, &text, "완료 기준에 맞지 않음", cx);
            }
            Mark::Fail => {
                let again = self.book(|j| j.fail_errand(errand.id, address, &text, second));
                match again {
                    Some(true) => {
                        let back = verdict.map(|v| v.send_back()).unwrap_or_default();
                        self.send_back(address, "완료 기준에 맞지 않아 돌려보냄", &back, cx);
                    }
                    _ => {
                        let why = format!("{MAX_ATTEMPTS}번 해도 완료 기준에 맞지 않음");
                        self.call_person(address, why, cx);
                    }
                }
            }
            Mark::Unknown => {
                self.book(|j| j.stop_errand(errand.id, address, &text));
                self.call_person(address, "완료 기준을 확인하지 못한 것이 있음".into(), cx);
            }
        }
        cx.notify();
    }

    /// 세션이 맡긴 일이면 결과를 돌려준다. 그 세션이 쉴 때까지 기다린다.
    fn hand_back(&mut self, cx: &mut Context<Self>) {
        let list = self.errands.list.iter();
        let done: Vec<Errand> = list
            .filter(|e| e.status == Status::Done && !e.told && e.back.is_some())
            .cloned()
            .collect();
        for errand in done {
            let Some(back) = errand.back.clone() else {
                continue;
            };
            let state = self.record(&back).map(|r| r.state);
            if matches!(state, Some(State::Starting | State::Working)) || self.reviewing(&back) {
                continue;
            }
            // 먼저 적어서 앱이 꺼져도 두 번 보내지 않는다.
            if self.book(|j| j.tell_errand(errand.id)).is_none() || state != Some(State::Idle) {
                continue;
            }
            let name = self.worker(&errand.bot).map_or("봇".into(), |b| b.name);
            let root = self.runs.ledger_root();
            let goal = errand.title();
            let (text, packet) =
                ledger::relay_or_packet(root.as_deref(), &name, &back, goal, &errand.result);
            if let Some(packet) = packet {
                self.runs.record_packet(&packet);
            }
            let text = format!(
                "따로 맡긴 일이 끝났습니다.\n맡긴 일: {goal}\n확인한 것\n{}\n\n{text}",
                errand.note
            );
            self.send_back(&back, &format!("{name}이 끝낸 일"), &text, cx);
        }
    }

    // 사람이 장부에서 하는 일

    pub(crate) fn see_errand(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.errands.list.iter().find(|e| e.id == id);
        let owner = owner.and_then(|e| e.owner.clone());
        self.show_session(&owner.unwrap_or_default(), window, cx);
    }

    /// 일을 다시 시키지 않고 완료 명령과 완료 기준만 다시 확인한다.
    pub(crate) fn recheck_errand(&mut self, id: i64, cx: &mut Context<Self>) {
        let found = self.errands.list.iter().find(|e| e.id == id);
        let owner = found.and_then(|e| e.owner.clone());
        let Some(owner) = owner else {
            self.works.warning = Some("맡았던 세션이 없음. 다시 맡기세요".into());
            return;
        };
        let held = self.record(&owner).map(|r| r.state);
        let busy = match held {
            Some(state) => state != State::Idle,
            None => self
                .node(&owner)
                .is_some_and(|n| matches!(self.progress(n), Progress::Working | Progress::Waiting)),
        };
        if busy {
            self.works.warning = Some("맡았던 세션이 쉬고 있을 때만 다시 확인할 수 있음".into());
            return;
        }
        // 사람이 누른 것이므로 멈춘 표시와 실패한 횟수를 이어 세지 않는다.
        self.resume_checks(&owner);
        if held.is_some() {
            self.judge_errand(&owner, cx);
            cx.notify();
            return;
        }
        // 앱을 다시 켠 뒤라 세션이 붙어 있지 않으면 CLI가 남긴 대화에서 마지막 답을 읽는다.
        let read = self.works.read.clone();
        cx.spawn(async move |this, cx| {
            let wanted = owner.clone();
            let lines = cx.background_spawn(async move { read(&wanted) }).await;
            this.update(cx, |this, cx| {
                match lines.map(|lines| last_said(&lines)) {
                    Ok(Some(answer)) => {
                        this.errands.heard.insert(owner.clone(), answer);
                        this.judge_errand(&owner, cx);
                    }
                    Ok(None) => this.works.warning = Some("맡았던 세션의 답이 없음".into()),
                    Err(e) => {
                        let why = format!("맡았던 세션의 대화를 읽지 못함. {e:#}");
                        this.works.warning = Some(Alert::failed(why));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// 세션이 앱에 붙어 있지 않아 고치라고 보낼 수 없다. 본 것을 장부에 남기고 사람에게 맡긴다.
    pub(crate) fn leave_errand(
        &mut self,
        address: &str,
        seen: &str,
        why: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.errand_of(address).map(|e| e.id) {
            self.book(|j| j.stop_errand(id, address, seen));
        }
        self.call_person(address, format!("{why}. 다시 맡기면 새 세션이 고침"), cx);
    }

    pub(crate) fn settle_errand(&mut self, id: i64, to: Status, cx: &mut Context<Self>) {
        let found = self.errands.list.iter().find(|e| e.id == id).cloned();
        let Some(errand) = found else {
            return;
        };
        if let Some(stop) = self.errands.judging.remove(&id) {
            stop.store(true, Ordering::Release);
        }
        let mut list = self.works.list.iter_mut();
        let owner = list.find(|w| Some(&w.record.address) == errand.owner.as_ref());
        if let Some(work) = owner.filter(|w| to == Status::Dropped && w.record.working()) {
            work.interrupted = true;
            work.agent.interrupt();
        }
        let note = match to {
            Status::Done => "사람이 받아들임".to_owned(),
            // 다음 세션이 앞에서 왜 멈췄는지 알 수 있게 남긴다.
            _ => errand.note,
        };
        self.errands.held.remove(&id);
        self.errands.pressed.insert(id);
        let second = now();
        self.book(|j| j.settle_errand(id, to, &note, second));
        self.start_errands(second, cx);
        cx.notify();
    }

    pub(crate) fn forget_errand(&mut self, id: i64) {
        self.book(|j| j.forget_errand(id));
    }

    pub(crate) fn forget_errands_of(&mut self, bot: &str) {
        self.book(|j| j.forget_errands(bot));
        self.forget_deeds(bot);
    }

    /// 요즘 한 일을 한 줄로
    pub(crate) fn errand_tally(&self, bot: &str) -> String {
        let since = now() - errand::ERRAND_DAYS * 24 * 60 * 60;
        let journal = self.runs.journal.as_ref();
        let Some(tally) = journal.and_then(|j| j.tally(bot, since).ok()) else {
            return String::new();
        };
        format!(
            "지난 {}일: 끝냄 {}, 사람을 기다림 {}, 그만둠 {}, 다시 한 횟수 {}",
            errand::ERRAND_DAYS,
            tally.done,
            tally.person,
            tally.dropped,
            tally.again
        )
    }
}
