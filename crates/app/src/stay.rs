//! 앱이 꺼졌다 켜져도 세션을 잇는 일과, 띄운 세션의 권한과 모델을 바꾸는 창.

use anyhow::Result;
use gpui::{Context, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use jihwi_core::{
    awake::Awake,
    control,
    host::{Asleep, Found, Hosts, Kept, rewind},
    model::Fact,
    run::Action,
    session::{Grant, Line, Provider, Record, State, Update},
};

use crate::{
    alert::Alert,
    run::Place,
    theme::{Theme, color},
    view::{Jihwi, popup, row},
    work::{GO_ON, Mode, Sink, Work},
};

type Attach = Box<dyn Fn(&str, Sink) -> Found>;
type Keep = Box<dyn Fn(&[Kept]) -> Result<()>>;

/// 앱 밖에 남은 세션을 찾고 적어 두는 방법. 시험에서는 모의 구현을 쓴다.
pub struct Stay {
    kept: Vec<Kept>,
    attach: Attach,
    keep: Keep,
    /// 저절로 이을 세션
    cut: Vec<usize>,
}

impl Stay {
    pub fn new(kept: Vec<Kept>, attach: Attach, keep: Keep) -> Self {
        Self {
            kept,
            attach,
            keep,
            cut: Vec::new(),
        }
    }
}

/// 바꾸려는 값. `↩`를 눌러야 적용한다.
pub(crate) struct Tune {
    key: usize,
    row: usize,
    pub(crate) grant: Grant,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
}

const ROWS: usize = 3;

impl Work {
    /// 프로세스를 내려놓는다. 다음 지시를 받으면 지금 `spec`으로 다시 띄운다.
    pub(crate) fn rest(&mut self) {
        self.renew = false;
        if !self.asleep {
            self.agent.close();
            self.life += 1;
            self.asleep = true;
            self.leaving = Some(std::mem::replace(&mut self.agent, Box::new(Asleep)));
        }
    }
}

impl Jihwi {
    pub fn use_hosts(&mut self, hosts: Hosts) {
        let mut kept = hosts.kept();
        kept.extend(hosts.strays(&kept));
        let (start, attach) = (hosts.clone(), hosts.clone());
        self.works.launch = Box::new(move |spec, sink| start.start(spec, sink));
        self.use_stay(Stay::new(
            kept,
            Box::new(move |id, sink| attach.attach(id, sink)),
            Box::new(move |kept| hosts.keep(kept)),
        ));
    }

    /// `load_runs`보다 먼저 부른다.
    pub fn use_stay(&mut self, stay: Stay) {
        self.stay = Some(stay);
    }

    /// 앞서 띄운 세션에 다시 붙고, 붙을 수 없는 것은 이어 갈 수 있게 화면에 되살린다.
    pub fn load_sessions(&mut self, cx: &mut Context<Self>) {
        let Some(stay) = &mut self.stay else {
            return;
        };
        let kept = std::mem::take(&mut stay.kept);
        let first = self.works.next;
        let mut news: Vec<(usize, Vec<Update>)> = Vec::new();
        let mut cut = 0;
        let mut fell = Vec::new();
        for (at, old) in kept.iter().enumerate() {
            let key = first + at;
            let found = match (&old.host, &self.stay) {
                (Some(host), Some(stay)) => (stay.attach)(host, Self::line(key, 0, cx)),
                _ => Found::Gone,
            };
            let (agent, back) = match found {
                Found::Live(agent, back) => (Some(agent), Some(back)),
                Found::Ended(back) => (None, Some(back)),
                Found::Gone => (None, None),
            };
            let asleep = agent.is_none();
            let agent = agent.unwrap_or_else(|| Box::new(Asleep));
            let mut work = match back {
                Some(back) => {
                    let (mut record, updates) = rewind(back, old);
                    record.spec = old.spec.clone();
                    record.model = record.model.or(old.model.clone());
                    news.push((key, updates));
                    let mut work = Work::new(key, agent, record, old.task.clone());
                    work.handoff = old.handoff.clone();
                    work.waiting = old.waiting.clone();
                    work.seat = old
                        .seat
                        .clone()
                        .map(|(run, seat, who)| Place { run, seat, who });
                    work
                }
                // 여러 세션의 작업은 작업 화면에서 이어 한다.
                None if old.member.is_some() => continue,
                None if control::session_id(&old.address).is_none() => continue,
                None => {
                    let mut record = Record::new(old.spec.clone(), old.address.clone());
                    record.model = old.model.clone();
                    record.lines.clear();
                    record.state = State::Idle;
                    if old.working || old.cut {
                        record.state = State::Cut;
                        cut += 1;
                        // 전부터 멈춰 있던 것은 사람이 그대로 둔 것이다.
                        if old.working && old.seat.is_none() {
                            fell.push(key);
                        }
                    }
                    self.recall(key, old.address.clone(), cx);
                    Work::new(key, agent, record, old.task.clone())
                }
            };
            work.asleep = asleep;
            work.restored = asleep;
            work.auto = old.auto;
            work.interrupted = old.interrupted;
            work.member = old.member.clone();
            self.works.list.push(work);
        }
        self.works.next = first + kept.len();
        for (at, old) in kept.iter().enumerate() {
            let here = |at: usize| self.works.by_key(first + at).is_some();
            let to: Vec<usize> = old.links.iter().copied().filter(|to| here(*to)).collect();
            if here(at) {
                let links = to.into_iter().map(|to| (first + at, first + to));
                self.works.links.extend(links);
            }
        }
        let actions: Vec<(String, Vec<Action>)> = self.recover_runs();
        // 일하던 모습에서 시작해야 그사이 끝난 것을 알아본다.
        self.refresh(cx);
        for (key, updates) in news {
            for update in updates {
                self.apply(key, update, cx);
            }
        }
        for (id, actions) in actions {
            self.drive(&id, actions, cx);
        }
        if self.works.settings.go_on
            && let Some(stay) = &mut self.stay
        {
            cut -= fell.len();
            stay.cut = fell;
        }
        if cut > 0 {
            self.works.warning = Some(
                format!("하던 중에 끊긴 세션이 {cut}개 있음. 열어서 ↩를 누르면 이어 합니다").into(),
            );
        }
        self.refresh(cx);
    }

    /// 프로세스가 사라진 세션의 지난 대화를 CLI의 기록에서 읽는다.
    fn recall(&self, key: usize, address: String, cx: &mut Context<Self>) {
        let read = self.works.read.clone();
        cx.spawn(async move |this, cx| {
            let lines = cx.background_spawn(async move { read(&address) }).await;
            this.update(cx, |this, cx| {
                let work = this.works.by_key_mut(key);
                if let (Some(work), Ok(mut lines)) = (work, lines) {
                    // 그사이 보낸 글은 뒤에 둔다.
                    lines.append(&mut work.record.lines);
                    work.record.lines = lines;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// 하던 중에 끊긴 세션을 저절로 잇는다. 사람이 다른 곳에서 먼저 이었는지 알 수 있게
    /// 밖의 세션을 처음 읽은 뒤에 한다.
    pub(crate) fn go_on_cut(&mut self, cx: &mut Context<Self>) {
        let Some(stay) = &mut self.stay else {
            return;
        };
        let keys = std::mem::take(&mut stay.cut);
        let mut count = 0;
        for key in keys {
            if let Some(work) = self.works.by_key_mut(key)
                && work.record.state == State::Cut
            {
                work.tell("끊긴 곳부터 이어서 진행 (자동)", GO_ON);
                count += 1;
            }
        }
        if count > 0 {
            self.works.warning = Some(Alert::info(format!(
                "하던 중에 끊긴 세션 {count}개를 이어서 진행"
            )));
            self.wake(cx);
        }
    }

    pub fn use_awake(&mut self, awake: Awake) {
        self.awake = Some(awake);
    }

    /// 설정을 켰고 띄운 세션이 하나라도 일하는지. 사람의 답을 기다리는 것은 세지 않는다.
    pub fn wants_awake(&self) -> bool {
        self.works.settings.awake && {
            let mut list = self.works.list.iter();
            list.any(|w| w.record.working() && w.record.asks.is_empty())
        }
    }

    pub(crate) fn stay_awake(&mut self) {
        let on = self.wants_awake();
        if let Some(awake) = &mut self.awake
            && let Err(e) = awake.set(on)
        {
            self.works.warning = Some(Alert::failed(format!("{e:#}")));
        }
    }

    /// 되살린 세션을 사람이 다른 곳에서 먼저 이었으면 그쪽에 맡긴다.
    pub(crate) fn yield_sessions(&mut self) {
        let taken = |address: &str| {
            self.observed.iter().any(
                |fact| matches!(fact, Fact::Node { address: a, pid: Some(_), .. } if a == address),
            )
        };
        let list = self.works.list.iter();
        let keys: Vec<usize> = list
            .filter(|w| w.restored && w.waiting.is_empty() && taken(&w.record.address))
            .map(|w| w.key)
            .collect();
        for key in keys {
            self.works.remove(key);
        }
    }

    /// 지시를 받은 세션 가운데 프로세스가 없는 것을 띄워 같은 대화를 잇는다.
    pub(crate) fn wake(&mut self, cx: &mut Context<Self>) {
        let list = self.works.list.iter();
        let keys: Vec<usize> = list
            .filter(|w| w.asleep && !w.waiting.is_empty())
            .map(|w| w.key)
            .collect();
        for key in keys {
            let wide = self.works.settings.wide;
            let Some(work) = self.works.by_key_mut(key) else {
                continue;
            };
            // 두 프로세스가 같은 기록에 쓰지 않게 앞의 것이 끝나기를 기다린다.
            if work.leaving.as_ref().is_some_and(|old| !old.closed()) {
                cx.spawn(async move |this, cx| {
                    let step = std::time::Duration::from_millis(100);
                    cx.background_executor().timer(step).await;
                    this.update(cx, |this, cx| this.wake(cx)).ok();
                })
                .detach();
                continue;
            }
            let mut spec = work.record.spec.clone();
            let id = control::session_id(&work.record.address).map(|(_, id)| id.to_owned());
            spec.resume = id;
            spec.prompt = std::mem::take(&mut work.waiting).join("\n\n");
            spec.wide = wide;
            work.life += 1;
            let sink = Self::line(key, work.life, cx);
            let started = match spec.resume {
                Some(_) => (self.works.launch)(&spec, sink),
                None => Err(anyhow::anyhow!("이을 대화를 찾을 수 없음")),
            };
            let Some(work) = self.works.by_key_mut(key) else {
                continue;
            };
            work.leaving = None;
            match started {
                Ok(agent) => {
                    work.agent = agent;
                    work.asleep = false;
                    work.restored = false;
                    work.record.state = State::Starting;
                }
                Err(e) => {
                    work.record.state = State::Cut;
                    let note = format!("다시 잇지 못해 메시지를 보내지 않음: {e:#}");
                    work.record.push(Line::Error(note));
                }
            }
            cx.notify();
        }
    }

    /// 앱이 갑자기 꺼져도 이을 수 있게, 바뀔 때마다 띄운 세션을 적는다.
    pub(crate) fn keep_sessions(&mut self) {
        let Some(stay) = &mut self.stay else {
            return;
        };
        let works = &self.works;
        let list: Vec<&Work> = works
            .list
            .iter()
            .filter(|w| {
                w.agent.host().is_some() || control::session_id(&w.record.address).is_some()
            })
            .collect();
        let at = |key: usize| list.iter().position(|w| w.key == key);
        let kept: Vec<Kept> = list
            .iter()
            .map(|w| Kept {
                host: w.agent.host().map(str::to_owned),
                address: w.record.address.clone(),
                spec: w.record.spec.clone(),
                model: w.record.model.clone(),
                task: w.task.clone(),
                auto: w.auto,
                working: w.record.working(),
                cut: w.record.state == State::Cut,
                interrupted: w.interrupted,
                waiting: w.waiting.clone(),
                handoff: w.handoff.clone(),
                seat: w.seat.as_ref().map(|p| (p.run.clone(), p.seat, p.who)),
                member: w.member.clone(),
                links: works
                    .links
                    .iter()
                    .filter(|(from, _)| *from == w.key)
                    .filter_map(|(_, to)| at(*to))
                    .collect(),
            })
            .collect();
        if kept == stay.kept {
            return;
        }
        match (stay.keep)(&kept) {
            Ok(()) => stay.kept = kept,
            Err(e) => {
                self.works.warning = Some(Alert::failed(format!("세션 목록을 적지 못함. {e:#}")));
            }
        }
    }

    /// 앱을 끈다. 앱 밖에 있는 세션은 그대로 두고 나머지만 끝낸다.
    pub fn leave_all(&mut self) {
        self.keep_sessions();
        if self.stay.take().is_none() {
            self.close_all();
            return;
        }
        self.stop_helpers();
        for work in self.works.list.drain(..) {
            if work.agent.host().is_none() {
                work.agent.close();
            }
        }
    }

    pub(crate) fn can_tune(&self) -> bool {
        self.in_draft()
            || self.browsing() && (self.selected_work().is_some() || self.resumable().is_some())
    }

    pub(crate) fn open_tune(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_tune() {
            return;
        }
        let Some(work) = self.selected_work() else {
            self.works.warning =
                Some("밖에서 띄운 세션은 메시지를 보내 이어받은 뒤에 바꿀 수 있음".into());
            cx.notify();
            return;
        };
        let spec = &work.record.spec;
        let run = work.seat.as_ref().and_then(|seat| self.run_of(seat));
        let refused = if spec.read_only || run.is_some_and(|r| r.origin.is_some()) {
            Some("워크플로우나 읽기만 하는 단계는 정해 둔 범위를 따름. 워크플로우에서 바꾸세요")
        } else if row > 0 && run.is_some() {
            Some("나눈 작업의 모델은 ⌘P에서 단계마다 바꿈")
        } else {
            None
        };
        if let Some(refused) = refused {
            self.works.warning = Some(refused.into());
            cx.notify();
            return;
        }
        // 별칭으로 골랐으면 그대로, 모르면 실제로 답한 모델에서 시작한다.
        let model = spec.model.clone().or(work.record.model.clone());
        self.works.mode = Mode::Tune(Tune {
            key: work.key,
            row,
            grant: spec.grant,
            model,
            effort: spec.effort.clone(),
        });
        self.clear_input(window, cx);
        cx.notify();
    }

    /// 메뉴에서 고른 값을 바로 적용한다.
    pub(crate) fn tune_now(
        &mut self,
        edit: impl FnOnce(&mut Tune),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 적던 글은 그대로 둔다.
        let typed = self.input_query().to_owned();
        self.open_tune(0, window, cx);
        if let Mode::Tune(tune) = &mut self.works.mode {
            edit(tune);
            self.finish_tune(cx);
            if !typed.is_empty() {
                self.type_text(&typed, window, cx);
            }
        }
    }

    /// 같은 대화를 이을 수 있는 모델. 다른 구독은 대화를 읽지 못한다.
    fn tunes(&self, provider: Provider) -> Vec<(String, Vec<String>)> {
        let models = self.works.models.iter();
        models
            .filter(|m| m.provider == provider)
            .map(|m| (m.model.clone(), m.efforts.clone()))
            .collect()
    }

    pub(crate) fn step_tune(&mut self, down: isize, right: isize, cx: &mut Context<Self>) {
        let Mode::Tune(tune) = &self.works.mode else {
            return;
        };
        let Some(work) = self.works.by_key(tune.key) else {
            return;
        };
        let models = self.tunes(work.record.spec.provider);
        let fixed = work.seat.is_some();
        let Mode::Tune(tune) = &mut self.works.mode else {
            return;
        };
        let last = if fixed { 0 } else { ROWS - 1 };
        tune.row = tune.row.saturating_add_signed(down).min(last);
        let turn = |at: Option<usize>, count: usize| match at {
            Some(at) => (at as isize + right).rem_euclid(count.max(1) as isize) as usize,
            None => 0,
        };
        let known = |tune: &Tune| {
            models
                .iter()
                .position(|(m, _)| Some(m) == tune.model.as_ref())
        };
        match tune.row {
            _ if right == 0 => {}
            0 => {
                let at = Grant::ALL.iter().position(|g| *g == tune.grant);
                tune.grant = Grant::ALL[turn(at, Grant::ALL.len())];
            }
            1 => {
                if let Some((model, efforts)) = models.get(turn(known(tune), models.len())) {
                    tune.model = Some(model.clone());
                    let fits = tune.effort.as_ref().is_some_and(|e| efforts.contains(e));
                    if !fits {
                        let medium = efforts.iter().find(|e| *e == "medium");
                        tune.effort = medium.or(efforts.first()).cloned();
                    }
                }
            }
            _ => {
                let efforts = known(tune).map(|at| &models[at].1);
                if let Some(efforts) = efforts.filter(|e| !e.is_empty()) {
                    let at = efforts.iter().position(|e| Some(e) == tune.effort.as_ref());
                    tune.effort = Some(efforts[turn(at, efforts.len())].clone());
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn finish_tune(&mut self, cx: &mut Context<Self>) {
        let Mode::Tune(tune) = std::mem::take(&mut self.works.mode) else {
            return;
        };
        let Some(work) = self.works.by_key_mut(tune.key) else {
            return;
        };
        let spec = &mut work.record.spec;
        let shown = spec.model.clone().or(work.record.model.clone());
        let other = tune.model != shown || tune.effort != spec.effort;
        let old = std::mem::replace(&mut spec.grant, tune.grant);
        if other {
            spec.model = tune.model;
            spec.effort = tune.effort;
        }
        if old == tune.grant && !other {
            cx.notify();
            return;
        }
        // 묻고 허락하는 범위는 앱이 정하므로 바로 바뀐다. 나머지는 CLI를 새로 띄워야 한다.
        work.agent.grant(tune.grant);
        let fresh = other || old == Grant::Full || tune.grant == Grant::Full;
        let later = fresh && work.record.working();
        if later {
            work.renew = true;
        } else if fresh {
            work.rest();
        }
        let asks: Vec<_> = work.record.asks.iter().cloned().collect();
        for ask in asks {
            let Some((yes, why)) = self.own_answer(tune.key, &ask) else {
                continue;
            };
            if let Some(work) = self.works.by_key_mut(tune.key) {
                work.agent.answer(&ask.id, yes);
                work.record.apply(Update::Settled(ask.id.clone()));
                work.record
                    .push(Line::Tool(format!("{why}: {}", ask.title)));
            }
        }
        self.works.warning = Some(Alert::info(if later {
            "지금 하는 차례가 끝나면 바뀝니다"
        } else if fresh {
            "바꿈. 다음 메시지부터 같은 대화에 적용됩니다"
        } else {
            "바꿈. 지금부터 적용됩니다"
        }));
        self.refresh(cx);
        cx.notify();
    }

    pub(crate) fn render_tune(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let Mode::Tune(tune) = &self.works.mode else {
            return None;
        };
        let work = self.works.by_key(tune.key)?;
        let muted = color(theme.muted);
        let grant = format!("{}. {}", tune.grant.name(), tune.grant.about());
        let mut rows = vec![("권한", grant)];
        if work.seat.is_none() {
            rows.push(("모델", tune.model.clone().unwrap_or("CLI 기본값".into())));
            rows.push(("effort", tune.effort.clone().unwrap_or("기본값".into())));
        }
        let rows = rows.into_iter().enumerate().map(|(at, (name, value))| {
            let full = at == 0 && tune.grant == Grant::Full;
            row(theme, at == tune.row)
                .id(("tune", at))
                .role(Role::ListBoxOption)
                .aria_label(SharedString::from(format!("{name}, {value}")))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Mode::Tune(tune) = &mut this.works.mode {
                        tune.row = at;
                    }
                    this.step_tune(0, 1, cx);
                }))
                .child(div().w(px(80.0)).flex_none().text_color(muted).child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(full, |el| el.text_color(color(theme.attention)))
                        .child(value),
                )
        });
        let title = format!("세션 바꾸기: {}", work.record.spec.label());
        Some(
            popup("tune-list", "세션 바꾸기", 560.0, theme)
                .role(Role::ListBox)
                .child(
                    row(theme, false)
                        .font_weight(FontWeight::MEDIUM)
                        .child(div().truncate().child(title)),
                )
                .children(rows)
                .child(row(theme, false).text_color(muted).child(
                    "대화는 그대로 이어집니다. 일하는 중이면 모델은 이번 차례가 끝난 뒤 바뀝니다.",
                )),
        )
    }
}
