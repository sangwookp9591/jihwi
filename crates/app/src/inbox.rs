//! 승인 화면. 세션, 봇, 워크플로우가 사람에게 물은 것을 한 목록에서 보고 그 자리에서 답한다.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, FontWeight, Role, ScrollHandle, SharedString, Window, div, prelude::*, px,
};
use jihwi_core::{
    errand::Status,
    keeper::Act,
    memory,
    run::Phase,
    session::{Update, Wants},
};

use crate::{
    after::Care,
    alert::Alert,
    command::Inbox,
    dialog::Look,
    flows::{Item, by_agent},
    frame::{COLUMN, Icon, card, icon},
    run::End,
    theme::{Theme, Tone, color, tone},
    view::{Detail, Jihwi, one_line},
    work::{MONO, Mode, shorten},
};

/// 막 바뀐 목록을 읽을 틈. 줄이 밀려 다른 요청에 답하는 일을 막는다.
const READ_TIME: Duration = Duration::from_millis(400);

/// 사람을 기다리는 것 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wait {
    /// 세션과 그 세션이 보낸 요청의 ID
    Ask(String, String),
    /// 멈췄거나 실패한 작업의 단계
    Step(String, usize),
    /// 끝났지만 아직 합치지 않은 작업
    Merge(String),
    /// 봇이 돌보는 세션에 대해 제안하거나 물은 것
    Care(String),
    /// 봇이 끝내지 못한 일
    Errand(i64),
    /// 봇과 그 봇이 기억하려는 글
    Memory(String, String),
    /// 밖에서 온 워크플로우 제안
    Offer(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Do {
    See,
    Allow,
    Refuse,
    Carry,
    Pass,
    Recheck,
    Settle(Status),
    Keep(memory::Status),
    Accept,
    Again,
    Merge,
    Drop,
}

struct Request {
    wait: Wait,
    shape: Icon,
    /// 물은 세션, 봇, 작업의 이름
    who: String,
    /// 폴더처럼 어디 일인지 알 수 있는 말
    place: String,
    kind: &'static str,
    title: String,
    detail: String,
    code: bool,
    risk: Option<String>,
    /// 마지막 것이 받아들이는 단추다.
    acts: Vec<(&'static str, Do)>,
}

impl Request {
    fn find(&self, wanted: &[Do]) -> Option<usize> {
        self.acts.iter().position(|(_, act)| wanted.contains(act))
    }

    fn yes(&self) -> Option<usize> {
        self.find(&[
            Do::Allow,
            Do::Carry,
            Do::Settle(Status::Done),
            Do::Keep(memory::Status::Active),
            Do::Accept,
            Do::Merge,
        ])
    }

    fn no(&self) -> Option<usize> {
        self.find(&[
            Do::Refuse,
            Do::Pass,
            Do::Settle(Status::Dropped),
            Do::Keep(memory::Status::Archived),
            Do::Again,
        ])
    }
}

/// 승인 화면에서 보고 있는 자리
#[derive(Default)]
pub(crate) struct Approvals {
    /// 고른 요청. 사라지면 같은 자리의 다음 것을 고른다.
    pub picked: Option<Wait>,
    at: usize,
    act: Option<usize>,
    /// 지금 목록과 그것이 보이기 시작한 때
    shown: Option<(Vec<Wait>, Instant)>,
    /// 사람의 승인을 기다리는 봇의 기억. 1초마다 다시 읽는다.
    pub memories: Vec<(String, memory::Memory)>,
    scroll: ScrollHandle,
    rows: ScrollHandle,
}

impl Jihwi {
    /// 사람이 정할 것을 급한 순서로. 세션을 멈춰 세운 것이 앞에 온다.
    pub(crate) fn waits(&self) -> Vec<Wait> {
        let mut waits = Vec::new();
        for placed in &self.layout.nodes {
            let address = &placed.node.address;
            let asks = self.record(address).map(|r| r.asks.iter());
            let asks = asks.into_iter().flatten();
            waits.extend(asks.map(|a| Wait::Ask(address.clone(), a.id.clone())));
        }
        for run in self.all_runs() {
            let held = |p: &Phase| matches!(p, Phase::Doubtful(_) | Phase::Failed(_));
            if let Some(part) = run.parts.iter().position(|p| held(&p.phase)) {
                waits.push(Wait::Step(run.id.clone(), part));
            } else if run.done() {
                waits.push(Wait::Merge(run.id.clone()));
            }
        }
        for placed in &self.layout.nodes {
            let address = &placed.node.address;
            let care = self.reviews.get(address).map(|r| &r.care);
            if matches!(care, Some(Care::Said { acted: false, .. })) {
                waits.push(Wait::Care(address.clone()));
            }
        }
        let stuck = self.errands.list.iter();
        let stuck = stuck.filter(|e| e.status == Status::Person);
        waits.extend(stuck.map(|e| Wait::Errand(e.id)));
        let offers = self.flows.offers.iter();
        waits.extend(offers.map(|(name, _)| Wait::Offer(name.clone())));
        let memories = self.approvals.memories.iter();
        waits.extend(memories.map(|(bot, m)| Wait::Memory(bot.clone(), m.text.clone())));
        waits
    }

    /// 이 봇이 사람에게 물은 것의 수
    pub(crate) fn waits_of(&self, bot: &str) -> usize {
        let mine = |wait: &Wait| match wait {
            Wait::Care(address) => matches!(
                self.reviews.get(address).map(|r| &r.care),
                Some(Care::Said { bot: by, .. }) if by == bot
            ),
            Wait::Errand(id) => self
                .errands
                .list
                .iter()
                .any(|e| e.id == *id && e.bot == bot),
            Wait::Memory(by, _) => by == bot,
            Wait::Ask(address, _) => {
                self.works.settings.hands.get(address).map(String::as_str) == Some(bot)
            }
            _ => false,
        };
        self.waits().iter().filter(|w| mine(w)).count()
    }

    pub(crate) fn read_candidates(&mut self) {
        let mut found = Vec::new();
        for bot in &self.flows.bots {
            let list = self.memories_of(&bot.id).into_iter();
            let list = list.filter(|m| m.status == memory::Status::Candidate);
            found.extend(list.map(|m| (bot.id.clone(), m)));
        }
        self.approvals.memories = found;
    }

    fn session_name(&self, address: &str) -> String {
        let label = self.node(address).map(|n| one_line(&n.label));
        label.unwrap_or_else(|| address.to_owned())
    }

    fn folder_name(&self, address: &str) -> String {
        let folder = self.folder_of(address);
        let folder = folder.as_ref().and_then(|f| f.file_name());
        folder.map_or_else(String::new, |f| f.to_string_lossy().into_owned())
    }

    fn request(&self, wait: Wait) -> Option<Request> {
        let mut made = Request {
            wait: wait.clone(),
            shape: Icon::Chat,
            who: String::new(),
            place: String::new(),
            kind: "",
            title: String::new(),
            detail: String::new(),
            code: false,
            risk: None,
            acts: Vec::new(),
        };
        match wait {
            Wait::Ask(address, id) => {
                let ask = self.record(&address)?.asks.iter().find(|a| a.id == id)?;
                (made.kind, made.title) = match &ask.wants {
                    Wants::Command => ("명령 실행", "이 명령을 실행해도 될까요?".into()),
                    Wants::Edit(_) => ("파일 수정", "이 파일을 고쳐도 될까요?".into()),
                    Wants::Read(_) => ("파일 읽기", "작업 폴더 밖의 파일을 읽어도 될까요?".into()),
                    Wants::Other => ("허락", format!("{} 사용을 허락할까요?", ask.title)),
                };
                made.who = self.session_name(&address);
                made.place = self.folder_name(&address);
                let hand = self.works.settings.hands.get(&address);
                if let Some(bot) = hand.filter(|id| !id.is_empty()) {
                    made.place = format!("{} · {}", made.place, self.bot_name(bot));
                }
                made.detail = ask.detail.clone();
                made.code = true;
                made.risk = ask.risk.clone();
                made.acts = vec![
                    ("세션 보기", Do::See),
                    ("거부", Do::Refuse),
                    ("허용", Do::Allow),
                ];
            }
            Wait::Step(id, part) => {
                let run = self.all_runs().find(|r| r.id == id)?;
                let step = run.plan.steps.get(part)?;
                made.shape = Icon::Split;
                made.who = one_line(&run.plan.task);
                let folder = run.root.file_name().unwrap_or_default();
                made.place = folder.to_string_lossy().into_owned();
                made.acts = vec![("작업 보기", Do::See)];
                match &run.parts.get(part)?.phase {
                    Phase::Doubtful(why) => {
                        made.kind = "단계 확인";
                        made.title = format!("‘{}’ 단계를 받아들일까요?", step.title);
                        made.detail = why.clone();
                        made.acts.push(match by_agent(run, part) {
                            true => ("다시 맡기기", Do::Again),
                            false => ("거절", Do::Again),
                        });
                        made.acts.push(("받아들이기", Do::Accept));
                    }
                    Phase::Failed(why) => {
                        made.kind = "단계 실패";
                        made.title = format!("‘{}’ 단계가 실패해 멈췄습니다", step.title);
                        made.detail = why.clone();
                    }
                    _ => return None,
                }
            }
            Wait::Merge(id) => {
                let run = self.all_runs().find(|r| r.id == id)?;
                made.shape = Icon::Merge;
                made.who = one_line(&run.plan.task);
                let folder = run.root.file_name().unwrap_or_default();
                made.place = folder.to_string_lossy().into_owned();
                made.kind = "작업 끝맺기";
                made.title = match run.repo.is_some() {
                    true => "모든 단계가 끝났습니다. 결과를 합칠까요?".into(),
                    false => "모든 단계가 끝났습니다. 작업을 끝맺을까요?".into(),
                };
                made.detail = format!(
                    "{}단계를 마쳤습니다. 무엇이 바뀌는지 다음 창에서 보고 정합니다.",
                    run.parts.len()
                );
                made.acts = vec![
                    ("작업 보기", Do::See),
                    match run.repo.is_some() {
                        true => ("합치기", Do::Merge),
                        false => ("끝맺기", Do::Merge),
                    },
                ];
            }
            Wait::Care(address) => {
                let Care::Said { bot, order, .. } = &self.reviews.get(&address)?.care else {
                    return None;
                };
                made.shape = Icon::Bot;
                made.who = self.bot_name(bot);
                made.place = self.session_name(&address);
                let (kind, title, go) = match order.act {
                    Act::Tell => (
                        "봇의 제안",
                        "이 세션에 다음 지시를 보낼까요?".to_owned(),
                        Some("보내기"),
                    ),
                    Act::Job => (
                        "봇의 제안",
                        "새 세션을 띄워 이 일을 맡길까요?".to_owned(),
                        Some("새 세션에 맡기기"),
                    ),
                    Act::Flow => (
                        "봇의 제안",
                        format!(
                            "워크플로우 ‘{}’을(를) 시작할까요?",
                            self.flows.name(&order.flow)
                        ),
                        Some("워크플로우 시작"),
                    ),
                    _ => ("봇의 질문", "이 세션에 직접 답해 주세요".to_owned(), None),
                };
                (made.kind, made.title) = (kind, title);
                made.detail = match order.text.trim() {
                    "" => order.why.clone(),
                    text => format!("{text}\n\n까닭: {}", order.why),
                };
                made.acts = vec![("넘어가기", Do::Pass), ("세션 보기", Do::See)];
                made.acts.extend(go.map(|name| (name, Do::Carry)));
            }
            Wait::Errand(id) => {
                let errand = self.errands.list.iter().find(|e| e.id == id)?;
                let (state, note) = self.errand_state(errand);
                made.shape = Icon::Bot;
                made.who = self.bot_name(&errand.bot);
                let folder = errand.folder.file_name().unwrap_or_default();
                made.place = folder.to_string_lossy().into_owned();
                made.kind = match state.as_str() {
                    "다시 확인 중" => "다시 확인 중",
                    _ => "봇이 끝내지 못한 일",
                };
                made.title = one_line(errand.title());
                made.detail = note;
                let owner = errand.owner.as_deref().and_then(|a| self.node(a));
                let mut acts = errand_acts(owner.is_some());
                // 단추는 오른쪽 끝이 받아들이는 것이므로 그만두는 것을 앞에 둔다.
                acts.rotate_right(1);
                made.acts = acts
                    .into_iter()
                    .map(|(name, act)| {
                        let act = match act {
                            ErrandAct::See => Do::See,
                            ErrandAct::Recheck => Do::Recheck,
                            ErrandAct::Settle(to) => Do::Settle(to),
                        };
                        (name, act)
                    })
                    .collect();
            }
            Wait::Memory(bot, text) => {
                let mut list = self.approvals.memories.iter();
                let (_, found) = list.find(|(b, m)| *b == bot && m.text == text)?;
                made.shape = Icon::Bot;
                made.who = self.bot_name(&bot);
                made.place = format!("일한 곳: {}", one_line(&found.source));
                made.kind = "기억";
                made.title = "다음 일에도 쓰게 기억해 둘까요?".into();
                made.detail = text;
                made.acts = vec![
                    ("기억하지 않기", Do::Keep(memory::Status::Archived)),
                    ("기억하기", Do::Keep(memory::Status::Active)),
                ];
            }
            Wait::Offer(name) => {
                let (_, offer) = self.flows.offers.iter().find(|(n, _)| *n == name)?;
                made.shape = Icon::Flow;
                made.who = "연결한 CLI".into();
                made.place = shorten(&offer.flow.folder.display().to_string());
                made.kind = "워크플로우 제안";
                made.title = format!("‘{}’ 워크플로우를 저장할까요?", offer.flow.name);
                let steps = offer.flow.steps.iter().map(|s| s.title.as_str());
                let steps = steps.collect::<Vec<_>>().join(" → ");
                made.detail = match offer.flow.about.trim() {
                    "" => steps,
                    about => format!("{about}\n{steps}"),
                };
                made.acts = vec![("제안 지우기", Do::Drop), ("열어 보기", Do::See)];
            }
        }
        Some(made)
    }

    // 화면을 열고 고르기

    pub(crate) fn in_inbox(&self) -> bool {
        matches!(self.works.mode, Mode::Inbox)
    }

    pub(crate) fn open_inbox(&mut self, _: &Inbox, window: &mut Window, cx: &mut Context<Self>) {
        // 확인 창과 적던 완료 명령을 닫지 않는다.
        if !self.can_open_inbox() {
            return;
        }
        let open = self.in_inbox();
        // 열린 메뉴를 두면 고르던 것이 다른 세션에 적용된다.
        self.menu = None;
        if (!self.browsing() || self.palette.is_some()) && !self.go_home(window, cx) {
            return;
        }
        if !open {
            self.detail = Detail::Closed;
            self.read_candidates();
            let memories = std::mem::take(&mut self.approvals.memories);
            self.approvals = Approvals {
                memories,
                picked: self.waits().into_iter().next(),
                ..Approvals::default()
            };
            self.works.mode = Mode::Inbox;
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    fn requests(&self) -> Vec<Request> {
        let waits = self.waits().into_iter();
        waits.filter_map(|w| self.request(w)).collect()
    }

    fn place_in(&self, list: &[Request]) -> usize {
        let picked = self.approvals.picked.as_ref();
        let found = list.iter().position(|r| Some(&r.wait) == picked);
        found.unwrap_or_else(|| self.approvals.at.min(list.len().saturating_sub(1)))
    }

    fn picked_request(&self) -> Option<Request> {
        let mut list = self.requests();
        let at = self.place_in(&list);
        (at < list.len()).then(|| list.swap_remove(at))
    }

    /// 고른 요청이 낱말을 적어야 허용되는지
    pub(crate) fn inbox_risk(&self) -> Option<String> {
        self.in_inbox().then(|| self.picked_request()?.risk)?
    }

    fn act_at(&self, request: &Request) -> usize {
        // 받아들이는 것을 고른 채로 열면 무심코 누른 ↩가 답이 된다.
        let first = match request.wait {
            Wait::Memory(..) | Wait::Offer(_) => request.acts.len() - 1,
            _ => {
                let safe = request.find(&[Do::See]);
                safe.or_else(|| request.find(&[Do::Recheck])).unwrap_or(0)
            }
        };
        let last = request.acts.len() - 1;
        self.approvals.act.unwrap_or(first).min(last)
    }

    fn pick_request(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.requests();
        let Some(request) = list.get(at) else {
            return;
        };
        if self.approvals.picked.as_ref() != Some(&request.wait) {
            // 다른 요청에 적은 낱말로 허용되지 않게 한다.
            self.clear_input(window, cx);
            self.approvals.picked = Some(request.wait.clone());
            self.approvals.act = None;
            // 옮겨 간 요청도 읽을 틈을 둔다.
            self.approvals.shown = None;
        }
        self.approvals.at = at;
        cx.notify();
    }

    pub(crate) fn step_inbox(
        &mut self,
        down: isize,
        right: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = self.requests();
        let at = self.place_in(&list);
        let Some(request) = list.get(at) else {
            return;
        };
        if right != 0 {
            let last = request.acts.len() - 1;
            let act = self.act_at(request).saturating_add_signed(right).min(last);
            self.approvals.act = Some(act);
            cx.notify();
            return;
        }
        let at = at.saturating_add_signed(down).min(list.len() - 1);
        self.pick_request(at, window, cx);
        crate::crew::follow(&self.approvals.scroll, &self.approvals.rows, at);
    }

    /// 목록이 바뀐 때를 적는다. 화면을 그릴 때마다 부른다.
    pub(crate) fn note_requests(&mut self, now: Instant) {
        if !self.in_inbox() {
            return;
        }
        let waits = self.waits();
        if self.approvals.shown.as_ref().map(|(list, _)| list) != Some(&waits) {
            self.approvals.shown = Some((waits, now));
        }
    }

    fn requests_read(&self, cx: &Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let shown = self.approvals.shown.as_ref();
        shown.is_some_and(|(list, at)| *list == self.waits() && now - *at >= READ_TIME)
    }

    /// `↩`. 명령은 이 키로 허용하지 않는다.
    pub(crate) fn enter_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.picked_request() else {
            return;
        };
        let act = self.act_at(&request);
        if matches!(request.acts[act].1, Do::Allow | Do::Refuse) {
            self.works.warning = Some(Alert::info("허용은 ⌘Y, 거부는 ⌘⇧Y"));
            cx.notify();
            return;
        }
        self.press_request(&request.wait, act, window, cx);
    }

    /// `⌘Y`와 `⌘⇧Y`
    pub(crate) fn answer_inbox(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.picked_request() else {
            return;
        };
        // 고르던 요청이 그사이 사라졌으면 옆의 것에 답하지 않고 먼저 보여 준다.
        if self.approvals.picked.as_ref() != Some(&request.wait) {
            let list = self.requests();
            self.pick_request(self.place_in(&list), window, cx);
            return;
        }
        let act = if yes { request.yes() } else { request.no() };
        match act {
            Some(act) => self.press_request(&request.wait, act, window, cx),
            None => {
                self.works.warning = Some(Alert::info("아래 단추에서 고르세요"));
                cx.notify();
            }
        }
    }

    fn press_request(
        &mut self,
        wait: &Wait,
        act: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = self.requests_read(cx);
        let list = self.requests();
        let Some(at) = list.iter().position(|r| r.wait == *wait) else {
            return;
        };
        let Some(&(name, act)) = list[at].acts.get(act) else {
            return;
        };
        if act != Do::See && !read {
            return;
        }
        let typed = self.query.trim().to_owned();
        let same = self.approvals.picked.as_ref() == Some(wait);
        if act == Do::Allow
            && let Some(risk) = &list[at].risk
            && !(same && typed.eq_ignore_ascii_case(risk))
        {
            let risk = risk.clone();
            self.pick_request(at, window, cx);
            self.works.warning =
                Some(format!("되돌리기 어려운 명령입니다. {risk} 입력 후 허용").into());
            cx.notify();
            return;
        }
        self.works.warning = None;
        let who = list[at].who.clone();
        self.approvals.at = at;
        match (wait, act) {
            (_, Do::See) => return self.see_request(wait, window, cx),
            (Wait::Ask(address, id), Do::Allow | Do::Refuse) => {
                let mut works = self.works.list.iter_mut();
                if let Some(work) = works.find(|w| w.record.address == *address) {
                    work.agent.answer(id, act == Do::Allow);
                    work.record.apply(Update::Settled(id.clone()));
                }
                self.clear_input(window, cx);
                self.refresh(cx);
            }
            (Wait::Step(id, part), Do::Accept | Do::Again) => {
                self.runs.look_at(id, part + 1);
                self.settle_step(act == Do::Accept, cx);
            }
            (Wait::Merge(id), Do::Merge) => {
                self.open_run_at(&id.clone(), 0, window, cx);
                self.ask_end(End::Merge, cx);
                return;
            }
            (Wait::Care(address), Do::Carry) => {
                let own = self.record(address).is_some();
                let care = self.reviews.get(address).map(|r| &r.care);
                let tell = matches!(care, Some(Care::Said { order, .. }) if order.act == Act::Tell);
                if tell && !own {
                    // 밖에서 띄운 세션은 이어받을지 사람이 채팅에서 보고 보낸다.
                    self.show_session(address, window, cx);
                }
                self.accept_order(address, window, cx);
                if tell && !own {
                    return;
                }
            }
            (Wait::Care(address), Do::Pass) => {
                if let Some(review) = self.reviews.get_mut(address) {
                    review.care = Care::Rest;
                }
            }
            (Wait::Errand(id), Do::Recheck) => self.recheck_errand(*id, cx),
            (Wait::Errand(id), Do::Settle(to)) => self.settle_errand(*id, to, cx),
            (Wait::Memory(bot, text), Do::Keep(to)) => {
                let kept = self.flows.library();
                if let Err(e) = kept.and_then(|l| l.settle_memory(bot, text, to)) {
                    self.works.warning = Some(Alert::failed(format!("{e:#}")));
                }
                self.read_candidates();
            }
            (Wait::Offer(name), Do::Drop) => {
                let dropped = self.flows.library();
                if let Err(e) = dropped.and_then(|l| l.drop_proposal(name)) {
                    self.works.warning = Some(Alert::failed(format!("{e:#}")));
                }
                self.reload_flows();
            }
            _ => {}
        }
        self.approvals.act = None;
        if self.works.warning.is_none() {
            self.works.warning = Some(Alert::info(format!("{name}: {who}")));
        }
        let next = self.requests();
        self.approvals.picked = next.get(self.place_in(&next)).map(|r| r.wait.clone());
        cx.notify();
    }

    pub(crate) fn show_session(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut nodes = self.layout.nodes.iter();
        let Some(at) = nodes.position(|n| n.node.address == address) else {
            self.works.warning = Some("그 세션이 닫힘".into());
            return;
        };
        self.works.mode = Mode::Browse;
        self.clear_input(window, cx);
        self.select(at, window, cx);
        self.detail = Detail::Open;
        cx.notify();
    }

    fn see_request(&mut self, wait: &Wait, window: &mut Window, cx: &mut Context<Self>) {
        match wait {
            Wait::Ask(address, _) | Wait::Care(address) => self.show_session(address, window, cx),
            Wait::Step(id, part) => self.open_run_at(id, part + 1, window, cx),
            Wait::Merge(id) => self.open_run_at(id, 0, window, cx),
            Wait::Errand(id) => self.see_errand(*id, window, cx),
            Wait::Offer(name) => {
                self.works.mode = Mode::Browse;
                self.open_flows(&crate::command::Flows, window, cx);
                self.flows.select(
                    |flows, item| matches!(item, Item::Offer(at) if flows.offers[at].0 == *name),
                );
                let mut offers = self.flows.offers.iter();
                if let Some(at) = offers.position(|(n, _)| n == name) {
                    self.open_offer(at);
                }
            }
            Wait::Memory(..) => {}
        }
        cx.notify();
    }

    // 그리기

    /// 밖에서 띄워 이 앱에서는 답할 수 없는 세션
    fn away(&self) -> Vec<(String, String, String)> {
        let nodes = self.layout.nodes.iter().map(|n| &n.node);
        let nodes = nodes.filter(|n| {
            tone(&n.state) == Tone::Attention
                && self.record(&n.address).is_none()
                && !crate::crew_map::is_group(n)
                && crate::crew_map::bot_id(&n.address).is_none()
        });
        nodes
            .map(|n| {
                (
                    n.address.clone(),
                    one_line(&n.label),
                    self.folder_name(&n.address),
                )
            })
            .collect()
    }

    pub(crate) fn render_inbox(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.in_inbox() {
            return None;
        }
        let muted = color(theme.muted);
        let list = self.requests();
        let picked = self.place_in(&list);
        let count = list.len();
        let about = match count {
            0 => "지금은 없습니다. 세션이나 봇이 물으면 여기에 모입니다.".to_owned(),
            _ => format!("{count}개가 답을 기다립니다. 여기서 바로 답할 수 있습니다."),
        };
        let field = list.get(picked).is_some_and(|r| r.risk.is_some());
        let rows: Vec<_> = list
            .iter()
            .enumerate()
            .map(|(at, r)| self.render_request(at, r, at == picked, theme, cx))
            .collect();
        let away = self.away();
        Some(
            div()
                .id("inbox")
                .track_scroll(&self.approvals.scroll)
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_y_scroll()
                .px(px(32.0))
                .py(px(28.0))
                .text_size(px(13.0))
                .line_height(px(19.0))
                // 키를 받는 곳이라 보이지 않아도 그린다.
                .when(!field && self.palette.is_none(), |el| {
                    el.child(
                        div()
                            .absolute()
                            .h(px(0.0))
                            .overflow_hidden()
                            .child(self.input.clone()),
                    )
                })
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
                                .child("승인"),
                        )
                        .child(div().mt(px(2.0)).text_color(muted).child(about))
                        .when(count == 0, |el| {
                            let what = [
                                "세션이 명령을 실행하거나 파일을 고쳐도 되는지 물을 때",
                                "봇이 다음 지시나 워크플로우를 제안할 때, 일을 끝내지 못했을 때",
                                "봇이 다음에도 쓸 것을 기억해도 되는지 물을 때",
                                "나눈 작업의 단계를 확인하거나 결과를 합칠 때",
                            ];
                            let lines = what.into_iter();
                            el.child(
                                card(theme)
                                    .mt(px(16.0))
                                    .px(px(18.0))
                                    .py(px(14.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .text_color(muted)
                                    .child("이럴 때 여기에 나타납니다")
                                    .children(lines.map(|t| div().child(format!("· {t}")))),
                            )
                        })
                        .child(
                            div()
                                .id("inbox-rows")
                                .role(Role::List)
                                .aria_label("승인을 기다리는 것")
                                .track_scroll(&self.approvals.rows)
                                .mt(px(16.0))
                                .flex()
                                .flex_col()
                                .gap(px(12.0))
                                .children(rows),
                        )
                        .when(!away.is_empty(), |el| {
                            el.child(self.render_away(away, theme, cx))
                        }),
                ),
        )
    }

    fn render_request(
        &self,
        at: usize,
        request: &Request,
        on: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = color(theme.muted);
        let focus = on.then(|| self.act_at(request));
        let main = request.yes();
        let ready = request
            .risk
            .as_ref()
            .is_none_or(|word| on && self.query.trim().eq_ignore_ascii_case(word));
        let acts = request.acts.iter().enumerate().map(|(j, (name, act))| {
            let (name, wait) = (*name, request.wait.clone());
            let look = match main == Some(j) {
                true => Look::Main,
                false => Look::Plain,
            };
            let dim = *act == Do::Allow && !ready;
            let (back, ink) = look.inks(theme);
            div()
                .id(SharedString::from(format!("ask-{at}-{j}")))
                .debug_selector(move || format!("ask-{at}-{name}"))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{name}: {}", request.who)))
                .flex_none()
                .h(px(30.0))
                .px(px(14.0))
                .flex()
                .items_center()
                .rounded(px(8.0))
                .border_1()
                .border_color(color(match focus == Some(j) {
                    true => theme.accent,
                    false if look == Look::Plain => theme.line,
                    false => back,
                }))
                .bg(color(back))
                .text_color(color(ink))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .opacity(if dim { 0.45 } else { 1.0 })
                .hover(|el| match look {
                    Look::Plain => el.bg(color(theme.selection)),
                    _ => el.opacity(0.88),
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.press_request(&wait, j, window, cx);
                }))
                .child(name)
        });
        let acts: Vec<_> = acts.collect();
        card(theme)
            .id(("ask", at))
            .debug_selector(move || format!("ask-{at}"))
            // 단추로 두면 화면 낭독기가 안의 단추를 읽지 못한다.
            .role(Role::ListItem)
            .aria_label(SharedString::from(format!(
                "{} {} {}",
                request.kind, request.who, request.title
            )))
            .flex_none()
            .px(px(18.0))
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .when(on, |el| el.border_color(color(theme.line)))
            .on_click(cx.listener(move |this, _, window, cx| this.pick_request(at, window, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.0))
                    .child(icon(request.shape, 15.0, theme.muted))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(request.who.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(muted)
                            .child(request.place.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(color(theme.attention))
                            .child(request.kind),
                    ),
            )
            .child(
                div()
                    .text_size(px(14.0))
                    .line_height(px(21.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(request.title.clone()),
            )
            .when(!request.detail.trim().is_empty(), |el| {
                el.child(
                    div()
                        .id(("ask-detail", at))
                        .max_h(px(220.0))
                        .overflow_y_scroll()
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(8.0))
                        .bg(color(theme.background))
                        .border_1()
                        .border_color(color(theme.border))
                        .when(request.code, |el| el.font_family(MONO).text_size(px(12.0)))
                        .child(request.detail.trim().to_owned()),
                )
            })
            .when_some(request.risk.clone(), |el, word| {
                el.child(div().text_size(px(12.0)).text_color(muted).child(format!(
                    "되돌리기 어려운 명령입니다. 허용하려면 ‘{word}’라고 적으세요."
                )))
                .when(on, |el| el.child(self.lifted_field(theme)))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.0))
                    .children(acts),
            )
            .into_any_element()
    }

    fn render_away(
        &self,
        list: Vec<(String, String, String)>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = color(theme.muted);
        let end = list.len();
        let rows = list
            .into_iter()
            .enumerate()
            .map(|(i, (address, label, folder))| {
                crate::crew::line(i, end, false, format!("세션 보기: {label}"), theme)
                    .id(("away", i))
                    .debug_selector(move || format!("away-{i}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_session(&address, window, cx);
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(div().flex_none().text_color(muted).child(folder))
                    .child(div().flex_none().text_color(muted).child("보기 ›"))
            });
        let rows: Vec<_> = rows.collect();
        div()
            .mt(px(26.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child("밖에서 띄운 세션이 답을 기다림"),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(muted)
                    .child("이 앱에서 띄우지 않아 여기서는 답할 수 없습니다. 세션을 띄운 터미널이나 앱에서 답하세요."),
            )
            .child(card(theme).overflow_hidden().children(rows))
            .into_any_element()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrandAct {
    See,
    Recheck,
    Settle(Status),
}

/// 봇이 끝내지 못한 일에 할 수 있는 것. 승인 화면과 봇의 일 목록이 같은 말을 쓴다.
pub(crate) fn errand_acts(open: bool) -> Vec<(&'static str, ErrandAct)> {
    let see = open.then_some(("세션 보기", ErrandAct::See));
    see.into_iter()
        .chain([
            ("결과만 다시 확인", ErrandAct::Recheck),
            ("처음부터 다시 시키기", ErrandAct::Settle(Status::Ready)),
            ("완료로 하기", ErrandAct::Settle(Status::Done)),
            // `⌘⌫`는 마지막 것을 누른다.
            ("그만두기", ErrandAct::Settle(Status::Dropped)),
        ])
        .collect()
}
