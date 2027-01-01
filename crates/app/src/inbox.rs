//! 승인 화면. 세션, 봇, 워크플로우가 사람에게 물은 것을 한 목록에서 보고 그 자리에서 답한다.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, Context, FontWeight, Role, ScrollHandle, SharedString, Window, div, prelude::*, px,
};
use jihwi_core::{
    errand::Status,
    keeper::Act,
    memory,
    run::{Merging, Phase},
    session::{Question, Update, Wants},
    worktree,
};

use crate::{
    after::Care,
    alert::Alert,
    choose,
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
    /// 앱이 더 고치지 못하거나 읽지 못하는 PR
    Pull(String),
    /// 맡은 이슈가 취소돼 멈춘 작업
    Dropped(String),
    /// 봇이 돌보는 세션에 대해 제안하거나 물은 것
    Care(String),
    /// 봇이 끝내지 못한 일
    Errand(i64),
    /// 봇과 그 봇이 기억하려는 글
    Memory(String, String),
    /// 폴더와, 통과한 QA가 그 폴더의 안내에 더하자고 한 글
    Tip(String, String),
    /// 안 쓰는 빌드 결과를 지우자고 한 봇
    Tidy(String),
    /// 밖에서 온 워크플로우 제안
    Offer(String),
    /// 따로 만든 worktree에서 끝낸 작업
    Land(PathBuf),
    /// 합친 뒤 실패해 되돌릴지 정할 커밋
    Undo(String),
    /// 앞 작업이 끝나기를 기다리는 새 작업. 답을 기다리는 것은 아니다.
    Later(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Do {
    See,
    Allow,
    Refuse,
    /// 고른 답을 보낸다.
    Reply,
    Carry,
    Pass,
    Recheck,
    Settle(Status),
    Keep(memory::Status),
    Accept,
    /// 고쳐서 받아들인다.
    Edit,
    Again,
    /// 실패한 단계를 다시 한다.
    Redo,
    /// 검토가 한 말을 붙여 고친 단계를 다시 한다.
    Object,
    Merge,
    /// 새 브랜치로 올려 PR을 만든다.
    Pull,
    /// 합친 것을 되돌린다.
    Undo,
    /// 남은 작업에 새 세션으로 이어서 한다.
    Resume,
    Drop,
    /// 기다리지 않고 시작
    Now,
}

struct Request {
    wait: Wait,
    shape: Icon,
    /// 봇이 물었으면 그 봇의 ID
    bot: Option<String>,
    /// 물은 세션, 봇, 작업의 이름
    who: String,
    /// 폴더처럼 어디 일인지 알 수 있는 말
    place: String,
    kind: &'static str,
    title: String,
    detail: String,
    code: bool,
    /// 허락이 아니라 골라 달라는 것이면 그 물음
    questions: Vec<Question>,
    risk: Option<String>,
    /// 올릴 커밋에서 찾은 비밀값
    leak: Option<String>,
    /// 마지막 것이 받아들이는 단추다.
    acts: Vec<(&'static str, Do)>,
}

/// 줄인 상자에 다 들어가지 않을 만큼 긴지. 폭은 어림한다.
fn tall(text: &str) -> bool {
    let rows = text.trim().lines().map(|l| l.chars().count() / 90 + 1);
    rows.sum::<usize>() > 10
}

impl Request {
    fn find(&self, wanted: &[Do]) -> Option<usize> {
        self.acts.iter().rposition(|(_, act)| wanted.contains(act))
    }

    fn yes(&self) -> Option<usize> {
        self.find(&[
            Do::Allow,
            Do::Reply,
            Do::Carry,
            Do::Settle(Status::Done),
            Do::Keep(memory::Status::Active),
            Do::Accept,
            Do::Now,
            Do::Merge,
            Do::Pull,
            Do::Undo,
        ])
    }

    fn no(&self) -> Option<usize> {
        self.find(&[
            Do::Refuse,
            Do::Pass,
            Do::Settle(Status::Dropped),
            Do::Keep(memory::Status::Archived),
            Do::Again,
            Do::Object,
            Do::Drop,
        ])
    }
}

/// 승인 화면의 긴급도 분류 탭
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum InboxTab {
    #[default]
    All,
    Urgent,
    Merge,
    Bots,
}

impl InboxTab {
    pub const ALL: [Self; 4] = [Self::All, Self::Urgent, Self::Merge, Self::Bots];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "전체",
            Self::Urgent => "긴급",
            Self::Merge => "합치기 · PR",
            Self::Bots => "봇 · 제안",
        }
    }
}

impl Wait {
    pub(crate) fn bucket(&self) -> InboxTab {
        match self {
            Self::Ask(..) | Self::Step(..) | Self::Undo(_) => InboxTab::Urgent,
            Self::Merge(_) | Self::Pull(_) | Self::Dropped(_) | Self::Land(_) | Self::Later(_) => {
                InboxTab::Merge
            }
            Self::Care(_)
            | Self::Errand(_)
            | Self::Memory(..)
            | Self::Tip(..)
            | Self::Tidy(_)
            | Self::Offer(_) => InboxTab::Bots,
        }
    }
}

/// 승인 화면에서 보고 있는 자리
#[derive(Default)]
pub(crate) struct Approvals {
    /// 고른 요청. 사라지면 같은 자리의 다음 것을 고른다.
    pub picked: Option<Wait>,
    pub tab: InboxTab,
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
    /// 사람의 답을 기다리는 것의 수
    pub fn waiting(&self) -> usize {
        self.waits().len()
    }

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
            let origin = run.origin.as_ref();
            if origin.is_some_and(|o| o.dropped.is_some()) {
                waits.push(Wait::Dropped(run.id.clone()));
            } else if run.resting() {
                let trouble = run.watch.as_ref().and_then(|w| w.trouble());
                waits.extend(trouble.map(|_| Wait::Pull(run.id.clone())));
            } else if let Some(part) = run.parts.iter().position(|p| held(&p.phase)) {
                waits.push(Wait::Step(run.id.clone(), part));
            } else if run.done() {
                waits.push(Wait::Merge(run.id.clone()));
            }
        }
        // 이미 합쳐져 다른 작업에도 영향을 주므로 새로 합칠 것보다 먼저다.
        waits.extend(self.waiting_undos().into_iter().map(Wait::Undo));
        waits.extend(self.waiting_lands().into_iter().map(Wait::Land));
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
        let tips = self.works.settings.qa_tips.iter();
        let tips = tips.filter(|(_, tip)| !tip.lines.is_empty());
        waits.extend(tips.map(|(key, tip)| Wait::Tip(key.clone(), tip.lines.join("\n"))));
        waits.extend(self.waiting_tidies().into_iter().map(Wait::Tidy));
        waits
    }

    /// 승인 화면에 늘어놓을 것. 기다리는 새 작업이 맨 뒤에 온다.
    fn lined(&self) -> Vec<Wait> {
        let mut lined = self.waits();
        let later = self.works.settings.later.iter();
        lined.extend(later.map(|t| Wait::Later(t.id.clone())));
        lined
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
            Wait::Memory(by, _) | Wait::Tidy(by) => by == bot,
            Wait::Ask(address, _) => {
                self.works.settings.hands.get(address).map(String::as_str) == Some(bot)
            }
            Wait::Land(folder) => self.land_at(folder).is_some_and(|land| {
                self.works
                    .settings
                    .hands
                    .get(&land.address)
                    .map(String::as_str)
                    == Some(bot)
            }),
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

    pub(crate) fn session_name(&self, address: &str) -> String {
        let label = self.node(address).map(|n| one_line(&n.label));
        label.unwrap_or_else(|| address.to_owned())
    }

    fn folder_name(&self, address: &str) -> String {
        let name = self.node(address).and_then(|n| self.place_name(n));
        name.unwrap_or_default()
    }

    fn request(&self, wait: Wait) -> Option<Request> {
        let mut made = Request {
            wait: wait.clone(),
            shape: Icon::Chat,
            bot: None,
            who: String::new(),
            place: String::new(),
            kind: "",
            title: String::new(),
            detail: String::new(),
            code: false,
            questions: Vec::new(),
            risk: None,
            leak: None,
            acts: Vec::new(),
        };
        match wait {
            Wait::Ask(address, id) => {
                let ask = self.record(&address)?.asks.iter().find(|a| a.id == id)?;
                (made.kind, made.title) = match &ask.wants {
                    Wants::Command => ("명령 실행", "이 명령을 실행해도 될까요?".into()),
                    Wants::Edit(_) => ("파일 수정", "이 파일을 고쳐도 될까요?".into()),
                    Wants::Read(_) => ("파일 읽기", "작업 폴더 밖의 파일을 읽어도 될까요?".into()),
                    Wants::Choose(_) => ("물음", one_line(&ask.title)),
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
                made.leak = self.leak_note(&address, ask);
                made.acts = vec![
                    ("세션 보기", Do::See),
                    ("거부", Do::Refuse),
                    ("허용", Do::Allow),
                ];
                if let Wants::Choose(questions) = &ask.wants {
                    made.questions = questions.clone();
                    made.detail.clear();
                    made.acts[1].0 = choose::SKIP;
                    made.acts[2] = (choose::SEND, Do::Reply);
                }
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
                            _ if run.objection() == Some(part) => ("다시 고치기", Do::Object),
                            true => ("다시 맡기기", Do::Again),
                            false => ("거절", Do::Again),
                        });
                        made.acts.push(("받아들이기", Do::Accept));
                    }
                    Phase::Failed(why) => {
                        made.kind = "단계 실패";
                        made.title = format!("‘{}’ 단계가 실패해 멈췄습니다", step.title);
                        made.detail = why.clone();
                        // 다시 하면 안 되는 명령일 수 있어 허용 키로는 고르지 않는다.
                        made.acts.push(match by_agent(run, part) {
                            true => ("다시 맡기기", Do::Redo),
                            false => ("다시 실행", Do::Redo),
                        });
                    }
                    _ => return None,
                }
            }
            Wait::Pull(id) => {
                let run = self.all_runs().find(|r| r.id == id)?;
                let watch = run.watch.as_ref()?;
                made.shape = Icon::Merge;
                made.who = one_line(&run.plan.task);
                made.place = watch.slug.clone();
                made.kind = "PR 확인";
                made.title = format!("PR #{}을 직접 봐 주세요", watch.number);
                made.detail = watch.trouble()?;
                made.acts = vec![("내가 맡기", Do::Pass), ("PR 열기", Do::See)];
                // 읽지 못하는 동안에는 다시 맡겨도 할 수 있는 것이 없다.
                if watch.held.is_some() {
                    made.acts.push(("다시 맡기기", Do::Redo));
                }
            }
            Wait::Dropped(id) => {
                let run = self.all_runs().find(|r| r.id == id)?;
                made.shape = Icon::Split;
                made.who = one_line(&run.plan.task);
                let folder = run.root.file_name().unwrap_or_default();
                made.place = folder.to_string_lossy().into_owned();
                made.kind = "이슈 취소";
                made.title = "맡은 이슈가 취소돼 멈췄습니다. 하던 작업을 버릴까요?".into();
                made.detail = run.origin.as_ref()?.dropped.clone()?;
                made.acts = vec![
                    ("작업 보기", Do::See),
                    ("이어 하기", Do::Redo),
                    ("버리기", Do::Drop),
                ];
            }
            Wait::Merge(id) => {
                let run = self.all_runs().find(|r| r.id == id)?;
                if let Some(watch) = run.watch.as_ref() {
                    made.shape = Icon::Merge;
                    made.who = one_line(&run.plan.task);
                    made.place = watch.slug.clone();
                    made.kind = "PR에 더 올리기";
                    made.title = format!("PR #{}을 고쳤습니다. 더 올릴까요?", watch.number);
                    let fixing = watch.fixing.map_or("고치기", |f| f.title());
                    let last = run.parts.last().map(|p| p.result.as_str());
                    made.detail = format!("{fixing}\n\n{}", last.unwrap_or_default());
                    made.acts = vec![
                        ("내가 맡기", Do::Pass),
                        ("작업 보기", Do::See),
                        ("PR에 더 올리기", Do::Pull),
                    ];
                    return Some(made);
                }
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
                for (title, said) in run.judgments() {
                    made.detail += &format!("\n\n{title}\n{said}");
                }
                if let Some(issue) = run.issue().filter(|_| run.changed()) {
                    made.kind = "PR 만들기";
                    made.title =
                        format!("이슈 #{}의 작업이 끝났습니다. PR을 만들까요?", issue.number);
                    made.detail = format!("{}\n{}\n\n{}", issue.title, issue.url, made.detail);
                    made.acts = vec![
                        ("작업 보기", Do::See),
                        ("내 폴더에 합치기", Do::Merge),
                        ("PR 만들기", Do::Pull),
                    ];
                    if run.objection().is_some() {
                        made.acts.insert(1, ("다시 고치기", Do::Object));
                    }
                    return Some(made);
                }
                let merging = run.origin.as_ref().map(|o| o.merge).unwrap_or_default();
                let unfit = run.unfit();
                let list = format!("- {}", unfit.join("\n- "));
                made.detail += &match (merging, unfit.is_empty()) {
                    (Merging::App, false) => {
                        format!("\n\n앱이 스스로 합치지 않은 까닭\n{list}")
                    }
                    (Merging::Trial, true) => {
                        "\n\n시험 운영: 앱이 합치기를 시작했을 결과입니다.".to_owned()
                    }
                    (Merging::Trial, false) => {
                        format!("\n\n시험 운영: 앱이 사람에게 넘겼을 결과입니다.\n{list}")
                    }
                    _ => String::new(),
                };
                made.acts = vec![
                    ("작업 보기", Do::See),
                    match run.repo.is_some() {
                        true => ("합치기", Do::Merge),
                        false => ("끝맺기", Do::Merge),
                    },
                ];
                if run.objection().is_some() {
                    made.acts.insert(1, ("다시 고치기", Do::Object));
                }
            }
            Wait::Care(address) => {
                let Care::Said { bot, order, .. } = &self.reviews.get(&address)?.care else {
                    return None;
                };
                made.bot = Some(bot.clone());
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
                made.bot = Some(errand.bot.clone());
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
                let acts = errand_acts(owner.is_some());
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
                made.bot = Some(bot.clone());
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
            Wait::Tip(key, text) => {
                let tip = self.works.settings.qa_tips.get(&key)?;
                let name = key.rsplit('/').next().unwrap_or(&key);
                made.who = name.to_owned();
                made.place = format!("QA한 일: {}", tip.from);
                made.kind = "QA 안내";
                made.title = "통과한 확인 방법을 이 폴더의 다음 QA에도 쓸까요?".into();
                made.detail = text;
                made.acts = vec![
                    ("저장하지 않기", Do::Drop),
                    ("고쳐서 저장", Do::Edit),
                    ("저장하기", Do::Accept),
                ];
            }
            Wait::Tidy(bot) => {
                (made.title, made.detail) = self.tidy_text(&bot)?;
                made.who = self.bot_name(&bot);
                made.place = "이 컴퓨터".into();
                made.kind = "디스크 정리";
                made.bot = Some(bot);
                made.acts = vec![
                    ("목록 보기", Do::See),
                    ("이번에는 두기", Do::Pass),
                    ("지우기", Do::Carry),
                ];
            }
            Wait::Land(folder) => {
                let land = self.land_at(&folder)?;
                let onto = land.home.branch.as_deref().unwrap_or_default();
                let top = land.home.top.file_name().unwrap_or_default();
                made.shape = Icon::Merge;
                let ended = land.address.is_empty();
                made.who = self.land_name(land);
                made.place = match onto {
                    "" => top.to_string_lossy().into_owned(),
                    _ => format!("{} · {onto}", top.to_string_lossy()),
                };
                made.kind = match ended {
                    true => "남은 작업",
                    false => "작업 합치기",
                };
                let how = match self.land_check(land) {
                    Some(command) => {
                        format!("먼저 따로 합쳐서 `{command}` 명령을 실행하고, 통과하면 합칩니다.")
                    }
                    None => "정해 둔 완료 명령이 없어 충돌이 없는지만 확인하고 합칩니다.".into(),
                };
                if self.landing(&folder) {
                    made.kind = "합치는 중";
                    made.title = "따로 합쳐 보고 확인하는 중입니다".into();
                    made.detail = how;
                    made.acts = vec![match ended {
                        true => ("나중에", Do::Pass),
                        false => ("세션 보기", Do::See),
                    }];
                } else if ended {
                    let (title, detail) = match (&land.clash, &land.why) {
                        (Some(clash), _) => (
                            "합치지 못했습니다. 이어서 고칠까요?".to_owned(),
                            format!("{}\n\n{}", clash.reason(), clash.why),
                        ),
                        (None, Some(why)) => (
                            format!("{onto}에 합치지 못했습니다. 다시 합칠까요?"),
                            format!("{why}\n\n{}", land.stat),
                        ),
                        _ if onto.is_empty() => (
                            "끝낸 세션의 작업이 올리지 않은 채 남아 있습니다".to_owned(),
                            format!(
                                "{}\n\n원격 브랜치에서 시작해 앱이 합치지 않습니다. 이어서 하며 올리거나 지우세요.",
                                land.stat
                            ),
                        ),
                        _ => (
                            format!("끝낸 세션의 작업이 남아 있습니다. {onto}에 합칠까요?"),
                            format!("{}\n\n{how}", land.stat),
                        ),
                    };
                    (made.title, made.detail) = (title, detail);
                    made.acts = vec![("지우기", Do::Drop), ("나중에", Do::Pass)];
                    let carry = ("이어서 하기", Do::Resume);
                    match land.clash {
                        _ if onto.is_empty() => made.acts.push(carry),
                        Some(_) => made.acts.extend([("다시 합치기", Do::Merge), carry]),
                        None => made.acts.extend([carry, ("합치기", Do::Merge)]),
                    }
                } else if let Some(clash) = &land.clash {
                    made.title = "합치지 못했습니다. 이 세션이 고치게 할까요?".into();
                    made.detail = match &clash.why[..] {
                        "" => clash.reason(),
                        why => format!("{}\n\n{why}", clash.reason()),
                    };
                    made.acts = vec![
                        ("나중에", Do::Pass),
                        ("세션 보기", Do::See),
                        ("다시 합치기", Do::Merge),
                    ];
                    // 밖에서 띄운 세션에는 보낼 수 없다.
                    if self.record(&land.address).is_some() {
                        made.acts.push(("고치게 하기", Do::Carry));
                    }
                } else {
                    made.title = match land.why {
                        Some(_) => format!("{onto}에 합치지 못했습니다. 다시 합칠까요?"),
                        None => format!("따로 한 작업이 끝났습니다. {onto}에 합칠까요?"),
                    };
                    made.detail = match &land.why {
                        Some(why) => format!("{why}\n\n{}", land.stat),
                        None => format!("{}\n\n{how}", land.stat),
                    };
                    made.acts = vec![
                        ("나중에", Do::Pass),
                        ("세션 보기", Do::See),
                        ("합치기", Do::Merge),
                    ];
                }
            }
            Wait::Undo(commit) => {
                let landed = self.landed_at(&commit)?;
                let joined = &landed.joined;
                let top = joined.top.file_name().unwrap_or_default();
                let onto = joined.branch.as_deref().unwrap_or_default();
                made.shape = Icon::Merge;
                made.who = landed.title.clone();
                made.place = format!("{} · {onto}", top.to_string_lossy());
                made.kind = "합친 뒤 실패";
                made.title = "합친 뒤 원래 폴더에서 완료 명령이 실패했습니다. 되돌릴까요?".into();
                made.detail = format!(
                    "되돌리는 커밋을 새로 만듭니다. 기록과 다른 변경은 그대로입니다.\n\n{}",
                    landed.why.as_deref()?
                );
                made.acts = vec![
                    ("그대로 두기", Do::Pass),
                    ("다시 확인", Do::Recheck),
                    ("되돌리기", Do::Undo),
                ];
                if self.fixer(landed).is_some() {
                    made.acts.push(("되돌리고 고치게 하기", Do::Carry));
                }
            }
            Wait::Later(id) => {
                let task = self.later(&id)?;
                let folder = &task.spec.cwd;
                let name = folder.file_name().unwrap_or_default();
                made.who = task.spec.provider.name().into();
                made.place = name.to_string_lossy().into_owned();
                made.kind = "차례를 기다림";
                made.title = one_line(&task.goal);
                let busy = self.busy_in(folder);
                let stuck = self.grounds.stuck.contains(&id);
                made.detail = match &busy {
                    _ if !folder.is_dir() => "폴더가 없어 시작하지 못합니다.".into(),
                    _ if stuck => "시작하지 못했습니다.".into(),
                    Some((_, name)) => format!("‘{name}’ 세션이 끝나면 이 폴더에서 시작합니다."),
                    None => "곧 시작합니다.".into(),
                };
                made.acts = vec![("취소", Do::Drop)];
                if busy.is_some() {
                    made.acts.push(("앞 작업 보기", Do::See));
                }
                if stuck {
                    made.acts.push(("다시 시작", Do::Now));
                } else if busy.is_some() && worktree::root_of(folder).is_some() {
                    made.acts.push(("새 워크트리에서 지금 시작", Do::Now));
                    made.detail += " 지금 시작하면 마지막 커밋에서 갈라지고, 커밋하지 않은 변경은 들어가지 않습니다.";
                }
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

    fn all_requests(&self) -> Vec<Request> {
        let waits = self.lined().into_iter();
        waits.filter_map(|w| self.request(w)).collect()
    }

    fn requests(&self) -> Vec<Request> {
        let tab = self.approvals.tab;
        self.all_requests()
            .into_iter()
            .filter(|r| tab == InboxTab::All || r.wait.bucket() == tab)
            .collect()
    }

    pub(crate) fn set_inbox_tab(
        &mut self,
        tab: InboxTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.approvals.tab == tab {
            return;
        }
        self.approvals.tab = tab;
        self.approvals.at = 0;
        self.approvals.act = None;
        self.approvals.shown = None;
        let next = self.requests();
        self.approvals.picked = next.first().map(|r| r.wait.clone());
        self.clear_input(window, cx);
        cx.notify();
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

    pub(crate) fn picked_wait(&self) -> Option<Wait> {
        self.picked_request().map(|r| r.wait)
    }

    /// 카드 안의 선택지를 누르면 그 카드부터 고른다.
    pub(crate) fn pick_wait(&mut self, wait: &Wait, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.requests().iter().position(|r| r.wait == *wait);
        if let Some(at) = found {
            self.approvals.act = None;
            self.pick_request(at, window, cx);
        }
    }

    /// 고른 요청이 낱말을 적어야 허용되는지
    pub(crate) fn inbox_risk(&self) -> Option<String> {
        self.in_inbox().then(|| self.picked_request()?.risk)?
    }

    fn act_at(&self, request: &Request) -> usize {
        // 받아들이는 것을 고른 채로 열면 무심코 누른 ↩가 답이 된다.
        let first = match request.wait {
            Wait::Memory(..) | Wait::Tip(..) | Wait::Offer(_) => request.acts.len() - 1,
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
            if !request.questions.is_empty() && self.approvals.act.is_none() {
                // 선택지에서 단추로 나온다. 오른쪽 끝이 보내기다.
                self.approvals.act = Some(if right > 0 { last } else { 0 });
                cx.notify();
                return;
            }
            let act = self.act_at(request).saturating_add_signed(right).min(last);
            self.approvals.act = Some(act);
            cx.notify();
            return;
        }
        if !request.questions.is_empty() {
            // 단추에 있었으면 보던 선택지로 돌아간다.
            if self.approvals.act.take().is_some() {
                cx.notify();
                return;
            }
            if self.step_choice(down, window, cx) {
                return;
            }
        }
        let at = at.saturating_add_signed(down).min(list.len() - 1);
        self.pick_request(at, window, cx);
        crate::crew::follow(&self.approvals.scroll, &self.approvals.rows, at);
    }

    /// 목록이 바뀐 때를 적는다. 화면을 그릴 때마다 부르며, 새로 잠금 시각을 적었으면 true다.
    pub(crate) fn note_requests(&mut self, now: Instant) -> bool {
        if !self.in_inbox() {
            return false;
        }
        let waits = self.lined();
        if self.approvals.shown.as_ref().map(|(list, _)| list) != Some(&waits) {
            self.approvals.shown = Some((waits, now));
            return true;
        }
        false
    }

    fn requests_read(&self, cx: &Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let shown = self.approvals.shown.as_ref();
        shown.is_some_and(|(list, at)| *list == self.lined() && now - *at >= READ_TIME)
    }

    /// `↩`. 명령은 이 키로 허용하지 않는다.
    pub(crate) fn enter_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.picked_request() else {
            return;
        };
        let chooses = !request.questions.is_empty();
        if chooses && self.approvals.act.is_none() {
            self.enter_choice(window, cx);
            return;
        }
        let act = self.act_at(&request);
        if !chooses && matches!(request.acts[act].1, Do::Allow | Do::Refuse) {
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
            let at = self.place_in(&self.requests());
            // 바뀐 목록을 이미 읽을 만큼 보였으면 골라진 것으로 보이는 그 카드에 답한다.
            let read = self.requests_read(cx);
            let shown = self.approvals.shown.take();
            self.pick_request(at, window, cx);
            if !read {
                return;
            }
            self.approvals.shown = shown;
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
        if act == Do::Reply {
            self.pick_wait(wait, window, cx);
            if !self.send_choice(window, cx) {
                cx.notify();
                return;
            }
            self.refresh(cx);
        }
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
            (Wait::Step(id, part), Do::Redo) => {
                self.runs.look_at(id, part + 1);
                self.turn_run(cx);
            }
            (Wait::Merge(id), Do::Merge | Do::Pull) => {
                self.open_run_at(&id.clone(), 0, window, cx);
                let end = if act == Do::Pull {
                    End::Pull
                } else {
                    End::Merge
                };
                self.ask_end(end, cx);
                return;
            }
            (Wait::Merge(id) | Wait::Step(id, _), Do::Object) => {
                self.works.mode = Mode::Object(id.clone());
                self.clear_input(window, cx);
                cx.notify();
                return;
            }
            (Wait::Merge(id) | Wait::Pull(id), Do::Pass) => self.take_pull(id, cx),
            (Wait::Pull(id), Do::Redo) => self.give_pull(id, cx),
            (Wait::Dropped(id), Do::Redo) => self.keep_dropped(id, cx),
            (Wait::Dropped(id), Do::Drop) => {
                self.open_run_at(&id.clone(), 0, window, cx);
                self.ask_end(End::Discard, cx);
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
            (Wait::Land(folder), Do::Merge) => self.land(folder, cx),
            (Wait::Land(folder), Do::Carry) => self.send_clash(folder, cx),
            (Wait::Land(folder), Do::Pass) => self.skip_land(folder),
            (Wait::Land(folder), Do::Resume) => return self.carry_on(folder, window, cx),
            (Wait::Land(folder), Do::Drop) => return self.ask_discard(folder, window, cx),
            (Wait::Undo(commit), Do::Undo | Do::Carry) => {
                self.undo_landed(commit, act == Do::Carry, cx);
            }
            (Wait::Undo(commit), Do::Recheck) => self.recheck_landed(commit, cx),
            (Wait::Undo(commit), Do::Pass) => self.leave_landed(commit),
            (Wait::Later(id), Do::Drop) => self.drop_later(id, cx),
            (Wait::Later(id), Do::Now) => self.press_later(id, window, cx),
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
            (Wait::Tidy(bot), Do::Carry | Do::Pass) => {
                self.answer_tidy(bot, act == Do::Carry, cx);
            }
            (Wait::Tip(key, _), Do::Edit) => return self.edit_tip(key, window, cx),
            (Wait::Tip(key, _), Do::Accept | Do::Drop) => self.settle_tip(key, act == Do::Accept),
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
            Wait::Merge(id) | Wait::Dropped(id) => self.open_run_at(id, 0, window, cx),
            Wait::Pull(id) => {
                let watch = self.all_runs().find(|r| r.id == *id);
                if let Some(watch) = watch.and_then(|r| r.watch.as_ref()) {
                    cx.open_url(&watch.url);
                }
            }
            Wait::Errand(id) => self.see_errand(*id, window, cx),
            Wait::Tidy(_) => {
                self.clear_input(window, cx);
                self.open_builds(cx);
            }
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
            Wait::Land(folder) => {
                if let Some(address) = self.land_at(folder).map(|l| l.address.clone()) {
                    self.show_session(&address, window, cx);
                }
            }
            Wait::Later(id) => {
                let folder = self.later(id).map(|t| t.spec.cwd.clone());
                if let Some((address, _)) = folder.and_then(|f| self.busy_in(&f)) {
                    self.show_session(&address, window, cx);
                }
            }
            Wait::Memory(..) | Wait::Tip(..) | Wait::Undo(_) => {}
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
        let all = self.all_requests();
        let list = self.requests();
        let picked = self.place_in(&list);
        let count = self.waits().len();
        let later = all.len() > count;
        let about = match count {
            0 if later => {
                "답할 것은 없습니다. 아래 작업은 차례가 되면 저절로 시작합니다.".to_owned()
            }
            0 => "지금은 없습니다. 세션이나 봇이 물으면 여기에 모입니다.".to_owned(),
            _ => format!("{count}개가 답을 기다립니다. 여기서 바로 답할 수 있습니다."),
        };
        let tabs = (!all.is_empty()).then(|| {
            let buttons = InboxTab::ALL.into_iter().map(|tab| {
                let n = match tab {
                    InboxTab::All => all.len(),
                    _ => all.iter().filter(|r| r.wait.bucket() == tab).count(),
                };
                let active = self.approvals.tab == tab;
                let urgent_badge = tab == InboxTab::Urgent && n > 0;
                div()
                    .id(SharedString::from(format!("inbox-tab-{}", tab.label())))
                    .debug_selector(move || format!("inbox-tab-{}", tab.label()))
                    .role(Role::Tab)
                    .aria_label(SharedString::from(format!("{} {n}개", tab.label())))
                    .aria_selected(active)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(11.0))
                    .py(px(5.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(if active { theme.line } else { theme.border }))
                    .when(active, |el| {
                        el.bg(color(theme.selection))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color(theme.text))
                    })
                    .when(!active, |el| el.text_color(muted))
                    .cursor_pointer()
                    .hover(|el| el.bg(color(theme.selection)).text_color(color(theme.text)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_inbox_tab(tab, window, cx);
                    }))
                    .child(tab.label())
                    .child(
                        div()
                            .px(px(5.0))
                            .rounded_full()
                            .text_size(px(11.5))
                            .when(urgent_badge, |el| {
                                el.bg(color(theme.attention))
                                    .text_color(color(theme.panel))
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .when(!urgent_badge, |el| el.text_color(muted))
                            .child(n.to_string()),
                    )
            });
            div()
                .mt(px(14.0))
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .children(buttons)
        });
        let field = list
            .get(picked)
            .is_some_and(|r| r.risk.is_some() || !r.questions.is_empty());
        let locked = !self.requests_read(cx);
        let rows: Vec<_> = list
            .iter()
            .enumerate()
            .map(|(at, r)| self.render_request(at, r, at == picked, locked, theme, cx))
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
                        .children(tabs)
                        .when(all.is_empty(), |el| {
                            let what = [
                                "세션이 명령을 실행하거나 파일을 고쳐도 되는지 물을 때",
                                "세션이 어느 쪽으로 할지 골라 달라고 할 때",
                                "봇이 다음 지시나 워크플로우를 제안할 때, 일을 끝내지 못했을 때",
                                "봇이 다음에도 쓸 것을 기억해도 되는지 물을 때",
                                "나눈 작업의 단계를 확인할 때",
                                "따로 만든 워크트리에서 끝낸 작업을 합칠 때",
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
                        .when(!all.is_empty() && list.is_empty(), |el| {
                            el.child(
                                card(theme)
                                    .mt(px(16.0))
                                    .px(px(18.0))
                                    .py(px(14.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_color(muted)
                                    .child(format!(
                                        "{} 항목이 없습니다.",
                                        self.approvals.tab.label()
                                    ))
                                    .child(
                                        div()
                                            .id("inbox-tab-reset")
                                            .role(Role::Button)
                                            .aria_label("전체 보기")
                                            .px(px(10.0))
                                            .py(px(4.0))
                                            .rounded(px(7.0))
                                            .border_1()
                                            .border_color(color(theme.border))
                                            .text_color(color(theme.text))
                                            .cursor_pointer()
                                            .hover(|el| el.bg(color(theme.selection)))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.set_inbox_tab(InboxTab::All, window, cx);
                                            }))
                                            .child("전체 보기"),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .id("inbox-rows")
                                .role(Role::List)
                                .aria_label("승인을 기다리는 것")
                                .track_scroll(&self.approvals.rows)
                                .mt(px(14.0))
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
        locked: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = color(theme.muted);
        let chooses = !request.questions.is_empty();
        let focus = match chooses {
            true => self.approvals.act.filter(|_| on),
            false => on.then(|| self.act_at(request)),
        };
        let main = request.yes();
        let ready = request
            .risk
            .as_ref()
            .is_none_or(|word| on && self.query.trim().eq_ignore_ascii_case(word));
        let kind_ink = match &request.wait {
            Wait::Undo(_) => theme.danger,
            Wait::Ask(..) if request.risk.is_some() || request.leak.is_some() => theme.danger,
            Wait::Step(..) if request.kind == "단계 실패" => theme.danger,
            Wait::Ask(..) | Wait::Step(..) => theme.attention,
            Wait::Pull(_) | Wait::Dropped(_) => theme.attention,
            Wait::Merge(_) | Wait::Land(_) => theme.message,
            Wait::Care(_) | Wait::Errand(_) => theme.attention,
            Wait::Memory(..) | Wait::Tip(..) | Wait::Tidy(_) => theme.muted,
            Wait::Offer(_) | Wait::Later(_) => theme.muted,
        };
        let acts = request.acts.iter().enumerate().map(|(j, (name, act))| {
            let (name, wait) = (*name, request.wait.clone());
            let look = match main == Some(j) {
                true => Look::Main,
                false => Look::Plain,
            };
            let cooling = locked && *act != Do::See;
            let dim = cooling
                || match act {
                    Do::Allow => !ready,
                    Do::Reply => !(on && self.choice_ready(&request.questions)),
                    _ => false,
                };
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
                .when(!cooling, |el| el.cursor_pointer())
                .opacity(if dim { 0.45 } else { 1.0 })
                .when(!cooling, |el| {
                    el.hover(|el| match look {
                        Look::Plain => el.bg(color(theme.selection)),
                        _ => el.opacity(0.88),
                    })
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.press_request(&wait, j, window, cx);
                }))
                .child(name)
        });
        let acts: Vec<_> = acts.collect();
        let land_diff = match &request.wait {
            Wait::Land(folder) => self
                .land_at(folder)
                .and_then(|land| land.diff.as_ref().map(|d| (folder.clone(), d))),
            _ => None,
        };
        let land_diff_view = land_diff.map(|(folder, bundle)| {
            let expanded = self.diff.expanded_lands.contains(&folder);
            let summary = bundle.summary_line();
            let toggle_folder = folder.clone();
            let toggle = div()
                .id(("ask-diff-toggle", at))
                .debug_selector(move || format!("ask-{at}-diff"))
                .role(Role::Button)
                .aria_label(SharedString::from(if expanded {
                    "코드 변경 접기"
                } else {
                    "코드 변경 보기"
                }))
                .flex()
                .items_center()
                .justify_between()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(color(theme.border))
                .bg(color(theme.background))
                .cursor_pointer()
                .hover(|el| el.bg(color(theme.selection)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_land_diff(toggle_folder.clone(), cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .child(icon(Icon::Branch, 13.0, theme.message))
                        .child(if expanded {
                            "변경 접기 ▴"
                        } else {
                            "변경 보기 ▾"
                        }),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(11.5))
                        .text_color(muted)
                        .child(summary),
                );
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(toggle)
                .when(expanded, |el| {
                    el.child(crate::diff::render_bundle(
                        &format!("inbox-diff-{at}"),
                        bundle,
                        &self.diff.collapsed,
                        240.0,
                        theme,
                        cx,
                    ))
                })
        });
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
            .when(kind_ink == theme.danger, |el| {
                el.border_color(color(theme.danger))
            })
            .on_click(cx.listener(move |this, _, window, cx| this.pick_request(at, window, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.0))
                    .child(match &request.bot {
                        Some(bot) => self.render_avatar(bot, 20.0, theme),
                        None => icon(request.shape, 15.0, theme.muted).into_any_element(),
                    })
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
                            .px(px(7.0))
                            .py(px(1.0))
                            .rounded(px(5.0))
                            .bg(color(kind_ink).opacity(0.12))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color(kind_ink))
                            .child(request.kind),
                    ),
            )
            .child(match chooses {
                true => {
                    let wait = Some((at, request.wait.clone()));
                    self.render_choice(&request.questions, on, wait, theme, cx)
                }
                false => div()
                    .text_size(px(14.0))
                    .line_height(px(21.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(request.title.clone())
                    .into_any_element(),
            })
            .when(!request.detail.trim().is_empty(), |el| {
                // 허락할 명령은 끝까지 보인다. 고르지 않은 카드만 줄이고 줄였다고 적는다.
                let whole = request.code && on;
                let cut = !whole && tall(&request.detail);
                el.child(
                    div()
                        .id(("ask-detail", at))
                        .when(!whole, |el| el.max_h(px(220.0)).overflow_y_scroll())
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(8.0))
                        .bg(color(theme.background))
                        .border_1()
                        .border_color(color(theme.border))
                        .when(request.code, |el| el.font_family(MONO).text_size(px(12.0)))
                        .child(request.detail.trim().to_owned()),
                )
                .when(cut, |el| {
                    el.child(
                        div()
                            .debug_selector(move || format!("ask-{at}-cut"))
                            .text_size(px(12.0))
                            .text_color(muted)
                            .child(match request.code {
                                true => "뒤가 더 있습니다. 이 카드를 고르면 모두 보입니다.",
                                false => "뒤가 더 있습니다. 상자를 내리면 보입니다.",
                            }),
                    )
                })
            })
            .children(land_diff_view)
            .when_some(request.leak.clone(), |el, leak| {
                let ink = color(theme.danger);
                let note = div().text_size(px(13.0)).text_color(ink).child(leak);
                el.child(note.debug_selector(move || format!("ask-{at}-leak")))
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
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .when(locked && on, |el| {
                        el.child(
                            div()
                                .mr_auto()
                                .text_size(px(11.5))
                                .text_color(muted)
                                .child("오클릭 방지를 위해 잠시 잠금…"),
                        )
                    })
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

/// 봇이 끝내지 못한 일에 할 수 있는 것. 승인 화면과 봇의 일 목록이 같은 순서와 말을 쓴다.
/// 파괴적/중단 동작은 왼쪽, 받아들이는 동작은 오른쪽 끝에 둔다.
pub(crate) fn errand_acts(open: bool) -> Vec<(&'static str, ErrandAct)> {
    let mut acts = vec![("그만두기", ErrandAct::Settle(Status::Dropped))];
    if open {
        acts.push(("세션 보기", ErrandAct::See));
    }
    acts.extend([
        ("결과만 다시 확인", ErrandAct::Recheck),
        ("처음부터 다시 시키기", ErrandAct::Settle(Status::Ready)),
        ("완료로 하기", ErrandAct::Settle(Status::Done)),
    ]);
    acts
}
