//! 한 폴더에서는 한 세션만 고치게 한다.
//!
//! 겹치면 새 worktree에서 시작하거나 앞 작업을 기다리고, 따로 한 결과는 사람이 승인하면
//! 먼저 합쳐 본 뒤 원래 폴더에 합친다.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use anyhow::Result;
use gpui::{Context, Window, prelude::*};
use jihwi_core::{
    errand::{Status, Task},
    graph::Node,
    keeper,
    run::Proof,
    session::{Ask, State, Wants, outbound},
    settings::Later,
    worktree::{self, Clash, Home},
};

use crate::{
    alert::Alert,
    crew_map::{bot_id, is_group},
    inbox::Wait,
    progress::{Progress, RunCheck},
    theme::{Tone, tone},
    undo::{clash_text, joining},
    view::{Jihwi, one_line},
    work::{Draft, DraftPanel, Mode},
};

/// 세션 목록을 다 읽었다고 볼 때까지의 시간(초)
const SETTLED: u64 = 3;

/// 두 worktree를 견주는 간격(초)
const COMPARE: u64 = 10;

/// 새 작업을 어디에서 언제 할지
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Site {
    /// 앞 작업이 끝나면 그 폴더에서
    After,
    /// 새 worktree에서
    Apart,
    /// 그 폴더에서 바로
    Here,
}

impl Site {
    pub fn name(self) -> &'static str {
        match self {
            Self::After => "앞 작업이 끝나면",
            Self::Apart => "새 워크트리",
            Self::Here => "현재 폴더",
        }
    }
}

/// 따로 만든 worktree에서 끝낸 작업
pub(crate) struct Land {
    /// 세션을 끝냈으면 비어 있다.
    pub address: String,
    pub home: Home,
    /// 바뀌는 양
    pub stat: String,
    /// 파일·줄 단위 코드 diff
    pub diff: Option<jihwi_core::diff::DiffBundle>,
    pub clash: Option<Clash>,
    /// 합치지 못한 다른 까닭
    pub why: Option<String>,
    /// 사람이 나중에 보기로 함
    later: bool,
}

#[derive(Default)]
pub(crate) struct Grounds {
    /// 쉬는 세션의 worktree. 합칠 것이 없거나 아직 모르면 비어 있다.
    pub lands: HashMap<PathBuf, Option<Land>>,
    /// 세션용 worktree와 그것이 갈라져 나온 폴더
    origins: HashMap<PathBuf, PathBuf>,
    /// 지금 합치는 worktree
    pub landing: Option<PathBuf>,
    /// 합친 결과를 확인하거나 되돌리는 중인 저장소
    pub settling: Option<PathBuf>,
    /// worktree를 만드는 중인 새 작업
    making: HashSet<String>,
    /// 시작하지 못해 사람이 볼 때까지 멈춘 것
    pub stuck: HashSet<String>,
    /// 알린 두 세션과 파일. 같은 폴더면 파일이 비어 있다.
    told: HashSet<(String, String, String)>,
    comparing: bool,
    /// 허락을 기다리는 올리기 명령과 그 커밋에서 찾은 비밀값. 찾는 중이면 `None`
    sends: HashMap<(String, String), Option<Vec<String>>>,
    ticks: u64,
}

/// `git diff --shortstat`의 한 줄을 우리말로
fn amount(stat: &str) -> String {
    let parts = stat.trim().split(", ").map(|part| {
        let count = part.split(' ').next().unwrap_or_default();
        match part {
            _ if part.contains("file") => format!("파일 {count}개를 바꿈"),
            _ if part.contains("insertion") => format!("{count}줄 추가"),
            _ if part.contains("deletion") => format!("{count}줄 삭제"),
            _ => part.to_owned(),
        }
    });
    parts.collect::<Vec<_>>().join(", ")
}

/// 합친 폴더에서 완료 명령을 돌려 본다. 실패하면 그 결과를 돌려준다.
pub(crate) fn checker(
    run: RunCheck,
    command: Option<String>,
) -> impl FnOnce(&Path) -> Result<Option<String>> + Send {
    move |folder| {
        let Some(command) = command else {
            return Ok(None);
        };
        let outcome = run(&command, folder, &AtomicBool::new(false))?;
        Ok((!outcome.passed()).then(|| outcome.evidence(&command)))
    }
}

impl Jihwi {
    /// 1초마다 부른다.
    pub(crate) fn ground_tick(&mut self, cx: &mut Context<Self>) {
        self.start_later(cx);
        self.watch_lands(cx);
        self.watch_landed(cx);
        self.watch_overlaps(cx);
        self.watch_sends(cx);
        self.grounds.ticks += 1;
    }

    /// 커밋을 밖으로 올리는 명령을 허락하기 전에 비밀값이 들었는지 찾아 둔다.
    fn watch_sends(&mut self, cx: &mut Context<Self>) {
        let mut asked = HashMap::new();
        for work in &self.works.list {
            for ask in &work.record.asks {
                if ask.wants == Wants::Command && outbound(&ask.detail).is_some() {
                    let key = (work.record.address.clone(), ask.detail.clone());
                    asked.insert(key, work.record.spec.cwd.clone());
                }
            }
        }
        self.grounds.sends.retain(|key, _| asked.contains_key(key));
        for (key, cwd) in asked {
            if self.grounds.sends.contains_key(&key) {
                continue;
            }
            self.grounds.sends.insert(key.clone(), None);
            let command = key.1.clone();
            cx.spawn(async move |this, cx| {
                let found = cx
                    .background_spawn(async move { worktree::leaks_to_push(&cwd, &command) })
                    .await;
                this.update(cx, |this, cx| {
                    if let Some(kept) = this.grounds.sends.get_mut(&key) {
                        *kept = Some(found.unwrap_or_default());
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// 승인 카드에 적을, 올릴 커밋에서 찾은 비밀값
    pub(crate) fn leak_note(&self, address: &str, ask: &Ask) -> Option<String> {
        let key = (address.to_owned(), ask.detail.clone());
        let found = self.grounds.sends.get(&key)?.as_ref()?;
        (!found.is_empty()).then(|| format!("올릴 커밋을 확인하세요. {}", found.join(", ")))
    }

    /// 세션용 worktree면 갈라져 나온 폴더, 아니면 그대로
    pub(crate) fn origin(&self, folder: &Path) -> PathBuf {
        let grounds = self.runs.grounds();
        worktree::home_of(folder, &grounds)
            .map(|(_, home)| home.top.join(home.prefix).components().collect())
            .unwrap_or_else(|| folder.to_owned())
    }

    /// 화면에 적을 폴더 이름. 워크트리 경로(`/0` 등)는 원래 프로젝트 폴더 이름으로 돌려준다.
    pub(crate) fn place_name(&self, node: &Node) -> Option<String> {
        if let Some(place) = self.works.seat_of(&node.address)
            && let Some(run) = self.run_of(place)
        {
            let root = run.repo.as_ref().map_or(&run.root, |r| &r.top);
            if let Some(name) = root.file_name() {
                return Some(name.to_string_lossy().into_owned());
            }
        }
        let cwd = Path::new(node.cwd.as_ref()?);
        if let Some(origin) = self.grounds.origins.get(cwd)
            && let Some(name) = origin.file_name()
        {
            return Some(name.to_string_lossy().into_owned());
        }
        let grounds = self.runs.grounds();
        if cwd.starts_with(&grounds)
            && let Some(run) = self
                .all_runs()
                .find(|r| cwd.starts_with(grounds.join(&r.id)))
        {
            let root = run.repo.as_ref().map_or(&run.root, |r| &r.top);
            if let Some(name) = root.file_name() {
                return Some(name.to_string_lossy().into_owned());
            }
        }
        Some(cwd.file_name()?.to_string_lossy().into_owned())
    }

    // 누가 어디에서 일하는지

    /// 지금 파일을 고칠 수 있는 세션의 주소, 이름, 폴더. 밖에서 띄운 것도 센다.
    pub(crate) fn writers(&self) -> Vec<(String, String, PathBuf)> {
        let own = self.works.list.iter().filter(|w| {
            let record = &w.record;
            !record.spec.read_only && (record.working() || self.held_up(&record.address))
        });
        let own = own.map(|w| (&w.record.address, w.record.spec.cwd.clone()));
        let nodes = self.layout.nodes.iter().map(|n| &n.node);
        let away = nodes.filter(|n| {
            !is_group(n)
                && bot_id(&n.address).is_none()
                && self.record(&n.address).is_none()
                && matches!(tone(&n.state), Tone::Active | Tone::Attention)
        });
        let away = away.filter_map(|n| Some((&n.address, PathBuf::from(n.cwd.as_ref()?))));
        own.chain(away)
            .map(|(address, folder)| {
                let name = self.node(address).map(|n| one_line(&n.label));
                let name = name.unwrap_or_else(|| "방금 시작한 세션".into());
                (address.clone(), name, folder)
            })
            .collect()
    }

    /// 답은 끝났지만 이어서 고칠 수 있는지
    fn held_up(&self, address: &str) -> bool {
        self.record(address).is_some_and(|r| !r.asks.is_empty())
            || self.reviewing(address)
            || self.checking(address)
            || self.errand_judging(address)
    }

    /// 이 폴더에서 일하는 세션의 주소와 이름
    pub(crate) fn busy_in(&self, folder: &Path) -> Option<(String, String)> {
        let mut writers = self.writers().into_iter();
        let found = writers.find(|(_, _, at)| worktree::same_ground(at, folder))?;
        Some((found.0, found.1))
    }

    // 새 작업을 시작할 자리

    /// 사람이 고르지 않았고 앱이 정해도 되는 것이 없으면 비어 있다. 뒤의 것은 먼저 일하는 세션이다.
    pub(crate) fn site_of(&self, draft: &Draft) -> (Option<Site>, Option<String>) {
        let busy = draft.cwd().and_then(|f| self.busy_in(f)).map(|(_, n)| n);
        let site = match (&busy, draft.repo) {
            (_, Some(_)) if self.works.settings.apart => Some(Site::Apart),
            (None, _) => Some(Site::Here),
            (Some(_), Some(false)) => Some(Site::Apart),
            // 커밋하지 않은 변경은 worktree에 들어가지 않으므로 사람이 정한다.
            (Some(_), _) => None,
        };
        (draft.site.or(site), busy)
    }

    pub(crate) fn sites(&self, draft: &Draft) -> Vec<Site> {
        let busy = self.site_of(draft).1.is_some();
        let mut sites = Vec::new();
        sites.extend(busy.then_some(Site::After));
        sites.extend(draft.repo.map(|_| Site::Apart));
        sites.push(Site::Here);
        sites
    }

    pub(crate) fn site_about(&self, draft: &Draft, site: Site) -> String {
        let (_, busy) = self.site_of(draft);
        match (site, busy) {
            (Site::After, busy) => format!(
                "‘{}’ 다음에 이 폴더에서 이어서 합니다",
                busy.unwrap_or_default()
            ),
            (Site::Apart, _) if draft.repo == Some(true) => {
                "마지막 커밋에서 시작합니다. 커밋하지 않은 변경은 들어가지 않습니다".into()
            }
            (Site::Apart, _) => "마지막 커밋에서 갈라진 폴더에서 하고 나중에 합칩니다".into(),
            (Site::Here, Some(name)) => format!("‘{name}’ 세션의 변경을 덮어쓸 수 있습니다"),
            (Site::Here, None) => "이 폴더의 파일을 바로 고칩니다".into(),
        }
    }

    /// 새 작업 화면에서 겹친 것을 알리는 한 줄
    pub(crate) fn site_note(&self, draft: &Draft) -> Option<String> {
        let (site, busy) = self.site_of(draft);
        let name = busy?;
        Some(match site {
            _ if !draft.alone() && draft.repo.is_some() => return None,
            Some(Site::Apart) => {
                format!("‘{name}’ 세션이 이 폴더에서 일하는 중이라 새 워크트리에서 시작합니다")
            }
            Some(Site::After) => format!("‘{name}’ 세션이 끝나면 시작합니다"),
            Some(Site::Here) => {
                format!(
                    "‘{name}’ 세션도 이 폴더에서 일하는 중입니다. 서로의 변경을 덮어쓸 수 있습니다"
                )
            }
            None => {
                format!("‘{name}’ 세션이 이 폴더에서 일하는 중입니다. 시작할 때 방법을 고릅니다")
            }
        })
    }

    /// 고를 것이 있으면 목록을 열고, 없으면 시작할 자리를 돌려준다.
    pub(crate) fn settle_site(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Site> {
        let Mode::Draft(draft) = &self.works.mode else {
            return None;
        };
        let site = match self.site_of(draft) {
            // 고르는 사이 앞 작업이 끝났으면 기다릴 것이 없다.
            (Some(Site::After), None) => Some(Site::Here),
            (site, _) => site,
        };
        if site.is_none()
            && let Mode::Draft(draft) = &mut self.works.mode
        {
            draft.panel = DraftPanel::Sites;
            draft.option_pick = 0;
            draft.asked = true;
            self.clear_input(window, cx);
            cx.notify();
        }
        site
    }

    // 앞 작업을 기다리는 새 작업

    pub(crate) fn put_off(&mut self, task: Later, window: &mut Window, cx: &mut Context<Self>) {
        let id = task.id.clone();
        let mut settings = self.works.settings.clone();
        settings.later.push(task);
        self.keep(settings, cx);
        self.works.mode = Mode::Browse;
        self.open_inbox(&crate::command::Inbox, window, cx);
        self.approvals.picked = Some(Wait::Later(id));
        self.works.warning = Some(Alert::info("앞 작업이 끝나면 시작합니다"));
        cx.notify();
    }

    pub(crate) fn later(&self, id: &str) -> Option<&Later> {
        self.works.settings.later.iter().find(|t| t.id == id)
    }

    pub(crate) fn drop_later(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        settings.later.retain(|t| t.id != id);
        self.grounds.stuck.remove(id);
        self.keep(settings, cx);
    }

    /// 폴더가 비었으면 먼저 시킨 것부터 시작한다.
    fn start_later(&mut self, cx: &mut Context<Self>) {
        for task in self.works.settings.later.clone() {
            let folder = task.spec.cwd.clone();
            let grounds = &self.grounds;
            if grounds.making.contains(&task.id)
                || grounds.stuck.contains(&task.id)
                || !folder.is_dir()
                || self.busy_in(&folder).is_some()
            {
                continue;
            }
            let (id, goal) = (task.id.clone(), one_line(&task.goal));
            if self.run_task(task, &folder, None, cx).is_none() {
                self.grounds.stuck.insert(id);
                continue;
            }
            self.drop_later(&id, cx);
            self.works.warning = Some(Alert::info(format!("기다리던 작업을 시작함: {goal}")));
        }
    }

    /// `folder`는 사람이 고른 원래 폴더다. 창을 주면 시작한 세션을 연다.
    pub(crate) fn run_task(
        &mut self,
        task: Later,
        folder: &Path,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let mut spec = task.spec;
        let bot = task.bot.as_ref().and_then(|id| self.worker(id));
        if let Some(bot) = &bot {
            spec.prompt = keeper::job(bot, &self.flows.memory(&bot.id), &task.goal, "");
        }
        let (cwd, grant) = (spec.cwd.clone(), spec.grant);
        if cwd != folder {
            let origins = &mut self.grounds.origins;
            origins.insert(cwd.clone(), folder.to_owned());
        }
        let key = match window {
            Some(window) => self.launch(spec, task.auto, window, cx)?,
            None => {
                let (key, _) = self.open_session(spec, task.auto, cx)?;
                self.refresh(cx);
                key
            }
        };
        let address = self.works.by_key(key)?.record.address.clone();
        if let Some(command) = &task.check {
            self.set_check(&address, command, cwd.clone());
        }
        if task.review.is_some() {
            self.set_review(&address, task.review, cx);
        }
        if task.qa.is_some() {
            self.set_qa(&address, task.qa, cx);
        }
        if let Some(bot) = bot {
            self.set_hand(&address, &bot.id);
            let errand = Task {
                key: format!("hand:{}", jiff::Timestamp::now().as_nanosecond()),
                bot: bot.id,
                goal: task.goal,
                done_when: bot.done_when,
                folder: folder.to_owned(),
                grant,
                back: None,
            };
            self.note_errand(&errand, &address, &cwd);
        }
        Some(address)
    }

    /// 새 worktree를 만들어 시작한다. `from`은 갈라질 브랜치다.
    pub(crate) fn run_apart(
        &mut self,
        mut task: Later,
        from: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.grounds.making.insert(task.id.clone()) {
            return;
        }
        let (folder, hint) = (task.spec.cwd.clone(), task.goal.clone());
        let (fresh, grounds) = (self.works.settings.fresh, self.runs.grounds());
        self.works.warning = Some(Alert::info(match fresh {
            true => "원격의 최신 커밋을 받아 워크트리 만드는 중".to_owned(),
            false => format!("{from} 기준 워크트리 만드는 중"),
        }));
        cx.notify();
        let source = folder.clone();
        cx.spawn_in(window, async move |this, cx| {
            let made = cx
                .background_spawn(async move {
                    let (base, note) = match fresh {
                        true => worktree::latest(&source, &from),
                        false => (from.clone(), None),
                    };
                    worktree::create_session_worktree(&source, &base, &from, &grounds, &hint)
                        .map(|cwd| (cwd, note))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.grounds.making.remove(&task.id);
                this.works.calm();
                match made {
                    Ok((cwd, note)) => {
                        task.spec.cwd = cwd;
                        let id = task.id.clone();
                        if this.run_task(task, &folder, Some(window), cx).is_some() {
                            if this.later(&id).is_some() {
                                this.drop_later(&id, cx);
                            }
                            if note.is_some() {
                                this.works.warning = note.map(Alert::from);
                            }
                        }
                    }
                    Err(e) => {
                        let why = format!("워크트리를 만들지 못함: {e:#}");
                        this.works.warning = Some(Alert::failed(why));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 기다리던 작업을 지금 시작한다.
    pub(crate) fn press_later(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.later(id).cloned() else {
            return;
        };
        // 시작하지 못했던 것이면 같은 폴더에서 다시 해 본다.
        if self.grounds.stuck.remove(id) {
            self.start_later(cx);
            return;
        }
        self.run_apart(task, "HEAD".into(), window, cx);
    }

    // 따로 한 결과 합치기

    /// 합칠지 사람이 정할 worktree
    pub(crate) fn waiting_lands(&self) -> Vec<PathBuf> {
        let lands = self.grounds.lands.iter();
        let mut found: Vec<PathBuf> = lands
            .filter(|(_, land)| {
                land.as_ref()
                    .is_some_and(|l| !l.later && !l.stat.is_empty())
            })
            .map(|(folder, _)| folder.clone())
            .collect();
        found.sort();
        found
    }

    pub(crate) fn land_at(&self, folder: &Path) -> Option<&Land> {
        self.grounds.lands.get(folder)?.as_ref()
    }

    pub(crate) fn landing(&self, folder: &Path) -> bool {
        self.grounds.landing.as_deref() == Some(folder)
    }

    pub(crate) fn skip_land(&mut self, folder: &Path) {
        if let Some(Some(land)) = self.grounds.lands.get_mut(folder) {
            land.later = true;
        }
    }

    /// 세션이 쉬고 있고 앱이 확인할 것도 남지 않았는지
    pub(crate) fn rested(&self, node: &Node) -> bool {
        let address = &node.address;
        let mut errands = self.errands().iter();
        let errand = errands.find(|e| e.owner.as_ref() == Some(address));
        if errand.is_some_and(|e| e.status != Status::Done) || self.held_up(address) {
            return false;
        }
        let mut works = self.works.list.iter();
        match works.find(|w| w.record.address == *address) {
            Some(work) => work.record.state == State::Idle && !work.interrupted,
            None => !matches!(self.progress(node), Progress::Working | Progress::Waiting),
        }
    }

    /// 쉬게 된 세션의 worktree에 합칠 것이 있는지 한 번 본다.
    fn watch_lands(&mut self, cx: &mut Context<Self>) {
        let grounds = self.runs.grounds();
        let sessions = grounds.join("sessions");
        let mut seen: HashMap<PathBuf, (String, PathBuf, bool)> = HashMap::new();
        for placed in &self.layout.nodes {
            let node = &placed.node;
            let Some(cwd) = node.cwd.as_ref().map(PathBuf::from) else {
                continue;
            };
            let name = cwd.strip_prefix(&sessions).ok();
            let Some(name) = name.and_then(|p| p.components().next()) else {
                continue;
            };
            if !self.grounds.origins.contains_key(&cwd) {
                let origin = self.origin(&cwd);
                self.grounds.origins.insert(cwd.clone(), origin);
            }
            let rest = self.rested(node);
            let entry = seen.entry(sessions.join(name));
            let entry = entry.or_insert_with(|| (node.address.clone(), cwd, true));
            entry.0.clone_from(&node.address);
            entry.2 &= rest;
        }
        // 켠 직후에는 세션 목록이 아직 비어 있을 수 있다.
        if self.grounds.ticks >= SETTLED {
            let entries = std::fs::read_dir(&sessions).into_iter().flatten();
            for folder in entries.flatten().map(|e| e.path()) {
                if folder.is_dir() && !seen.contains_key(&folder) {
                    seen.insert(folder.clone(), (String::new(), folder, true));
                }
            }
        }
        let landing = self.grounds.landing.clone();
        self.grounds.lands.retain(|folder, _| {
            seen.get(folder).is_some_and(|(_, _, rest)| *rest) || landing.as_ref() == Some(folder)
        });
        for (folder, (address, cwd, rest)) in seen {
            if let Some(Some(land)) = self.grounds.lands.get_mut(&folder) {
                land.address = address;
                continue;
            }
            if !rest || self.grounds.lands.contains_key(&folder) {
                continue;
            }
            self.grounds.lands.insert(folder.clone(), None);
            let (title, grounds) = (self.land_title(&address), grounds.clone());
            let ended = address.is_empty();
            cx.spawn(async move |this, cx| {
                let found = cx
                    .background_spawn(async move {
                        let (at, home) = worktree::home_of(&cwd, &grounds)?;
                        if ended {
                            // 원래 저장소가 없어졌으면 합칠 곳도 지울 곳도 없다.
                            home.top.is_dir().then_some(())?;
                            let stat = match home.left(&at, &title) {
                                Ok(stat) => amount(&stat?),
                                Err(e) => format!("변경을 읽지 못함. {e:#}"),
                            };
                            let diff = home.diff_bundle(&at, &title).ok().filter(|b| !b.is_empty());
                            return Some((home, stat, diff));
                        }
                        home.branch.as_ref()?;
                        let stat = home.pending(&at, &title).ok()??;
                        let diff = home.diff_bundle(&at, &title).ok().filter(|b| !b.is_empty());
                        Some((home, amount(&stat), diff))
                    })
                    .await;
                this.update(cx, |this, cx| {
                    let Some((home, stat, diff)) = found else {
                        return;
                    };
                    // 읽는 사이 다시 일을 시작했으면 쉴 때 다시 본다.
                    if let Some(land) = this.grounds.lands.get_mut(&folder) {
                        *land = Some(Land {
                            address,
                            home,
                            stat,
                            diff,
                            clash: None,
                            why: None,
                            later: false,
                        });
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn land_title(&self, address: &str) -> String {
        let name = self.node(address).map(|n| one_line(&n.label));
        let name = name.unwrap_or_else(|| "세션의 작업".into());
        name.chars().take(60).collect()
    }

    /// 작업의 이름. 세션을 끝냈으면 시킨 일로 부른다.
    pub(crate) fn land_name(&self, land: &Land) -> String {
        let task = one_line(&land.home.task);
        match self.node(&land.address) {
            None if !task.is_empty() => task.chars().take(60).collect(),
            _ => self.land_title(&land.address),
        }
    }

    /// 합친 상태에서 돌릴 명령. 세션에 정한 것이 먼저다.
    pub(crate) fn land_check(&self, land: &Land) -> Option<String> {
        let own = self.checks.get(&land.address).map(|c| c.command.clone());
        own.or_else(|| {
            let home = &land.home;
            let saved = &self.works.settings.folder_checks;
            // git이 알려 준 경로는 링크를 푼 것이라 적어 둔 경로와 글자가 다를 수 있다.
            let find = |folder: PathBuf| {
                let folder = folder.canonicalize().ok()?;
                let mut saved = saved.iter();
                let same = |key: &str| Path::new(key).canonicalize().is_ok_and(|k| k == folder);
                saved.find(|(key, _)| same(key)).map(|(_, c)| c.clone())
            };
            find(home.top.join(&home.prefix)).or_else(|| find(home.top.clone()))
        })
    }

    /// 먼저 합쳐 보고 완료 명령까지 통과하면 원래 폴더에 합친다.
    pub(crate) fn land(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let Some(land) = self.land_at(folder) else {
            return;
        };
        if self.grounds.landing.is_some() || self.runs.busy {
            self.works.warning = Some("다른 결과를 합치는 중. 끝난 뒤에 다시".into());
            return;
        }
        if let Some((_, name)) = self.busy_in(&land.home.top) {
            let why = format!("‘{name}’ 세션이 합칠 폴더에서 일하는 중. 끝난 뒤에 다시");
            self.works.warning = Some(why.into());
            return;
        }
        if self.settling(&land.home.top) {
            self.works.warning = Some("앞에서 합친 결과를 확인하는 중. 끝난 뒤에 다시".into());
            return;
        }
        let (home, title) = (land.home.clone(), self.land_name(land));
        let command = self.land_check(land);
        let check = checker(self.run.clone(), command.clone());
        let name = folder.file_name().unwrap_or_default();
        let place = self.runs.grounds().join("landing").join(name);
        let folder = folder.to_owned();
        self.grounds.landing = Some(folder.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (at, name) = (folder.clone(), title.clone());
            let (landed, joined) = cx
                .background_spawn(async move {
                    joining(&home.repo(), || home.land(&at, &name, &place, check))
                })
                .await;
            this.update(cx, |this, cx| {
                this.grounds.landing = None;
                let (name, command_too) = (title.clone(), command.clone());
                this.keep_landed(joined, name, command_too, Some(folder.clone()));
                this.landed(&folder, &title, command, landed);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn landed(
        &mut self,
        folder: &Path,
        title: &str,
        command: Option<String>,
        landed: Result<Option<Clash>>,
    ) {
        let Some(Some(land)) = self.grounds.lands.get_mut(folder) else {
            return;
        };
        let onto = land.home.branch.clone().unwrap_or_default();
        let address = land.address.clone();
        let failed = landed.as_ref().ok().and_then(|c| c.as_ref());
        let failed = failed.map(|c| c.why.clone());
        // 충돌했으면 명령을 돌리지 않았다.
        if let Some(command) = command.filter(|_| landed.is_ok())
            && failed.as_ref().is_none_or(|why| !why.is_empty())
        {
            let ok = failed.is_none();
            let detail = failed.unwrap_or_else(|| format!("$ {command}\n통과"));
            let proof = Proof::now(title, "", "합친 뒤 완료 명령", ok, detail);
            if let Err(e) = self.runs.prove(&proof) {
                let why = format!("확인 기록을 남기지 못함. {e:#}");
                self.works.warning = Some(Alert::failed(why));
            }
        }
        match landed {
            Ok(None) => {
                self.grounds.lands.insert(folder.to_owned(), None);
                self.note(&address, &format!("앱이 이 작업을 {onto}에 합침"));
                self.works.warning = Some(Alert::info(format!("{onto}에 합침: {title}")));
            }
            Ok(Some(clash)) => {
                let why = format!("합치지 않음. {}", clash.reason());
                land.clash = Some(clash);
                land.why = None;
                self.works.warning = Some(Alert::failed(why));
            }
            Err(e) => {
                land.why = Some(format!("{e:#}"));
                self.works.warning = Some(Alert::failed(format!("합치지 못함. {e:#}")));
            }
        }
    }

    /// 합치지 못한 것을 그 작업을 한 세션이 풀게 한다.
    pub(crate) fn send_clash(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let Some(land) = self.land_at(folder) else {
            return;
        };
        let Some(text) = clash_text(land) else {
            return;
        };
        let address = land.address.clone();
        // 고치고 나면 다시 묻는다.
        self.skip_land(folder);
        self.send_back(&address, "합치지 못해 돌려보냄", &text, cx);
    }

    /// 세션이 다시 일하면 앞에서 본 결과는 옛것이다.
    pub(crate) fn stir_land(&mut self, address: &str) {
        let Some(cwd) = self.folder_of(address) else {
            return;
        };
        let landing = self.grounds.landing.clone();
        let lands = &mut self.grounds.lands;
        lands.retain(|folder, _| !cwd.starts_with(folder) || landing.as_ref() == Some(folder));
    }

    // 겹쳐 고치는 것 알리기

    fn watch_overlaps(&mut self, cx: &mut Context<Self>) {
        let writers: Vec<_> = self
            .writers()
            .into_iter()
            // 주소를 받기 전의 이름은 곧 바뀐다.
            .filter(|(address, _, _)| !address.starts_with("new:"))
            .map(|(address, name, folder)| {
                let root = worktree::root_of(&folder).unwrap_or(folder);
                (address, name, root)
            })
            .collect();
        let compare = self.grounds.ticks.is_multiple_of(COMPARE) && !self.grounds.comparing;
        let mut pairs = Vec::new();
        for (at, one) in writers.iter().enumerate() {
            for other in &writers[at + 1..] {
                // 둘 다 밖에서 띄운 세션이면 이 앱이 정할 것이 아니다.
                if self.record(&one.0).is_none() && self.record(&other.0).is_none() {
                    continue;
                }
                if one.2 == other.2 {
                    self.tell_overlap(one, other, &[], cx);
                } else if compare {
                    let project = worktree::project_of(&one.2);
                    if project.is_some() && project == worktree::project_of(&other.2) {
                        pairs.push((one.clone(), other.clone()));
                    }
                }
            }
        }
        if pairs.is_empty() {
            return;
        }
        self.grounds.comparing = true;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let pairs = pairs.into_iter().filter_map(|(one, other)| {
                        let files = worktree::overlap(&one.2, &other.2).ok()?;
                        (!files.is_empty()).then_some((one, other, files))
                    });
                    pairs.collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                this.grounds.comparing = false;
                for (one, other, files) in found {
                    this.tell_overlap(&one, &other, &files, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// 두 세션과 파일마다 한 번만 알린다.
    fn tell_overlap(
        &mut self,
        one: &(String, String, PathBuf),
        other: &(String, String, PathBuf),
        files: &[String],
        cx: &mut Context<Self>,
    ) {
        let (first, last) = (
            one.0.clone().min(other.0.clone()),
            one.0.clone().max(other.0.clone()),
        );
        let told = &mut self.grounds.told;
        let mut new = |file: &str| told.insert((first.clone(), last.clone(), file.to_owned()));
        let why = if files.is_empty() {
            if !new("") {
                return;
            }
            "같은 폴더에서 일하는 중. 서로의 변경을 덮어쓸 수 있음".to_owned()
        } else {
            let fresh: Vec<&String> = files.iter().filter(|f| new(f)).collect();
            match fresh[..] {
                [] => return,
                [file] => format!("같은 파일을 고치는 중: {file}. 합칠 때 충돌할 수 있음"),
                [file, ..] => format!(
                    "같은 파일을 고치는 중: {file} 외 {}개. 합칠 때 충돌할 수 있음",
                    fresh.len() - 1
                ),
            }
        };
        for (here, there) in [(one, other), (other, one)] {
            self.note(&here.0, &format!("‘{}’ 세션과 {why}", there.1));
        }
        let names = format!("‘{}’, ‘{}’", one.1, other.1);
        self.works.warning = Some(format!("{names}: {why}").into());
        self.tell_person(&one.0, why, names, cx);
        cx.notify();
    }
}
