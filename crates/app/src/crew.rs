//! 사용자가 만든 봇. 맡은 세션의 답을 보고 다음 일을 정하거나, 직접 세션을 띄워 일한다.
//!
//! 전체에 묻는 탭은 `bot.rs`에 있다.

use std::{
    cell::Cell,
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use anyhow::{Context as _, Result};
use gpui::{
    AnyElement, Bounds, Context, FontWeight, PathPromptOptions, Pixels, Role, ScrollHandle,
    SharedString, Window, canvas, div, prelude::*, px,
};
use jihwi_core::{
    cron::{self, Cron},
    deed::Deed,
    errand::{Status, Task, schedule_mark},
    keeper::{self, Act, Handler, MAX_ORDERS, Order, Scene},
    plan::Assigned,
    qa,
    routing::{Duty, Need},
    run::{Proof, Run},
    session::{Grant, Line, State, outbound},
    soul, verify,
    workflow::{Bot, Fire, PER_DAY, valid_id},
    worktree,
};

use crate::{
    after::Care,
    alert::Alert,
    builds::{days_name, read_days, turn_days},
    command::{Bot as AskAll, Crew as OpenCrew, Dismiss, Open},
    crew_map::is_group,
    desk::Leaf,
    dialog::{Look, press_with},
    flow_edit::Act as Todo,
    flows::Gone,
    frame::{COLUMN, card},
    menu::Page,
    plan::{turn_effort, turn_model},
    settings::switch,
    theme::{Theme, color},
    view::{Detail, Jihwi, one_line},
    work::{Confirm, Mode},
};

pub type DecideTask =
    Arc<dyn Fn(&Assigned, PathBuf, &str, &AtomicBool) -> Result<Order> + Send + Sync>;

pub(crate) fn default_decide() -> DecideTask {
    Arc::new(keeper::decide)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Want {
    #[default]
    Work,
    Name,
    Soul,
    Role,
    Done,
    Check,
    Duty,
    When,
    /// 며칠 안 쓴 빌드 결과를 지울지
    Tidy,
}

/// 성격을 처음 적을 때 채워 두는 글
const SOUL_START: &str = "말투: \n중요하게 보는 것: \n하지 않는 것: ";
/// 봇 카드의 가장 좁은 폭
const CARD: f32 = 220.0;

/// 봇 화면에서 보고 있는 자리
#[derive(Debug, Default)]
pub(crate) struct Crew {
    /// 봇 수와 같으면 새 봇을 만드는 화면이다.
    at: usize,
    /// 봇 하나가 아니라 목록을 보고 있는지
    roster: bool,
    row: usize,
    want: Want,
    /// 적은 글을 저장하지 않았고 그 까닭이 `works.warning`에 있는지
    refused: bool,
    pub leaf: Leaf,
    /// 장부나 기억에서 고른 줄과 단추
    pub item: usize,
    pub act: usize,
    /// 활동에서 추려 보는 것
    pub part: Option<jihwi_core::deed::Part>,
    pub scroll: ScrollHandle,
    rows: ScrollHandle,
    /// 화면 안에 맞춘 고치는 칸의 높이. 높이가 바뀌면 다시 맞춘다.
    fitted: Rc<Cell<Pixels>>,
    /// 지우기를 묻는 중이면 끝난 뒤 이 화면으로 돌아온다.
    pub leaving: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Name,
    Avatar,
    Soul,
    Role,
    Done,
    Check,
    Group,
    Handle,
    Auto,
    Tidy,
    Duty,
    Folder,
    When,
    On,
    Model,
    Effort,
    Grant,
    Remove,
}

const ROWS: [Row; 18] = [
    Row::Name,
    Row::Avatar,
    Row::Soul,
    Row::Role,
    Row::Done,
    Row::Check,
    Row::Group,
    Row::Handle,
    Row::Auto,
    Row::Tidy,
    Row::Duty,
    Row::Folder,
    Row::When,
    Row::On,
    Row::Model,
    Row::Effort,
    Row::Grant,
    Row::Remove,
];

impl Want {
    /// 고치는 칸이 들어갈 줄
    fn row(self) -> Option<Row> {
        Some(match self {
            Self::Work => return None,
            Self::Name => Row::Name,
            Self::Soul => Row::Soul,
            Self::Role => Row::Role,
            Self::Done => Row::Done,
            Self::Check => Row::Check,
            Self::Duty => Row::Duty,
            Self::When => Row::When,
            Self::Tidy => Row::Tidy,
        })
    }
}

impl Row {
    /// 이 줄에서 시작하는 묶음의 이름
    fn head(self) -> Option<&'static str> {
        Some(match self {
            Self::Name => "누구인지",
            Self::Role => "하는 일",
            Self::Group => "세션 돌보기",
            Self::Tidy => "컴퓨터 돌보기",
            Self::Duty => "정해 둔 일",
            Self::Model => "직접 일할 때",
            _ => return None,
        })
    }
}

impl Jihwi {
    pub(crate) fn worker(&self, id: &str) -> Option<Bot> {
        let known = self.flows.bots.iter().find(|b| b.id == id).cloned();
        known.or_else(|| {
            let bots = self.flows.library().ok()?.bots().0;
            bots.into_iter().find(|b| b.id == id)
        })
    }

    pub(crate) fn keeper_of(&self, address: &str) -> Option<Bot> {
        let folder = self.folder_of(address);
        let id = self.works.settings.keeper_of(address, folder.as_deref())?;
        self.worker(id)
    }

    /// 세션들을 봇에게 맡긴다. 한 세션은 한 봇만 맡는다.
    pub(crate) fn set_keeper(
        &mut self,
        sessions: &[String],
        bot: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let mut settings = self.works.settings.clone();
        for group in settings.groups.values_mut() {
            group.sessions.retain(|a| !sessions.contains(a));
        }
        if let Some(bot) = bot {
            let group = settings.groups.entry(bot.to_owned()).or_default();
            group.sessions.extend(sessions.iter().cloned());
        }
        for address in sessions {
            self.drop_review(address);
        }
        self.keep(settings, cx);
    }

    pub(crate) fn turn_folder(&mut self, bot: &str, folder: &str, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        let had = settings
            .groups
            .get(bot)
            .is_some_and(|g| g.folders.contains(folder));
        for group in settings.groups.values_mut() {
            group.folders.remove(folder);
        }
        if !had {
            let group = settings.groups.entry(bot.to_owned()).or_default();
            group.folders.insert(folder.to_owned());
        }
        self.keep(settings, cx);
    }

    /// 봇이 직접 하는 세션이라고 적는다. `bot`이 비어 있으면 QA하는 세션이다.
    pub(crate) fn set_hand(&mut self, address: &str, bot: &str) {
        let mut settings = self.works.settings.clone();
        settings.hands.insert(address.to_owned(), bot.to_owned());
        self.store(settings);
    }

    /// 봇이 직접 한 답에서 기억할 것을 남긴다.
    pub(crate) fn hand_ended(&mut self, address: &str) {
        let Some(bot) = self.works.settings.hands.get(address) else {
            return;
        };
        let mut list = self.works.list.iter();
        let answer = list
            .find(|w| w.record.address == address)
            .and_then(|w| last_said(&w.record.lines));
        let (false, Some(answer)) = (bot.is_empty(), answer) else {
            return;
        };
        let source = self.node(address).map(|n| one_line(&n.label));
        let source = source.unwrap_or_else(|| address.to_owned());
        let kept = self.flows.library();
        match kept.and_then(|l| l.remember(bot, &answer, &source)) {
            Ok(found) if found.hidden > 0 => {
                self.works.warning = Some("비밀번호나 토큰처럼 보이는 기억을 남기지 않음".into());
            }
            Ok(_) => {}
            Err(e) => {
                self.works.warning = Some(Alert::failed(format!("봇의 기억을 남기지 못함. {e:#}")))
            }
        }
    }

    /// 사람이 말을 걸었으므로 봇이 저절로 시킨 횟수를 새로 센다.
    pub(crate) fn person_spoke(&mut self, address: &str) {
        if let Some(review) = self.reviews.get_mut(address) {
            review.orders = 0;
            review.handled = None;
        }
    }

    /// 세션이 답을 마쳤고 확인도 끝났다. 맡은 봇이 있으면 다음 일을 정하게 한다.
    pub(crate) fn look_after(&mut self, address: &str, cx: &mut Context<Self>) {
        let settings = &self.works.settings;
        // 봇이 띄운 세션까지 돌보면 봇끼리 끝없이 일을 만든다.
        if settings.hands.contains_key(address) {
            self.judge_errand(address, cx);
            return;
        }
        if self.works.seat_of(address).is_some() || self.halted(address) {
            return;
        }
        let (Some(bot), Some(cwd)) = (self.keeper_of(address), self.folder_of(address)) else {
            return;
        };
        let mut own = self.works.list.iter();
        let own = own.find(|w| w.record.address == address);
        if own.is_some_and(|w| w.record.state != State::Idle) {
            return;
        }
        let lines = own.map(|w| w.record.lines.clone());
        self.heard_from(&bot.id, address);
        let by = match self.assigned_to(&bot, Duty::T1Judge) {
            Ok(by) => by,
            Err(e) => {
                let why = format!("{e:#}");
                let review = self.reviews.entry(address.to_owned()).or_default();
                review.care = Care::Broken { bot: bot.name, why };
                cx.notify();
                return;
            }
        };
        let mut scene = Scene {
            task: self.task_of(address),
            checked: self.checked_facts(address),
            others: self.group_facts(&bot.id, address),
            ..Scene::default()
        };
        // 앞에 시작한 것이 끝나기 전에는 같은 세션의 일로 또 시작하지 않는다.
        let handlers = match self.handling(address) {
            Some(name) => {
                scene
                    .checked
                    .push(format!("앞에서 시작한 워크플로우: {name}"));
                Vec::new()
            }
            None => self.handlers_of(&bot),
        };
        let handled = self.reviews.get(address).and_then(|r| r.handled.clone());
        scene.checked.extend(handled);
        let memory = self.flows.memory(&bot.id);
        let stop = Arc::new(AtomicBool::new(false));
        let review = self.reviews.entry(address.to_owned()).or_default();
        review.care = Care::Thinking {
            bot: bot.name.clone(),
            stop: stop.clone(),
        };
        cx.notify();
        let (read, decide) = (self.works.read.clone(), self.works.decide.clone());
        let address = address.to_owned();
        cx.spawn(async move |this, cx| {
            let (wanted, asked, mine) = (address.clone(), bot.clone(), stop.clone());
            let order = cx
                .background_spawn(async move {
                    let lines = match lines {
                        Some(lines) => lines,
                        None => read(&wanted)?,
                    };
                    scene.answer = last_said(&lines).context("답을 읽지 못함")?;
                    let said = |line: &Line| match line {
                        Line::You(text) if *text != scene.task => Some(text.clone()),
                        _ => None,
                    };
                    scene.last = lines.iter().rev().find_map(said);
                    // 다른 저장소의 워크플로우를 돌리면 엉뚱한 코드를 고친다.
                    scene.handlers = handlers
                        .into_iter()
                        .filter(|h| worktree::same_project(&h.folder, &cwd))
                        .collect();
                    let prompt = keeper::prompt(&asked, &memory, &scene);
                    let order = decide(&by, cwd, &prompt, &stop)?.within(&scene.handlers);
                    Ok((order, scene.last))
                })
                .await;
            this.update(cx, |this, cx| {
                let care = this.reviews.get(&address).map(|r| &r.care);
                let now =
                    matches!(care, Some(Care::Thinking { stop, .. }) if Arc::ptr_eq(stop, &mine));
                if now {
                    // 터미널에서 한 말은 앱을 거치지 않으므로 기록에서 알아낸다.
                    let outside = !this.works.list.iter().any(|w| w.record.address == address);
                    let order = order.map(|(order, last)| {
                        if outside && let Some(review) = this.reviews.get_mut(&address) {
                            // 읽은 기록에 사람의 말이 없으면 새로 말한 것인지 알 수 없다.
                            let last = last.or_else(|| review.heard.clone()).unwrap_or_default();
                            if review.heard.as_ref().is_some_and(|heard| *heard != last) {
                                review.orders = 0;
                            }
                            review.heard = Some(last);
                        }
                        order
                    });
                    this.ordered(&address, &bot, order, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// 봇에 연결했고 켜져 있는 워크플로우
    fn handlers_of(&self, bot: &Bot) -> Vec<Handler> {
        let flows = self.flows.list.iter();
        flows
            .filter(|f| f.enabled && bot.workflows.contains(&f.id))
            .map(|f| Handler {
                id: f.id.clone(),
                name: f.name.clone(),
                about: f.about.clone(),
                input: f.input.clone(),
                folder: f.folder.clone(),
            })
            .collect()
    }

    /// 이 세션의 문제를 처리하는 중인 워크플로우와 그 상태
    pub(crate) fn handling(&self, address: &str) -> Option<String> {
        let mut queued = self.flows.queue.iter().map(|(_, fire)| fire);
        if let Some(fire) = queued.find(|f| f.back.as_deref() == Some(address)) {
            return Some(format!("{} 차례 기다림", self.flows.name(&fire.workflow)));
        }
        self.all_runs().find_map(|r| {
            let origin = r.origin.as_ref()?;
            let mine = origin.back.as_deref() == Some(address) && !origin.told;
            // 멈춘 것도 사람이 이어 할 수 있으므로 끝난 것이 아니다.
            let state = match r.halted {
                true => "멈춤",
                false if r.resting() => "PR을 지켜보는 중",
                false if r.done() => "합치기를 기다림",
                false => "진행 중",
            };
            mine.then(|| format!("{} #{} {state}", origin.name, origin.number))
        })
    }

    /// 봇에 워크플로우를 잇거나 끊는다.
    pub(crate) fn turn_handler(&mut self, bot: &str, flow: &str, cx: &mut Context<Self>) {
        let Some(mut bot) = self.worker(bot) else {
            return;
        };
        if !bot.workflows.remove(flow) {
            bot.workflows.insert(flow.to_owned());
        }
        let saved = self.flows.library().and_then(|l| l.save_bot(&bot));
        if let Err(e) = saved {
            self.works.warning = Some(Alert::failed(format!("봇을 저장하지 못함. {e:#}")));
        }
        self.reload_flows();
        cx.notify();
    }

    /// 봇이 시작한 워크플로우가 끝나면 이어받은 세션을 보게 한다.
    pub(crate) fn move_handler(&mut self, old: &str, new: &str) {
        for (id, fire) in &mut self.flows.queue {
            if fire.back.as_deref() != Some(old) {
                continue;
            }
            fire.back = Some(new.to_owned());
            if let (Some(row), Some(journal)) = (*id, &self.runs.journal) {
                // 새로 적은 뒤에 지워야 도중에 꺼져도 잃지 않는다.
                if let Ok(next) = journal.push_fire(fire) {
                    journal.drop_fire(row).ok();
                    *id = Some(next);
                }
            }
        }
        let mut moved = Vec::new();
        for run in self.runs.runs_mut() {
            let origin = run.origin.as_mut();
            if let Some(origin) = origin.filter(|o| o.back.as_deref() == Some(old)) {
                origin.back = Some(new.to_owned());
                moved.push(run.id.clone());
            }
        }
        for id in moved {
            self.save_run(&id);
        }
    }

    fn set_acted(&mut self, address: &str, on: bool) {
        let care = self.reviews.get_mut(address).map(|r| &mut r.care);
        if let Some(Care::Said { acted, .. }) = care {
            *acted = on;
        }
    }

    pub(crate) fn unlink_flow(&mut self, flow: &str) {
        let mut bots = self.flows.bots.clone();
        for bot in bots.iter_mut().filter(|b| b.workflows.contains(flow)) {
            bot.workflows.remove(flow);
            if let Err(e) = self.flows.library().and_then(|l| l.save_bot(bot)) {
                self.works.warning = Some(Alert::failed(format!("봇을 저장하지 못함. {e:#}")));
            }
        }
    }

    /// 봇이 시킨 워크플로우가 시작하지 못했다. 다시 누를 수 있게 하고 사람을 부른다.
    pub(crate) fn handler_failed(&mut self, address: &str, why: &str, cx: &mut Context<Self>) {
        // 그사이 봇이 다시 판단했으면 그 판단을 되돌리지 않는다.
        let care = self.reviews.get(address).map(|r| &r.care);
        if !matches!(care, Some(Care::Said { order, .. }) if order.act == Act::Flow) {
            return;
        }
        self.set_acted(address, false);
        self.call_person(address, format!("워크플로우를 시작하지 못함. {why}"), cx);
    }

    /// 봇이 시작한 워크플로우가 끝났다. 결과를 적고, `again`이면 봇이 그 세션을 다시 보게 한다.
    pub(crate) fn handled(&mut self, run: &Run, how: &str, again: bool, cx: &mut Context<Self>) {
        const MOST: usize = 2_000;
        let Some(origin) = &run.origin else {
            return;
        };
        let Some(address) = &origin.back else {
            return;
        };
        let title = format!("워크플로우 '{} #{}': {how}", origin.name, origin.number);
        let last = run.parts.iter().rev().find(|p| !p.result.is_empty());
        let result = last.map(|p| jihwi_core::run::clip(&p.result, MOST));
        self.note(address, &title);
        let review = self.reviews.entry(address.clone()).or_default();
        review.handled = Some(match result {
            Some(result) => format!("{title}\n그 워크플로우의 마지막 답: {result}"),
            None => title,
        });
        if again {
            self.look_after(address, cx);
        }
    }

    pub(crate) fn assigned_to(&self, bot: &Bot, duty: Duty) -> Result<Assigned> {
        let choice = match (bot.provider, &bot.model) {
            (Some(provider), Some(model)) => {
                let mut choice = self
                    .usable_models()
                    .into_iter()
                    .find(|m| m.provider == provider && m.model == *model)
                    .with_context(|| format!("{model} 모델을 지금 쓸 수 없음"))?;
                let effort = bot.effort.clone();
                let usual = choice.efforts.get(choice.default_effort()).cloned();
                choice.efforts = effort.or(usual).into_iter().collect();
                choice
            }
            _ => self
                .choose_by_rule(&Need::from(duty))
                .context("맡길 수 있는 모델이 없음")?,
        };
        Ok(Assigned {
            provider: choice.provider,
            effort: choice.efforts.first().cloned(),
            model: choice.model,
            reason: String::new(),
        })
    }

    /// 세션의 말이 아니라 앱이 직접 확인한 것
    pub(crate) fn checked_facts(&self, address: &str) -> Vec<String> {
        let mut facts = Vec::new();
        if let Some(fact) = self.check_fact(address) {
            facts.push(fact);
        }
        if let Some((label, _)) = self.review_label(address) {
            facts.push(label);
        }
        facts
    }

    fn group_facts(&self, bot: &str, but: &str) -> Vec<String> {
        const MOST: usize = 20;
        let nodes = self.layout.nodes.iter().map(|p| &p.node);
        nodes
            .filter(|n| n.address != but && !is_group(n))
            .filter(|n| {
                let folder = n.cwd.as_deref().map(Path::new);
                self.works.settings.keeper_of(&n.address, folder) == Some(bot)
            })
            .take(MOST)
            .map(|n| format!("{}: {}", one_line(&n.label), self.progress_label(n)))
            .collect()
    }

    fn ordered(&mut self, address: &str, bot: &Bot, order: Result<Order>, cx: &mut Context<Self>) {
        let task = self.node(address).map(|n| one_line(&n.label));
        let task = task.unwrap_or_else(|| address.to_owned());
        let order = match order {
            Ok(order) => order,
            Err(e) => {
                let why = format!("{e:#}");
                self.deed(&bot.id, Deed::Failed, address, &task, &why);
                let review = self.reviews.entry(address.to_owned()).or_default();
                review.care = Care::Broken {
                    bot: bot.name.clone(),
                    why,
                };
                self.call_person(address, format!("{}이 판단하지 못함", bot.name), cx);
                return;
            }
        };
        let said = format!("{}: {}\n{}", bot.name, act_name(order.act), order.why);
        let detail = match order.text.trim() {
            "" => said.clone(),
            text => format!("{said}\n\n{text}"),
        };
        let proof = Proof::now(&task, "", "봇의 판단", order.act != Act::Person, detail);
        if let Err(e) = self.runs.prove(&proof) {
            self.works.warning = Some(Alert::failed(format!("확인 기록을 남기지 못함. {e:#}")));
        }
        self.note(address, &said);
        let auto = self.works.settings.groups.get(&bot.id);
        let auto = auto.is_some_and(|g| g.auto);
        let mut own = self.works.list.iter();
        let own = own.any(|w| w.record.address == address);
        let review = self.reviews.entry(address.to_owned()).or_default();
        let room = review.orders < MAX_ORDERS;
        // 워크플로우는 세션에 보내는 것이 아니라 밖에서 띄운 세션의 문제도 처리한다.
        let own = own || order.act == Act::Flow;
        let free = auto && own && room && !self.works.settings.hold;
        review.care = Care::Said {
            bot: bot.id.clone(),
            order: order.clone(),
            acted: free || order.act == Act::Done,
        };
        let decided = match order.act {
            Act::Done => Some(Deed::Closed),
            Act::Person => Some(Deed::Asked),
            _ if !free => Some(Deed::Offered),
            // 실제로 하면서 적는다.
            _ => None,
        };
        if let Some(deed) = decided {
            self.deed(&bot.id, deed, address, &task, &said_of(&order));
        }
        match order.act {
            Act::Done => {}
            Act::Person => {
                self.call_person(address, format!("{}이 물음: {}", bot.name, order.text), cx);
            }
            Act::Tell | Act::Job | Act::Flow if free => {
                let review = self.reviews.entry(address.to_owned()).or_default();
                review.orders += 1;
                self.carry_out(address, cx);
            }
            Act::Tell | Act::Job | Act::Flow => {
                let why = match auto && own && !room {
                    true => format!("{}이 {MAX_ORDERS}번 시켜서 멈춤", bot.name),
                    false => format!("{}의 제안이 있음", bot.name),
                };
                self.call_person(address, why, cx);
            }
        }
        cx.notify();
    }

    /// 봇이 정한 것을 한다. 밖에서 띄운 세션에는 보낼 수 없으므로 `false`를 돌려준다.
    pub(crate) fn carry_out(&mut self, address: &str, cx: &mut Context<Self>) -> bool {
        let care = self.reviews.get(address).map(|r| &r.care);
        let Some(Care::Said { bot, order, .. }) = care else {
            return true;
        };
        let (order, Some(bot)) = (order.clone(), self.worker(bot)) else {
            self.works.warning = Some("맡은 봇이 지워짐".into());
            return true;
        };
        let mut own = self.works.list.iter();
        let own = own.find(|w| w.record.address == address);
        let own = own.map(|w| (w.key, w.record.spec.grant));
        let done: Result<()> = match (order.act, own) {
            (Act::Job, _) if self.runs.journal.is_none() => {
                Err(anyhow::anyhow!("장부를 열지 못함"))
            }
            (Act::Flow, _) => self.start_handler(address, &bot, &order, cx),
            (Act::Tell, None) => return false,
            (Act::Tell, Some(_)) => {
                self.send_back(address, &format!("{}이 시킴", bot.name), &order.text, cx);
                let about = self.session_name(address);
                self.deed(&bot.id, Deed::Ordered, address, &about, &said_of(&order));
                Ok(())
            }
            (Act::Job, own) => {
                let cwd = self.folder_of(address).unwrap_or_default();
                // 밖에서 띄운 세션의 권한은 알 수 없으므로 가장 좁게 준다.
                let grant = own.map_or(Grant::Ask, |(_, grant)| grant.least(bot.grant));
                let answer = self.record(address).and_then(|r| last_said(&r.lines));
                let mut hash = DefaultHasher::new();
                (answer, &order.text).hash(&mut hash);
                let task = Task {
                    // 같은 답을 보고 정한 같은 일은 한 번만 한다.
                    key: format!("care:{address}:{:x}", hash.finish()),
                    bot: bot.id.clone(),
                    goal: order.text.clone(),
                    done_when: String::new(),
                    folder: cwd,
                    grant,
                    back: own.map(|_| address.to_owned()),
                };
                let id = self.add_errand(&task);
                if self.works.settings.hold {
                    self.errands.pressed.extend(id);
                }
                self.start_errands(jiff::Timestamp::now().as_second(), cx);
                Ok(())
            }
            (Act::Done | Act::Person, _) => Ok(()),
        };
        match done {
            Ok(()) if order.act == Act::Flow => {}
            Ok(()) => self.set_acted(address, true),
            Err(e) => {
                self.set_acted(address, false);
                self.call_person(
                    address,
                    format!("{}의 일을 시작하지 못함. {e:#}", bot.name),
                    cx,
                );
            }
        }
        cx.notify();
        true
    }

    fn start_handler(
        &mut self,
        address: &str,
        bot: &Bot,
        order: &Order,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if let Some(name) = self.handling(address) {
            anyhow::bail!("앞에서 시작한 워크플로우가 끝나지 않음: {name}");
        }
        // 봇이 판단하는 사이나 제안을 둔 사이에 사람이 연결을 끊었을 수 있다.
        anyhow::ensure!(
            bot.workflows.contains(&order.flow),
            "이 봇에 연결한 워크플로우가 아님"
        );
        let label = self.node(address).map(|n| one_line(&n.label));
        let folder = self.folder_of(address).unwrap_or_default();
        self.enqueue(Fire {
            workflow: order.flow.clone(),
            trigger: bot.name.clone(),
            input: format!(
                "{}\n\n찾은 세션: {}\n세션의 폴더: {}\n봇의 근거: {}",
                order.text.trim(),
                label.unwrap_or_else(|| address.to_owned()),
                folder.display(),
                order.why
            ),
            // 세션의 답에는 밖에서 읽은 글이 섞일 수 있다.
            external: true,
            back: Some(address.to_owned()),
            // 멈춰 둔 동안 봇은 스스로 하지 않으므로 사람이 누른 것이다.
            pressed: self.works.settings.hold,
            ..Fire::default()
        })?;
        let name = self.flows.name(&order.flow).to_owned();
        self.deed(&bot.id, Deed::Launched, address, &name, &said_of(order));
        // 바로 시작하지 못하면 `handler_failed`가 되돌리므로 먼저 적는다.
        self.set_acted(address, true);
        self.start_flows(cx);
        Ok(())
    }

    /// 맡은 봇이 어디까지 봤는지
    pub(crate) fn care_label(&self, address: &str) -> Option<String> {
        if let Some(label) = self.errand_label(address) {
            return Some(label);
        }
        Some(match &self.reviews.get(address)?.care {
            Care::Rest => return None,
            Care::Thinking { bot, .. } => format!("{bot}이 보는 중"),
            Care::Said {
                order, acted: true, ..
            } if order.act == Act::Flow => match self.handling(address) {
                Some(name) => name,
                None => act_name(order.act).to_owned(),
            },
            Care::Said {
                order, acted: true, ..
            } => act_name(order.act).to_owned(),
            Care::Said { order, .. } => match order.act {
                Act::Tell => "다음 지시를 제안함".into(),
                Act::Job => "새 세션을 제안함".into(),
                Act::Flow => format!("워크플로우를 제안함: {}", self.flows.name(&order.flow)),
                act => act_name(act).to_owned(),
            },
            Care::Broken { bot, .. } => format!("{bot}이 판단하지 못함"),
        })
    }

    /// 사람이 눌러야 하는 봇의 제안이나 물음이 있는지
    pub(crate) fn care_waits(&self, address: &str) -> bool {
        let care = self.reviews.get(address).map(|r| &r.care);
        matches!(care, Some(Care::Said { acted: false, .. })) || self.errand_waits(address)
    }

    pub(crate) fn render_care(
        &self,
        address: &str,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let muted = color(theme.muted);
        let hand = self.works.settings.hands.get(address);
        if let Some(id) = hand {
            let who = match id.as_str() {
                "" => "QA하는 세션".to_owned(),
                id => self
                    .worker(id)
                    .map_or_else(|| "지워진 봇".into(), |b| format!("{}이 직접 함", b.name)),
            };
            return Some(
                div()
                    .mt(px(6.0))
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .flex()
                    .gap(px(8.0))
                    .child(div().text_color(muted).child(who))
                    .children(self.errand_label(address).map(|label| {
                        let waits = self.errand_waits(address);
                        div()
                            .text_color(color(if waits { theme.attention } else { theme.muted }))
                            .child(label)
                    }))
                    .when(!id.is_empty(), |el| {
                        let id = id.clone();
                        el.child(
                            div()
                                .id("care-book")
                                .debug_selector(|| "care-book".into())
                                .role(Role::Button)
                                .aria_label("장부 보기")
                                .cursor_pointer()
                                .text_color(color(theme.accent))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_bot_page(&id, Leaf::Errands, window, cx);
                                }))
                                .child("장부 보기"),
                        )
                    })
                    .into_any_element(),
            );
        }
        let bot = self.keeper_of(address)?;
        let label = self.care_label(address);
        let waits = self.care_waits(address);
        let care = self.reviews.get(address).map(|r| &r.care);
        let detail = match care {
            Some(Care::Said { order, .. }) if order.text.trim().is_empty() => {
                Some(order.why.clone())
            }
            Some(Care::Said { order, .. }) => Some(format!("{}\n\n{}", order.why, order.text)),
            Some(Care::Broken { why, .. }) => Some(why.clone()),
            _ => None,
        };
        let press = match care {
            Some(Care::Said { order, .. }) if waits => match order.act {
                Act::Tell => Some("이대로 시키기"),
                Act::Job => Some("새 세션 띄우기"),
                Act::Flow => Some("워크플로우 시작"),
                _ => None,
            },
            _ => None,
        };
        let target = address.to_owned();
        Some(
            div()
                .mt(px(6.0))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(div().flex_none().text_color(muted).child("봇"))
                        .child(div().truncate().child(bot.name))
                        .child(
                            div()
                                .flex_none()
                                .text_color(color(if waits {
                                    theme.attention
                                } else {
                                    theme.muted
                                }))
                                .child(label.unwrap_or_else(|| "답을 마치면 봄".into())),
                        )
                        .children(press.map(|name| {
                            div()
                                .id("care-do")
                                .debug_selector(|| "care-do".into())
                                .role(Role::Button)
                                .aria_label(name)
                                .flex_none()
                                .cursor_pointer()
                                .text_color(color(theme.accent))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.accept_order(&target, window, cx);
                                }))
                                .child(name)
                        })),
                )
                .children(detail.map(|text| {
                    div()
                        .id("care-detail")
                        .mt(px(4.0))
                        .p(px(8.0))
                        .max_h(px(150.0))
                        .overflow_y_scroll()
                        .rounded(px(6.0))
                        .bg(color(theme.background))
                        .child(text)
                }))
                .into_any_element(),
        )
    }

    pub(crate) fn accept_order(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.person_spoke(address);
        if self.carry_out(address, cx) {
            return;
        }
        // 이어받을지 사람이 확인한 뒤에 보내도록 글만 적어 둔다.
        let care = self.reviews.get(address).map(|r| &r.care);
        if let Some(Care::Said { order, .. }) = care {
            let text = order.text.clone();
            self.type_text(&text, window, cx);
        }
    }

    // 봇 화면

    pub(crate) fn can_open_crew(&self) -> bool {
        (self.browsing() || self.on_page()) && self.flows.library().is_ok()
    }

    /// 봇 목록이나 새 봇을 고르는 화면인지
    pub(crate) fn in_roster(&self) -> bool {
        self.in_crew() && self.shown_bot().is_none()
    }

    pub(crate) fn in_crew(&self) -> bool {
        matches!(self.works.mode, Mode::Crew)
    }

    pub(crate) fn open_crew(&mut self, _: &OpenCrew, window: &mut Window, cx: &mut Context<Self>) {
        // 봇 이름이나 역할을 적던 중이면 먼저 저장한다.
        if !self.can_open_crew() || self.in_crew() && !self.keep_field(window, cx) {
            return;
        }
        if !self.in_crew() && !self.leave_page(window, cx) {
            return;
        }
        if self.in_crew() {
            self.works.mode = Mode::Browse;
        } else {
            self.palette = None;
            self.detail = Detail::Closed;
            self.reload_flows();
            self.works.mode = Mode::Crew;
            // 봇이 없으면 빈 목록 대신 만드는 화면을 연다.
            self.crew = Crew {
                roster: !self.flows.bots.is_empty(),
                ..Crew::default()
            };
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    /// 이 봇의 화면을 연다.
    pub(crate) fn open_bot_page(
        &mut self,
        bot: &str,
        leaf: Leaf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_crew(&OpenCrew, window, cx);
        if let Some(at) = self.flows.bots.iter().position(|b| b.id == bot)
            && self.in_crew()
        {
            self.show_crew(at, window, cx);
            self.open_desk(leaf, window, cx);
        }
    }

    pub(crate) fn crew_folder(&self) -> Option<String> {
        let folder = self.shown_bot()?.folder.as_ref()?;
        Some(folder.to_string_lossy().into_owned())
    }

    pub(crate) fn set_place(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.change_bot(|bot| bot.folder = Some(folder));
        cx.notify();
    }

    pub(crate) fn find_place(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.crew_bot() else {
            return;
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("봇이 일할 폴더 선택".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    // 고르는 사이에 다른 봇으로 옮겼으면 그 봇을 바꾸지 않는다.
                    if this.crew_bot().as_ref() == Some(&id) {
                        this.set_place(path, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    pub(crate) fn delete_in_crew(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.crew.roster {
            self.crew.at = self.crew.row;
            self.crew.roster = false;
            self.ask_remove_bot(window, cx);
            return;
        }
        match self.crew.leaf {
            Leaf::Setup => self.ask_remove_bot(window, cx),
            _ => self.delete_desk(window, cx),
        }
    }

    fn shown_bot(&self) -> Option<&Bot> {
        self.flows
            .bots
            .get(self.crew.at)
            .filter(|_| !self.crew.roster)
    }

    pub(crate) fn crew_bot(&self) -> Option<String> {
        self.shown_bot().map(|b| b.id.clone())
    }

    /// `tab`. 봇 하나를 볼 때는 다음 쪽으로, 목록에서는 전체에 묻는 화면으로 간다.
    pub(crate) fn turn_crew(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown_bot().is_none() {
            self.open_bot(&AskAll, window, cx);
            return;
        }
        let next = match self.crew.leaf {
            Leaf::Errands => Leaf::Memory,
            Leaf::Memory => Leaf::Activity,
            Leaf::Activity => Leaf::Setup,
            Leaf::Setup => Leaf::Errands,
        };
        self.open_desk(next, window, cx);
    }

    /// 봇 목록으로 돌아간다. 전체에 묻는 화면에서도 쓴다.
    pub(crate) fn show_roster(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.in_crew() {
            self.open_crew(&OpenCrew, window, cx);
            return;
        }
        if !self.keep_field(window, cx) {
            return;
        }
        self.crew = Crew {
            row: self.crew.at,
            roster: !self.flows.bots.is_empty(),
            ..Crew::default()
        };
        self.clear_input(window, cx);
        cx.notify();
    }

    /// 봇이 지금 무엇을 하는지와 사람을 기다리는지
    pub(crate) fn bot_state(&self, id: &str) -> (String, bool) {
        let waits = self.waits_of(id);
        if waits > 0 {
            return (format!("승인할 것 {waits}개"), true);
        }
        let mine = || self.errands.list.iter().filter(|e| e.bot == id);
        let count = |status| mine().filter(|e| e.status == status).count();
        let state = match (count(Status::Running), count(Status::Ready)) {
            (0, 0) => "쉬는 중".into(),
            (0, ready) => format!("기다리는 일 {ready}개"),
            (doing, _) => format!("일하는 중 {doing}개"),
        };
        (state, false)
    }

    pub(crate) fn new_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_crew(self.flows.bots.len(), window, cx);
    }

    fn show_crew(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keep_field(window, cx) {
            return;
        }
        self.crew = Crew {
            at,
            ..Crew::default()
        };
        self.reset_desk_act();
        self.clear_input(window, cx);
        cx.notify();
    }

    /// 이름이나 역할을 적던 중이면 그것만 그만둔다.
    pub(crate) fn leave_crew_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.in_crew() {
            return false;
        }
        match self.crew.want {
            // 고르는 화면에서 나가면 닫고, 봇 하나에서 나가면 목록으로 간다.
            Want::Work if self.crew.roster || self.flows.bots.is_empty() => return false,
            Want::Work if !self.query.is_empty() => return false,
            Want::Work => {
                self.show_roster(window, cx);
                return true;
            }
            _ => {
                self.crew.want = Want::Work;
                if std::mem::take(&mut self.crew.refused) {
                    self.works.warning = None;
                }
            }
        }
        self.clear_input(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn step_crew(&mut self, down: isize, right: isize, cx: &mut Context<Self>) {
        // 적는 동안 다른 줄로 옮겨 가지 않는다.
        if self.crew_editing() {
            return;
        }
        let at = if self.crew.roster {
            let last = self.flows.bots.len().saturating_sub(1);
            let (row, wide) = (self.crew.row, self.roster_columns());
            let to = match (down, right) {
                (1.., _) if row / wide < last / wide => (row + wide).min(last),
                (..0, _) if row >= wide => row - wide,
                (0, _) => row.saturating_add_signed(right).min(last),
                _ => row,
            };
            self.crew.row = to;
            to
        } else if self.shown_bot().is_some() && self.crew.leaf != Leaf::Setup {
            self.step_desk(down, right)
        } else {
            let count = match self.shown_bot() {
                Some(_) => ROWS.len(),
                None => keeper::templates().len(),
            };
            self.crew.row = self.crew.row.saturating_add_signed(down).min(count - 1);
            if right != 0 && self.shown_bot().is_some() {
                self.turn_row(ROWS[self.crew.row], right, cx);
            }
            self.crew.row
        };
        follow(&self.crew.scroll, &self.crew.rows, at);
        cx.notify();
    }

    fn change_bot(&mut self, edit: impl FnOnce(&mut Bot)) {
        let Some(mut bot) = self.shown_bot().cloned() else {
            return;
        };
        edit(&mut bot);
        let saved = self.flows.library().and_then(|l| l.save_bot(&bot));
        if let Err(e) = saved {
            self.works.warning = Some(Alert::failed(format!("봇을 저장하지 못함. {e:#}")));
        }
        self.reload_flows();
    }

    fn turn_row(&mut self, row: Row, by: isize, cx: &mut Context<Self>) {
        let models = self.usable_models();
        let Some(bot) = self.shown_bot().cloned() else {
            return;
        };
        let now = bot
            .provider
            .zip(bot.model.clone())
            .map(|(provider, model)| Assigned {
                provider,
                model,
                effort: bot.effort.clone(),
                reason: String::new(),
            });
        let set = |bot: &mut Bot, now: Option<Assigned>| {
            bot.provider = now.as_ref().map(|n| n.provider);
            bot.effort = now.as_ref().and_then(|n| n.effort.clone());
            bot.model = now.map(|n| n.model);
        };
        match row {
            Row::Model => {
                let at = now.as_ref().and_then(|n| {
                    let mut all = models.iter();
                    all.position(|m| m.provider == n.provider && m.model == n.model)
                });
                // 끝을 지나면 다시 자동으로 돌아간다.
                let next = match (at, by) {
                    (None, 1..) => turn_model(None, &models, 1),
                    (None, _) => models.last().and_then(|_| {
                        let first = turn_model(None, &models, 1);
                        turn_model(first.as_ref(), &models, -1)
                    }),
                    (Some(at), 1..) if at + 1 == models.len() => None,
                    (Some(0), ..=0) => None,
                    _ => turn_model(now.as_ref(), &models, by),
                };
                self.change_bot(|bot| set(bot, next));
            }
            Row::Effort => {
                let Some(mut now) = now else {
                    self.works.warning = Some("모델을 정해야 effort를 바꿀 수 있음".into());
                    return;
                };
                turn_effort(&mut now, &models);
                self.change_bot(|bot| set(bot, Some(now)));
            }
            Row::Grant => {
                let count = Grant::ALL.len() as isize;
                let at = Grant::ALL.iter().position(|g| *g == bot.grant);
                let next = (at.unwrap_or(0) as isize + by).rem_euclid(count);
                self.change_bot(|bot| bot.grant = Grant::ALL[next as usize]);
            }
            Row::Auto => {
                let mut settings = self.works.settings.clone();
                let group = settings.groups.entry(bot.id).or_default();
                group.auto = !group.auto;
                self.keep(settings, cx);
            }
            Row::Tidy => {
                let days = self.tidy_days(&bot.id);
                self.set_tidy(&bot.id, turn_days(days, by), cx);
            }
            Row::On => {
                let missing = match &bot {
                    _ if bot.on => None,
                    b if b.duty.trim().is_empty() => Some("매번 할 일"),
                    b if b.folder.is_none() => Some("일할 폴더"),
                    b if b.cron.is_none() => Some("시작할 때"),
                    _ => None,
                };
                if let Some(missing) = missing {
                    self.works.warning = Some(format!("{missing}을(를) 먼저 정하세요").into());
                    return;
                }
                self.works.warning = None;
                // 꺼 둔 동안 지난 것을 한꺼번에 시작하지 않는다.
                if let Some(journal) = &self.runs.journal {
                    let now = jiff::Timestamp::now().as_second();
                    journal.set_mark(&schedule_mark(&bot.id), now).ok();
                }
                self.change_bot(|bot| bot.on = !bot.on);
            }
            _ => {}
        }
    }

    pub(crate) fn submit_crew(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.crew.roster {
            self.show_crew(self.crew.row, window, cx);
            return;
        }
        let Some(bot) = self.shown_bot().cloned() else {
            self.make_bot(self.crew.row, window, cx);
            return;
        };
        if self.crew.leaf == Leaf::Activity || self.crew.leaf != Leaf::Setup && text.is_empty() {
            self.press_desk(window, cx);
            return;
        }
        if self.crew.leaf == Leaf::Memory {
            self.teach_bot(text, window, cx);
            return;
        }
        if self.crew.want == Want::Work {
            if text.is_empty() {
                self.press_row(ROWS[self.crew.row], window, cx);
            } else {
                self.bot_next = Some(bot.id);
                self.draft(text.to_owned(), window, cx);
            }
            return;
        }
        self.save_field(text, window, cx);
    }

    /// 줄 안에서 이름이나 역할을 고치는 중인지
    pub(crate) fn crew_editing(&self) -> bool {
        self.in_crew() && self.crew.want != Want::Work
    }

    /// 고치던 글을 저장하지 않은 까닭. 다른 알림은 맨 아랫줄에 둔다.
    pub(crate) fn field_warning(&self) -> Option<Alert> {
        let refused = self.crew_editing() && self.crew.refused;
        self.works.warning.clone().filter(|_| refused)
    }

    pub(crate) fn crew_takes_lines(&self) -> bool {
        self.in_crew()
            && matches!(
                self.crew.want,
                Want::Soul | Want::Role | Want::Done | Want::Duty
            )
    }

    /// 다른 곳을 누르면 적던 것을 저장한다. 저장할 수 없는 글이면 `false`
    pub(crate) fn keep_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.crew_editing() || self.shown_bot().is_none() {
            return true;
        }
        let text = self.input.read(cx).text().trim().to_owned();
        self.save_field(&text, window, cx)
    }

    fn save_field(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(bot) = self.shown_bot().cloned() else {
            return true;
        };
        if self.crew.want == Want::Work {
            return true;
        }
        self.works.warning = None;
        self.crew.refused = false;
        self.crew.fitted.set(px(0.0));
        match self.crew.want {
            Want::Work => {}
            Want::Name if text.is_empty() => {
                self.works.warning = Some("이름을 적으세요".into());
                cx.notify();
                self.crew.refused = true;
                return false;
            }
            Want::Name => self.change_bot(|bot| bot.name = one_line(text)),
            Want::Soul => {
                // 예시를 그대로 두었으면 적지 않은 것으로 본다.
                let text = if text == SOUL_START.trim() { "" } else { text };
                let saved = self
                    .flows
                    .library()
                    .and_then(|l| l.save_soul(&bot.id, text));
                if let Err(e) = saved {
                    self.works.warning = Some(Alert::failed(format!("{e:#}")));
                    cx.notify();
                    self.crew.refused = true;
                    return false;
                }
                self.reload_flows();
            }
            Want::Role => self.change_bot(|bot| bot.role = text.to_owned()),
            Want::Done => self.change_bot(|bot| bot.done_when = text.to_owned()),
            Want::Check => {
                if let Some(word) = outbound(text) {
                    self.works.warning = Some(
                        format!("일이 끝날 때마다 묻지 않고 실행하므로 ‘{word}’ 낱말이 든 명령은 저장하지 않음")
                            .into(),
                    );
                    cx.notify();
                    self.crew.refused = true;
                    return false;
                }
                self.change_bot(|bot| bot.check = text.to_owned());
            }
            Want::Duty => self.change_bot(|bot| {
                bot.duty = text.to_owned();
                bot.on &= !text.is_empty();
            }),
            Want::Tidy => {
                let Some(days) = read_days(text) else {
                    self.works.warning = Some("1에서 365까지 숫자로 적으세요".into());
                    cx.notify();
                    self.crew.refused = true;
                    return false;
                };
                if days != self.tidy_days(&bot.id) {
                    self.set_tidy(&bot.id, days, cx);
                }
            }
            Want::When if text.is_empty() => self.change_bot(|bot| {
                bot.cron = None;
                bot.on = false;
            }),
            Want::When => {
                let Some(cron) = cron::from_words(text) else {
                    self.works.warning = Some("매일 9:00, 매주 월 9:00처럼 적으세요".into());
                    cx.notify();
                    self.crew.refused = true;
                    return false;
                };
                if let Some(journal) = &self.runs.journal {
                    let now = jiff::Timestamp::now().as_second();
                    journal.set_mark(&schedule_mark(&bot.id), now).ok();
                }
                self.change_bot(|bot| bot.cron = Some(cron));
            }
        }
        self.crew.want = Want::Work;
        self.clear_input(window, cx);
        cx.notify();
        true
    }

    fn make_bot(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((mut bot, _)) = keeper::templates().into_iter().nth(at) else {
            return;
        };
        let taken =
            |text: &str, of: fn(&Bot) -> &str| self.flows.bots.iter().any(|b| of(b) == text);
        // 이름을 바꾼 봇도 ID는 남는다. 따로 세야 첫 봇의 이름에 2가 붙지 않는다.
        let free = |first: &str, gap: &str, of: fn(&Bot) -> &str| {
            let rest = (2..).map(|n| format!("{first}{gap}{n}"));
            let mut all = std::iter::once(first.to_owned()).chain(rest);
            all.find(|t| !taken(t, of)).unwrap_or_default()
        };
        let (id, name) = (
            free(&bot.id, "-", |b| &b.id),
            free(&bot.name, " ", |b| &b.name),
        );
        (bot.id, bot.name) = (id, name);
        debug_assert!(valid_id(&bot.id));
        let blank = bot.role.is_empty();
        let made = self.flows.library().and_then(|l| {
            l.save_bot(&bot)?;
            l.save_soul(&bot.id, &bot.soul)
        });
        if let Err(e) = made {
            self.works.warning = Some(Alert::failed(format!("봇을 만들지 못함. {e:#}")));
            cx.notify();
            return;
        }
        self.reload_flows();
        let at = self.flows.bots.iter().position(|b| b.id == bot.id);
        self.show_crew(at.unwrap_or(0), window, cx);
        // 만든 다음에는 이름과 맡을 것을 정해야 한다.
        self.crew.leaf = Leaf::Setup;
        if blank {
            self.press_row(Row::Name, window, cx);
        }
    }

    fn press_row(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keep_field(window, cx) {
            return;
        }
        let Some(bot) = self.shown_bot().cloned() else {
            return;
        };
        self.crew.row = ROWS.iter().position(|r| *r == row).unwrap_or(0);
        self.crew.want = Want::Work;
        self.crew.fitted.set(px(0.0));
        match row {
            Row::Name => {
                self.crew.want = Want::Name;
                self.type_text(&bot.name, window, cx);
            }
            Row::Avatar => self.find_avatar(cx),
            Row::Soul => {
                self.crew.want = Want::Soul;
                let soul = match bot.soul.as_str() {
                    "" => SOUL_START,
                    soul => soul,
                };
                self.type_text(soul, window, cx);
            }
            Row::Role => {
                self.crew.want = Want::Role;
                self.type_text(&bot.role, window, cx);
            }
            Row::Done => {
                self.crew.want = Want::Done;
                self.type_text(&bot.done_when, window, cx);
            }
            Row::Check => {
                self.crew.want = Want::Check;
                self.type_text(&bot.check, window, cx);
            }
            Row::Duty => {
                self.crew.want = Want::Duty;
                self.type_text(&bot.duty, window, cx);
            }
            Row::When => {
                self.crew.want = Want::When;
                let cron = bot.cron.unwrap_or_default();
                let words = Cron::describe(&cron);
                // 말로 바꾼 것이 같은 때를 뜻할 때만 말로 보여 준다.
                let same = cron::from_words(&words).as_ref() == Some(&cron);
                self.type_text(if same { &words } else { &cron }, window, cx);
            }
            Row::Tidy => {
                self.crew.want = Want::Tidy;
                let days = match self.tidy_days(&bot.id) {
                    0 => turn_days(0, 1),
                    days => days,
                };
                self.type_text(&days.to_string(), window, cx);
            }
            Row::Group | Row::Folder | Row::Handle => {
                let at = window.viewport_size();
                let at = gpui::point(at.width * 0.5, at.height * 0.3);
                let page = match row {
                    Row::Group => Page::Group,
                    Row::Handle => Page::Handle,
                    _ => Page::Place,
                };
                self.open_menu(at, page, cx);
            }
            Row::Auto | Row::On | Row::Model | Row::Effort | Row::Grant => {
                self.turn_row(row, 1, cx)
            }
            Row::Remove => self.ask_remove_bot(window, cx),
        }
        cx.notify();
    }

    pub(crate) fn ask_remove_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bot) = self.shown_bot().cloned() else {
            return;
        };
        let used = self.flows.list.iter();
        let used: Vec<&str> = used
            .filter(|f| f.steps.iter().any(|n| n.bot.as_ref() == Some(&bot.id)))
            .map(|f| f.name.as_str())
            .collect();
        if !used.is_empty() {
            self.works.warning =
                Some(format!("이 봇을 쓰는 워크플로우: {}", used.join(", ")).into());
            cx.notify();
            return;
        }
        self.crew.leaving = true;
        self.works.mode = Mode::Confirm(Confirm {
            title: format!("봇 지우기: {}", bot.name),
            detail: vec![
                "역할, 성격, 아바타, 기억, 맡은 일의 장부, 맡은 세션 목록을 지웁니다. 도는 세션은 그대로 둡니다."
                    .into(),
                "되돌릴 수 없습니다.".into(),
            ],
            word: Some("삭제"),
            act: Some(Todo::Remove(Gone::Bot(bot.id))),
            ..Confirm::default()
        });
        self.clear_input(window, cx);
        cx.notify();
    }

    /// 지우기를 묻기 전에 보던 화면
    pub(crate) fn asked_from(&mut self) -> Mode {
        match std::mem::take(&mut self.crew.leaving) {
            true => Mode::Crew,
            false => Mode::Flows,
        }
    }

    /// 지운 봇이 맡았던 것을 치운다.
    pub(crate) fn dismiss_bot(&mut self, id: &str) {
        let mut settings = self.works.settings.clone();
        settings.groups.remove(id);
        settings.hands.retain(|_, bot| bot != id);
        self.store(settings);
        self.forget_errands_of(id);
        self.crew = Crew {
            roster: !self.flows.bots.is_empty(),
            leaving: self.crew.leaving,
            ..Crew::default()
        };
    }

    pub(crate) fn crew_placeholder(&self) -> String {
        match (self.shown_bot(), self.crew.want) {
            (None, _) => String::new(),
            (Some(_), Want::Name) => "봇 이름".into(),
            (Some(_), Want::Soul) => "말투와 중요하게 보는 것. 비우면 지웁니다".into(),
            (Some(_), Want::Done) => "끝났다고 볼 수 있는 상태. 비우면 맡긴 일이 기준".into(),
            (Some(bot), Want::Check) => {
                let folder = bot.folder.as_deref();
                let guess = folder.and_then(verify::suggest);
                let guess = guess.unwrap_or_else(|| "sh check.sh".into());
                format!("예: {guess}. 종료 코드 0이면 통과. 비우면 지웁니다")
            }
            (Some(_), Want::Duty) => "정해 둔 때마다 할 일".into(),
            (Some(_), Want::Tidy) => "며칠 안 쓰면 지울지 숫자로. 비우면 맡기지 않습니다".into(),
            (Some(_), Want::When) => "예: 매일 9:00, 매주 월 9:00. 비우면 지웁니다".into(),
            (Some(_), _) if self.crew.leaf == Leaf::Memory => "이 봇이 늘 알아야 할 것".into(),
            (Some(_), Want::Role) => "무엇을 보고 어떻게 할지".into(),
            (Some(bot), Want::Work) => {
                format!("{}에게 시킬 일. 폴더와 권한은 다음에 고릅니다", bot.name)
            }
        }
    }

    pub(crate) fn crew_takes_text(&self) -> bool {
        self.shown_bot().is_some()
            && match self.crew.leaf {
                Leaf::Setup => self.crew_editing(),
                Leaf::Activity => false,
                _ => true,
            }
    }

    /// 봇 목록의 제목과 단추
    fn render_roster_head(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ask = press_with(
            "전체에 묻기",
            Look::Plain,
            true,
            theme,
            |_, window, cx| {
                window.dispatch_action(Box::new(AskAll), cx);
            },
        );
        let new = cx.listener(|this, _, window, cx| this.new_bot(window, cx));
        let new = press_with("새 봇", Look::Main, true, theme, new);
        div()
            .flex_none()
            .flex()
            .items_start()
            .gap(px(8.0))
            .child(
                div().flex_1().min_w_0().child(big("봇")).child(
                    div()
                        .mt(px(2.0))
                        .text_color(color(theme.muted))
                        .child("세션을 돌보거나 맡긴 일을 직접 하는 일꾼입니다."),
                ),
            )
            .child(ask)
            .child(new)
    }

    /// 한 줄에 놓을 카드의 수. 처음 그릴 때는 폭을 몰라 가장 많이 놓는다.
    fn roster_columns(&self) -> usize {
        let wide = f32::from(self.crew.scroll.bounds().size.width) - 64.0;
        if wide <= 0.0 {
            return 3;
        }
        ((wide.min(COLUMN) / CARD) as usize).clamp(1, 3)
    }

    /// 만든 봇의 카드. 누구이고 지금 무엇을 하는지만 보인다.
    fn render_roster(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let bots = self.flows.bots.iter().enumerate();
        bots.map(|(i, bot)| {
            let (state, waits) = self.bot_state(&bot.id);
            let mut busy = self.errands.list.iter();
            let busy = busy.any(|e| e.bot == bot.id && e.status == Status::Running);
            let ink = match (waits, busy) {
                (true, _) => theme.attention,
                (_, true) => theme.active,
                _ => theme.muted,
            };
            let about = soul::tagline(bot);
            let about = about.unwrap_or_else(|| "아직 성격과 역할이 없음".into());
            let last = self.last_deed(&bot.id);
            let last = last.unwrap_or_else(|| "아직 활동이 없음".into());
            let on = self.crew.row == i;
            let name = bot.name.clone();
            card(theme)
                .id(("crew-row", i))
                .role(Role::Button)
                .aria_label(SharedString::from(format!(
                    "{name}. {state}. {about}. {last}"
                )))
                .debug_selector(move || format!("crew-{name}"))
                .min_w_0()
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .cursor_pointer()
                .when(on, |el| el.border_color(color(theme.line)))
                .hover(|el| el.bg(color(theme.selection).opacity(0.5)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_crew(i, window, cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(self.render_avatar(&bot.id, 40.0, theme))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(bot.name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(color(ink))
                                        .child(state),
                                ),
                        ),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(color(theme.muted))
                        .child(about),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(color(theme.muted))
                        .child(last),
                )
                .into_any_element()
        })
        .collect()
    }

    pub(crate) fn render_crew(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.in_crew() {
            return None;
        }
        let muted = color(theme.muted);
        let shown = self.shown_bot();
        let (head, body) = match shown {
            _ if self.crew.roster => (
                self.render_roster_head(theme, cx).into_any_element(),
                self.render_roster(theme, cx),
            ),
            Some(bot) => (
                self.render_desk_head(bot, theme, cx).into_any_element(),
                match self.crew.leaf {
                    Leaf::Setup => self.render_bot_rows(bot, theme, cx),
                    _ => self.render_desk(theme, cx),
                },
            ),
            None => (
                self.render_new_head(theme, cx).into_any_element(),
                self.render_templates(theme, cx),
            ),
        };
        let rows = if self.crew.roster {
            div()
                .grid()
                .grid_cols(self.roster_columns() as u16)
                .gap(px(12.0))
        } else {
            card(theme).overflow_hidden()
        };
        let top = match (shown, self.crew.leaf) {
            (Some(bot), Leaf::Activity) => div()
                .child(self.render_top_field(theme))
                .child(self.render_parts(&bot.id, theme, cx))
                .into_any_element(),
            _ => self.render_top_field(theme),
        };
        let about = shown.map(|b| self.desk_about(&b.id));
        let about = about.filter(|t| !t.is_empty());
        Some(
            div()
                .id("crew")
                .track_scroll(&self.crew.scroll)
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_y_scroll()
                .px(px(32.0))
                .py(px(28.0))
                .text_size(px(13.0))
                .line_height(px(19.0))
                .child(
                    div()
                        .w_full()
                        .max_w(px(COLUMN))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .child(head)
                        .child(top)
                        .child(
                            rows.id("crew-rows")
                                .track_scroll(&self.crew.rows)
                                .mt(px(14.0))
                                .children(body),
                        )
                        .children(about.map(|text| {
                            div()
                                .mt(px(10.0))
                                .px(px(6.0))
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(muted)
                                .child(text)
                        })),
                ),
        )
    }

    fn render_new_head(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let back = (!self.flows.bots.is_empty()).then(|| self.render_crew_back(theme, cx));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .children(back)
            .child(div().mt(px(6.0)).child(big("새 봇 만들기")))
            .child(
                div()
                    .mt(px(2.0))
                    .text_color(color(theme.muted))
                    .child("하는 일이 가까운 것을 고르세요. 만든 뒤에 모두 바꿀 수 있습니다."),
            )
    }

    fn render_templates(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let templates = keeper::templates();
        let end = templates.len();
        let templates = templates.into_iter().enumerate();
        templates
            .map(|(i, (bot, about))| {
                line(i, end, self.crew.row == i, bot.name.clone(), theme)
                    .debug_selector(move || format!("template-{i}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.make_bot(i, window, cx);
                    }))
                    .child(self.render_avatar(&bot.id, 32.0, theme))
                    .child(words(bot.name, about.to_owned(), theme))
                    .child(div().text_color(color(theme.muted)).child("만들기"))
                    .into_any_element()
            })
            .collect()
    }

    fn render_bot_rows(&self, bot: &Bot, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let muted = color(theme.muted);
        let group = self.works.settings.groups.get(&bot.id).cloned();
        let group = group.unwrap_or_default();
        let when = bot.cron.as_deref().map(Cron::describe);
        let end = ROWS.len();
        let rows = ROWS.iter().enumerate().map(|(i, row)| {
            let row = *row;
            let (name, about, value) = match row {
                Row::Name => ("이름", bot.name.clone(), "고치기".to_owned()),
                Row::Avatar => (
                    "아바타",
                    match bot.avatar {
                        Some(_) => "고른 그림을 가운데에 맞춰 잘라 씁니다.".into(),
                        None => "그림을 고르지 않으면 앱이 그린 얼굴을 씁니다.".into(),
                    },
                    "그림 고르기".into(),
                ),
                Row::Soul => (
                    "성격",
                    match bot.soul.as_str() {
                        "" => format!(
                            "아직 적지 않음. 말투와 중요하게 보는 것을 적으면 이 봇이 하는 모든 일에 함께 보냅니다. ~/.jihwi/bots/{}/SOUL.md를 직접 고쳐도 됩니다.",
                            bot.id
                        ),
                        soul => soul.to_owned(),
                    },
                    "고치기".into(),
                ),
                Row::Role => (
                    "역할",
                    match bot.role.trim() {
                        "" => "아직 적지 않음. 무엇을 보고 어떻게 할지 적으세요.".into(),
                        role => role.to_owned(),
                    },
                    "고치기".into(),
                ),
                Row::Group => (
                    "맡은 세션",
                    self.group_text(&group),
                    "고르기".into(),
                ),
                Row::Handle => (
                    "문제가 생기면 쓸 워크플로우",
                    self.handlers_text(bot),
                    "고르기".into(),
                ),
                Row::Auto => (
                    "묻지 않고 시키기",
                    match group.auto {
                        true => format!(
                            "다음 지시를 보내고, 새 세션을 띄우고, 연결한 워크플로우를 시작합니다. 사람이 말을 걸기 전까지 세션마다 {MAX_ORDERS}번까지입니다."
                        ),
                        false => "제안만 하고, 사람이 눌러야 보냅니다.".into(),
                    },
                    String::new(),
                ),
                Row::Tidy => (
                    "안 쓰는 빌드 결과 지우기",
                    match (group.tidy, group.auto) {
                        (0, _) => "며칠 안 쓰면 지울지 정하면 Cargo 빌드 폴더를 6시간마다 찾습니다.".to_owned(),
                        (_, auto) => format!(
                            "{}를 6시간마다 찾아 {}. 빌드하거나 세션이 일하는 프로젝트는 건드리지 않습니다.",
                            match group.folders.is_empty() {
                                true => "세션과 작업이 있던 곳의 Cargo 빌드 폴더",
                                false => "맡은 폴더 안의 Cargo 빌드 폴더",
                            },
                            match auto {
                                true => "묻지 않고 지웁니다",
                                false => "승인 화면에서 묻습니다",
                            }
                        ),
                    },
                    days_name(group.tidy),
                ),
                Row::Model => (
                    "모델",
                    "자동이면 할 일과 남은 사용량을 보고 고릅니다.".into(),
                    bot.model.clone().unwrap_or("자동".into()),
                ),
                Row::Effort => (
                    "effort",
                    "모델을 정하면 바꿀 수 있습니다.".into(),
                    bot.effort.clone().unwrap_or("자동".into()),
                ),
                Row::Grant => (
                    "직접 일할 때의 권한",
                    format!(
                        "{}. 세션을 돌보다 띄운 세션은 그 세션의 권한을 넘지 않습니다.",
                        bot.grant.about()
                    ),
                    bot.grant.name().into(),
                ),
                Row::Done => (
                    "완료 기준",
                    match bot.done_when.trim() {
                        "" => "맡긴 일에서 요구한 것을 기준으로 다른 모델이 확인합니다.".into(),
                        text => text.to_owned(),
                    },
                    "고치기".into(),
                ),
                Row::Check => (
                    "확인 명령",
                    match bot.check.trim() {
                        "" => "없음. 적어 두면 일이 끝날 때마다 앱이 직접 실행하고, 실패하면 돌려보냅니다.".into(),
                        command => format!("$ {command}"),
                    },
                    "고치기".into(),
                ),
                Row::Duty => (
                    "매번 할 일",
                    match bot.duty.trim() {
                        "" => "없음. 때를 정해 저절로 시킬 일이 있으면 적으세요.".into(),
                        text => text.to_owned(),
                    },
                    "고치기".into(),
                ),
                Row::Folder => (
                    "일할 폴더",
                    match &bot.folder {
                        Some(folder) => folder.display().to_string(),
                        None => "정하지 않음".into(),
                    },
                    "고르기".into(),
                ),
                Row::When => (
                    "시작할 때",
                    when.clone().unwrap_or_else(|| "정하지 않음".into()),
                    "고치기".into(),
                ),
                Row::On => (
                    "저절로 시작",
                    match bot.on {
                        true => format!("앱이 켜져 있을 때 시작합니다. 하루 {PER_DAY}번까지입니다."),
                        false => "꺼 두면 정한 때가 와도 시작하지 않습니다.".into(),
                    },
                    String::new(),
                ),
                Row::Remove => (
                    "봇 지우기",
                    "맡은 세션은 그대로 둡니다.".into(),
                    "지우기".into(),
                ),
            };
            let turns = matches!(row, Row::Tidy | Row::Model | Row::Effort | Row::Grant);
            let step = |sign: &'static str, label: &'static str, by: isize| {
                div()
                    .id((sign, i))
                    .role(Role::Button)
                    .aria_label(label)
                    .px(px(7.0))
                    .rounded(px(5.0))
                    .text_color(muted)
                    .hover(|el| el.bg(color(theme.selection)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.crew.row = i;
                        this.turn_row(row, by, cx);
                        cx.notify();
                    }))
                    .child(sign)
            };
            let control = match row {
                Row::Auto => switch(group.auto, theme).into_any_element(),
                Row::On => switch(bot.on, theme).into_any_element(),
                _ if turns => div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(30.0))
                    .px(px(3.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(theme.border))
                    .bg(color(theme.background))
                    .child(step("‹", "이전 값", -1))
                    .child(
                        div()
                            .min_w(px(60.0))
                            .px(px(4.0))
                            .text_center()
                            .when(row == Row::Grant && bot.grant == Grant::Full, |el| {
                                el.text_color(color(theme.attention))
                            })
                            .child(value.clone()),
                    )
                    .child(step("›", "다음 값", 1))
                    .into_any_element(),
                _ => div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .text_color(muted)
                    .when(row == Row::Avatar && bot.avatar.is_some(), |el| {
                        el.child(
                            div()
                                .id("avatar-reset")
                                .debug_selector(|| "avatar-reset".into())
                                .role(Role::Button)
                                .aria_label("기본 얼굴로")
                                .hover(|el| el.underline())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.reset_avatar(cx);
                                }))
                                .child("기본 얼굴로"),
                        )
                    })
                    .child(value.clone())
                    .into_any_element(),
            };
            let editing = self.crew.want.row() == Some(row);
            let body = line(i, end, self.crew.row == i, format!("{name} {value}"), theme)
                .debug_selector(move || format!("bot-{name}"))
                .map(|el| match editing {
                    true => el.child(self.render_edit(name, theme)),
                    false => el
                        .when(row == Row::Avatar, |el| {
                            el.child(self.render_avatar(&bot.id, 40.0, theme))
                        })
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.press_row(row, window, cx)),
                        )
                        .child(words(name.to_owned(), about, theme)),
                })
                .when(!editing, |el| el.child(control));
            // 줄마다 자식 하나여야 키로 옮길 때 스크롤을 맞출 수 있다.
            div()
                .children(row.head().map(|head| {
                    div()
                        .when(i > 0, |el| el.border_t_1())
                        .border_color(color(theme.border))
                        .px(px(18.0))
                        .pt(px(16.0))
                        .pb(px(6.0))
                        .text_size(px(12.0))
                        .text_color(muted)
                        .child(head)
                }))
                .child(body)
                .into_any_element()
        });
        rows.collect()
    }

    /// 줄 안에서 바로 고치는 칸
    fn render_edit(&self, name: &'static str, theme: Theme) -> impl IntoElement + use<> {
        let press = |label: &'static str, act: fn() -> Box<dyn gpui::Action>, ink: u32| {
            div()
                .id(label)
                .debug_selector(move || format!("field-{label}"))
                .role(Role::Button)
                .aria_label(label)
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_color(color(ink))
                .hover(|el| el.bg(color(theme.background)))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    window.dispatch_action(act(), cx);
                })
                .child(label)
        };
        let (scroll, fitted) = (self.crew.scroll.clone(), self.crew.fitted.clone());
        // 까닭과 단추는 칸 아래에 붙으므로, 그린 뒤의 크기로 맞춰야 가려지지 않는다.
        let fit = canvas(
            move |bounds: Bounds<Pixels>, window, cx| {
                if fitted.replace(bounds.size.height) == bounds.size.height {
                    return;
                }
                let moved = reveal(&scroll, bounds);
                if moved {
                    window.defer(cx, |window, _| window.refresh());
                }
            },
            |_, _, _, _| (),
        );
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(fit.absolute().size_full())
            .child(div().font_weight(FontWeight::MEDIUM).child(name))
            .child(self.field(true, theme))
            .children(self.field_warning().map(|text| {
                div()
                    .debug_selector(|| "field-warning".into())
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(color(text.ink(theme)))
                    .child(text.to_string())
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(4.0))
                    .child(press("취소", || Box::new(Dismiss), theme.muted))
                    .child(press("저장", || Box::new(Open), theme.text)),
            )
    }

    /// 입력칸. 명령 창이 떠 있으면 입력줄은 그 안에 있다.
    fn field(&self, on: bool, theme: Theme) -> gpui::Div {
        div()
            .flex_1()
            .min_w_0()
            .px(px(10.0))
            .py(px(7.0))
            .min_h(px(36.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(color(if on { theme.accent } else { theme.border }))
            .bg(color(theme.background))
            .line_height(px(20.0))
            .when(on && !self.field_lifted(), |el| {
                el.child(self.input.clone())
            })
    }

    /// 봇에게 시킬 일이나 알려 줄 것을 적는 칸
    fn render_top_field(&self, theme: Theme) -> AnyElement {
        if !self.crew_takes_text() || self.crew_editing() {
            // 키를 받는 곳이라 보이지 않아도 그린다.
            return div()
                .h(px(0.0))
                .overflow_hidden()
                .when(!self.field_lifted() && !self.crew_editing(), |el| {
                    el.child(self.input.clone())
                })
                .into_any_element();
        }
        let teach = self.crew.leaf == Leaf::Memory;
        let (name, send) = match teach {
            true => ("알려 줄 것", "기억하기"),
            false => ("일 시키기", "시키기"),
        };
        card(theme)
            .id("crew-ask")
            .debug_selector(|| "crew-ask".into())
            .mt(px(12.0))
            .px(px(18.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(div().font_weight(FontWeight::MEDIUM).child(name))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(self.field(true, theme))
                    .child(self.render_send(send, theme)),
            )
            .into_any_element()
    }

    fn handlers_text(&self, bot: &Bot) -> String {
        let flows = self
            .flows
            .list
            .iter()
            .filter(|f| bot.workflows.contains(&f.id));
        let names: Vec<_> = flows
            .map(|f| match f.enabled {
                true => f.name.clone(),
                false => format!("{}(꺼져 있어 쓰지 않음)", f.name),
            })
            .collect();
        match names.is_empty() {
            true => "없음. 맡은 세션에서 문제를 찾으면 시작할 워크플로우를 고르세요.".into(),
            false => format!(
                "{}. 같은 저장소의 세션에서 찾은 문제에만 씁니다.",
                names.join(", ")
            ),
        }
    }

    pub(crate) fn group_text(&self, group: &keeper::Group) -> String {
        if group.is_empty() {
            return "없음. 답을 마칠 때마다 이 봇이 볼 세션이나 폴더를 고르세요.".into();
        }
        let folders = group.folders.iter().map(|f| {
            let name = f.rsplit('/').next().unwrap_or(f);
            format!("{name} 폴더의 모든 세션")
        });
        let sessions = group.sessions.iter().map(|a| match self.node(a) {
            Some(node) => one_line(&node.label),
            None => "지금 없는 세션".into(),
        });
        folders.chain(sessions).collect::<Vec<_>>().join(", ")
    }

    // QA 안내

    pub(crate) fn open_guide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.selected_node().map(|n| n.address.clone());
        let Some(folder) = address.and_then(|a| self.folder_of(&a)) else {
            return;
        };
        let guides = &self.works.settings.qa_guides;
        let key = qa::folder_key(&folder, guides);
        let old = guides.get(&key).cloned().unwrap_or_default();
        self.works.mode = Mode::Guide(key, false);
        self.type_text(&old, window, cx);
        cx.notify();
    }

    /// QA가 더하자고 한 것을 안내에 넣은 채로 열어 고치게 한다.
    pub(crate) fn edit_tip(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let settings = &self.works.settings;
        let Some(tip) = settings.qa_tips.get(key) else {
            return;
        };
        let guide = settings.qa_guides.get(key).map_or("", String::as_str);
        let text = tip.added_to(guide);
        self.works.mode = Mode::Guide(key.to_owned(), true);
        self.type_text(&text, window, cx);
        cx.notify();
    }

    /// 더하자고 한 것을 안내에 넣거나 버린다.
    pub(crate) fn settle_tip(&mut self, key: &str, keep: bool) {
        let mut settings = self.works.settings.clone();
        let Some(tip) = settings.qa_tips.get_mut(key) else {
            return;
        };
        if keep {
            let guide = settings.qa_guides.entry(key.to_owned()).or_default();
            *guide = tip.added_to(guide);
            tip.lines.clear();
        } else {
            tip.refuse();
        }
        self.store(settings);
    }

    pub(crate) fn finish_guide(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Guide(key, tipped) = std::mem::take(&mut self.works.mode) else {
            return;
        };
        let mut settings = self.works.settings.clone();
        if let Some(tip) = settings.qa_tips.get_mut(&key).filter(|_| tipped) {
            tip.lines.clear();
        }
        match text.is_empty() {
            true => drop(settings.qa_guides.remove(&key)),
            false => drop(settings.qa_guides.insert(key, text.to_owned())),
        }
        self.keep(settings, cx);
        self.clear_input(window, cx);
    }
}

pub(crate) fn last_said(lines: &[Line]) -> Option<String> {
    lines.iter().rev().find_map(|line| match line {
        Line::Agent(text) => Some(text.clone()),
        _ => None,
    })
}

fn act_name(act: Act) -> &'static str {
    match act {
        Act::Done => "끝났다고 봄",
        Act::Tell => "이어서 시킴",
        Act::Job => "새 세션에 맡김",
        Act::Flow => "워크플로우에 맡김",
        Act::Person => "사람에게 물음",
    }
}

/// 화면의 큰 제목
pub(crate) fn big(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(18.0))
        .line_height(px(26.0))
        .font_weight(FontWeight::MEDIUM)
        .child(text)
}

/// 목록 안에서 고른 줄이 보이게 바깥 스크롤을 옮긴다.
pub(crate) fn follow(scroll: &ScrollHandle, rows: &ScrollHandle, at: usize) {
    let seen = scroll.bounds();
    if let Some(row) = rows.bounds_for_item(at) {
        let mut offset = scroll.offset();
        offset.y -= (row.bottom() - seen.bottom()).max(px(0.0));
        offset.y += (seen.top() - row.top()).max(px(0.0));
        scroll.set_offset(offset);
    }
}

/// 고치는 칸이 모두 보이게 스크롤을 옮기고, 옮겼는지 돌려준다.
fn reveal(scroll: &ScrollHandle, field: Bounds<Pixels>) -> bool {
    let (seen, edge) = (scroll.bounds(), px(12.0));
    // 화면보다 큰 칸은 적는 사람이 직접 내리며 본다.
    if field.size.height + edge * 2.0 > seen.size.height {
        return false;
    }
    let below = (field.bottom() + edge - seen.bottom()).max(px(0.0));
    let above = (seen.top() + edge - field.top()).max(px(0.0));
    let mut offset = scroll.offset();
    offset.y += above - below;
    scroll.set_offset(offset);
    above != below
}

/// 봇이 정한 까닭과 보낸 글
fn said_of(order: &Order) -> String {
    format!("{}\n{}", order.why.trim(), order.text.trim())
}

pub(crate) fn line(
    at: usize,
    end: usize,
    on: bool,
    label: String,
    theme: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("crew-row", at))
        .role(Role::Button)
        .aria_label(SharedString::from(label))
        .flex()
        .items_center()
        .gap(px(14.0))
        .px(px(18.0))
        .py(px(12.0))
        .cursor_pointer()
        .when(at > 0, |el| {
            el.border_t_1().border_color(color(theme.border))
        })
        // 카드의 둥근 모서리 밖으로 바탕이 나가지 않게 한다.
        .when(at == 0, |el| el.rounded_t(px(11.0)))
        .when(at + 1 == end, |el| el.rounded_b(px(11.0)))
        .when(on, |el| el.bg(color(theme.selection).opacity(0.55)))
        .hover(|el| el.bg(color(theme.selection)))
}

pub(crate) fn words(name: String, about: String, theme: Theme) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(div().font_weight(FontWeight::MEDIUM).child(name))
        .when(!about.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(17.0))
                    .text_color(color(theme.muted))
                    .child(about),
            )
        })
}
