//! 그래프를 직접 그리고 고치는 조작. 고친 것은 검사를 통과해야 저장된다.

use anyhow::{Context as _, Result};
use gpui::{AppContext as _, Context, TaskExt, Window};
use jihwi_core::{
    connect,
    edit::Field,
    session::Provider,
    workflow::{Bot, Workflow},
};

use crate::{
    command::{Agents, Undo},
    flows::{Flows, Item, Spot, Want},
    view::Jihwi,
    work::{Confirm, Mode, shorten},
};

const UNDOS: usize = 50;

/// CLI에 연결하거나 해제할 것
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wire {
    pub on: bool,
    pub providers: Vec<Provider>,
    pub program: String,
}

/// 버전만 다르면 같은 것으로 본다.
fn same(a: &Workflow, b: &Workflow) -> bool {
    let mut a = a.clone();
    a.version = b.version;
    a == *b
}

impl Flows {
    pub fn all_bots(&self) -> Vec<Bot> {
        let made = self.proposal.iter().flat_map(|p| p.bots.clone());
        let mut all: Vec<Bot> = made.collect();
        for bot in &self.bots {
            if !all.iter().any(|b| b.id == bot.id) {
                all.push(bot.clone());
            }
        }
        all
    }

    pub fn remember(&mut self, before: Workflow, after: Workflow) {
        if before != after {
            self.undo.push((before, after));
            let extra = self.undo.len().saturating_sub(UNDOS);
            self.undo.drain(..extra);
        }
    }

    /// 지금 모습으로 만든 마지막 변경. 밖에서 그사이 고쳤으면 되돌리지 않는다.
    fn undoable(&self) -> Option<usize> {
        let now = self.flow()?;
        self.undo.iter().rposition(|(_, after)| same(after, now))
    }
}

impl Jihwi {
    /// 고른 단계의 자리. 실행 기록에서는 고칠 수 없다.
    pub(crate) fn picked_step(&self) -> Option<usize> {
        if self.flows.history {
            return None;
        }
        match self.spot()? {
            Spot::Node(at) => Some(at),
            _ => None,
        }
    }

    pub(crate) fn picked_field(&self) -> Option<Field> {
        let (at, field) = (self.picked_step()?, self.flows.field?);
        self.flows.flow()?.fields(at).get(field).copied()
    }

    /// 단계를 고친다. 검사에 걸리면 아무것도 바뀌지 않는다.
    fn edit_steps<T>(&mut self, edit: impl FnOnce(&mut Workflow) -> Result<T>) -> Result<T> {
        let mut flow = self.flows.flow().context("고른 워크플로우가 없음")?.clone();
        let before = flow.steps.clone();
        let made = edit(&mut flow)?;
        if flow.steps != before {
            self.change_flow(
                |f| {
                    // 저장하지 않은 제안의 버전은 이미 올라 있다.
                    f.steps = flow.steps;
                },
                true,
            )?;
        }
        Ok(made)
    }

    fn pick_step(&mut self, at: usize) {
        let spots = self.spots();
        self.flows.spot = spots.iter().position(|s| *s == Spot::Node(at));
        self.reveal_spot();
    }

    pub(crate) fn step_fields(&mut self, down: isize) {
        let (Some(at), Some(field)) = (self.picked_step(), self.flows.field) else {
            return;
        };
        let last = self.flows.flow().map_or(0, |f| f.fields(at).len()) - 1;
        let field = field.saturating_add_signed(down).min(last);
        self.flows.field = Some(field);
        // 칸 앞에는 제목, 설명, 빈 줄이 있다.
        let before = 2 + self.spot_text().1.len();
        self.flows.detail.scroll_to_item(before + field);
    }

    /// 오른쪽 칸을 누름. 고른 칸을 다시 누르면 고친다.
    pub(crate) fn press_field(&mut self, at: usize, window: &Window, cx: &mut Context<Self>) {
        if self.flows.thinking.is_some() || self.picked_step().is_none() {
            return;
        }
        self.flows.want = Want::Edit;
        if self.flows.field == Some(at) {
            self.submit_flows("", window, cx);
        } else {
            self.flows.field = Some(at);
            self.clear_input(window, cx);
        }
        cx.notify();
    }

    /// 칸에서 `↩`. 글로 적는 칸은 입력줄에서 고치고, 나머지는 다음 값으로 바뀐다.
    pub(crate) fn enter_field(&mut self, field: Field, text: &str) -> Result<()> {
        let at = self.picked_step().context("고른 단계가 없음")?;
        if !field.typed() {
            anyhow::ensure!(text.is_empty(), "↩로 바꾸는 칸. 글을 지우고 누르세요");
            let bots = self.flows.all_bots();
            return self.edit_steps(|f| f.turn(at, field, &bots));
        }
        if text.is_empty() {
            self.flows.want = Want::Field(field);
            return Ok(());
        }
        self.write_field(field, text)
    }

    pub(crate) fn write_field(&mut self, field: Field, text: &str) -> Result<()> {
        let at = self.picked_step().context("고른 단계가 없음")?;
        self.edit_steps(|f| f.write(at, field, text))?;
        self.flows.want = Want::Edit;
        Ok(())
    }

    /// 입력줄에 고칠 글을 채운다.
    pub(crate) fn fill_field(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Want::Field(field), Some(at)) = (self.flows.want, self.picked_step()) else {
            return;
        };
        let text = self.flows.flow().map(|f| f.text(at, field));
        let text = text.unwrap_or_default();
        self.input
            .update(cx, |input, cx| input.set_text(&text, window, cx));
    }

    pub(crate) fn add_step(&mut self, text: &str) -> Result<()> {
        let after = self.picked_step().filter(|_| !self.flows.root);
        let at = self.edit_steps(|f| f.add(after, text))?;
        self.flows.want = Want::Edit;
        self.flows.root = false;
        self.flows.field = None;
        self.pick_step(at);
        Ok(())
    }

    /// 빈 곳을 두 번 누르면 앞 단계가 없는 단계를 더한다.
    pub(crate) fn start_step(&mut self, root: bool, window: &Window, cx: &mut Context<Self>) {
        if self.flows.flow().is_none() || self.flows.history || self.flows.thinking.is_some() {
            return;
        }
        self.flows.root = root;
        self.flows.field = None;
        self.flows.linking = None;
        self.flows.want = Want::Step;
        self.clear_input(window, cx);
        cx.notify();
    }

    /// 모델 없이 이름과 첫 단계만으로 만든다.
    pub(crate) fn add_blank(&mut self, text: &str) -> Result<()> {
        let (name, first) = text
            .split_once(':')
            .context("`<이름>: <첫 단계가 할 일>`로 적으세요. 예: `링크 점검: 깨진 링크를 찾아`")?;
        anyhow::ensure!(!name.trim().is_empty(), "이름이 없음");
        let taken = |id: &String| self.flows.list.iter().any(|f| f.id == *id);
        let id = (1..).map(|n| format!("flow-{n}")).find(|id| !taken(id));
        let id = id.unwrap_or_default();
        let mut flow = Workflow {
            name: name.trim().into(),
            ..Workflow::blank(&id, self.flow_folder())
        };
        flow.add(None, first)?;
        self.flows.library()?.save(&flow)?;
        self.flows.want = Want::Edit;
        self.reload_flows();
        self.flows.select_flow(&id);
        self.load_entries();
        self.pick_step(0);
        Ok(())
    }

    pub(crate) fn can_link(&self) -> bool {
        self.in_flows()
            && self.picked_step().is_some()
            && self.flows.want == Want::Edit
            && self.flows.thinking.is_none()
    }

    /// `⌘L`. 여기서 고른 단계 다음에 할 단계를 화살표로 고른다.
    pub(crate) fn start_link(&mut self, window: &Window, cx: &mut Context<Self>) {
        let key = self.picked_step().zip(self.flows.flow());
        self.flows.linking = key.map(|(at, f)| f.steps[at].key.clone());
        self.flows.field = None;
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn finish_link(&mut self) -> Result<()> {
        let key = self.flows.linking.clone().context("이을 단계가 없음")?;
        let to = self.picked_step().context("이을 단계를 고르세요")?;
        let from = self.flows.flow().and_then(|f| f.place(&key));
        self.link_steps(from.context("이을 단계가 사라짐")?, to)?;
        self.flows.linking = None;
        Ok(())
    }

    fn link_steps(&mut self, from: usize, to: usize) -> Result<()> {
        let flow = self.flows.flow().context("고른 워크플로우가 없음")?;
        let key = flow.steps.get(to).context("없는 단계")?.key.clone();
        let on = self.edit_steps(|f| f.link(from, to))?;
        // 앞뒤가 바뀌면 자리도 바뀐다.
        if let Some(at) = self.flows.flow().and_then(|f| f.place(&key)) {
            self.pick_step(at);
        }
        self.works.warning = Some(if on { "이음" } else { "끊음" }.into());
        Ok(())
    }

    /// 단계를 끌어 다른 단계에 놓음
    pub(crate) fn drop_step(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || self.flows.history || self.flows.thinking.is_some() {
            return;
        }
        self.flows.field = None;
        self.flows.want = Want::Edit;
        if let Err(e) = self.link_steps(from, to) {
            self.works.warning = Some(format!("{e:#}"));
        }
        cx.notify();
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.in_flows()
            && !self.flows.history
            && self.flows.thinking.is_none()
            && self.flows.undoable().is_some()
    }

    pub(crate) fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_undo() {
            return;
        }
        let Some(at) = self.flows.undoable() else {
            return;
        };
        let (before, after) = self.flows.undo.remove(at);
        let steps = before.steps != after.steps;
        let put = self.change_flow(
            |f| {
                let version = f.version;
                *f = before;
                f.version = version;
            },
            steps,
        );
        // 되돌린 것은 다시 되돌릴 거리로 남기지 않는다.
        self.flows.undo.truncate(at);
        self.flows.want = Want::Edit;
        self.flows.field = None;
        self.flows.linking = None;
        let last = self.spots().len().checked_sub(1);
        self.flows.spot = self.flows.spot.and_then(|s| Some(s.min(last?)));
        self.clear_input(window, cx);
        self.works.warning = Some(match put {
            Ok(()) => "되돌림".into(),
            Err(e) => format!("되돌리지 못함. {e:#}"),
        });
        cx.notify();
    }

    /// 다른 에이전트가 보낸 제안을 연다.
    pub(crate) fn open_offer(&mut self, at: usize) {
        if let Some((name, made)) = self.flows.offers.get(at).cloned() {
            self.flows.proposal = Some(made);
            self.flows.offered = Some(name);
            self.flows.spot = None;
        }
    }

    pub(crate) fn drop_offer(&mut self) -> Result<bool> {
        let name = match self.flows.item() {
            _ if self.flows.offered.is_some() => self.flows.offered.take(),
            Some(Item::Offer(at)) if self.flows.proposal.is_none() => {
                self.flows.offers.get(at).map(|(name, _)| name.clone())
            }
            _ => None,
        };
        let Some(name) = name else {
            return Ok(false);
        };
        self.flows.library()?.drop_proposal(&name)?;
        self.flows.proposal = None;
        self.flows.spot = None;
        self.reload_flows();
        self.flows.select(|_, _| false);
        self.load_entries();
        self.works.warning = Some("제안을 지움".into());
        Ok(true)
    }

    pub(crate) fn can_wire(&self) -> bool {
        self.in_flows() && self.flows.proposal.is_none() && self.flows.thinking.is_none()
    }

    /// 설치된 CLI를 살펴보고 무엇을 할지 보여 준 뒤 확인받는다.
    pub(crate) fn wire(&mut self, _: &Agents, _: &mut Window, cx: &mut Context<Self>) {
        if !self.can_wire() {
            return;
        }
        self.works.warning = Some("CLI의 연결을 살펴보는 중".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async { connect::status() }).await;
            this.update(cx, |this, cx| {
                this.ask_wire(&found);
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    pub(crate) fn ask_wire(&mut self, found: &[(Provider, bool)]) {
        if !self.can_wire() {
            return;
        }
        let program = std::env::current_exe().unwrap_or_default();
        let program = program.to_string_lossy().into_owned();
        let missing: Vec<Provider> = found.iter().filter(|f| !f.1).map(|f| f.0).collect();
        let on = !missing.is_empty();
        let providers = if on {
            missing
        } else {
            found.iter().map(|f| f.0).collect()
        };
        if providers.is_empty() {
            self.works.warning = Some("설치된 CLI를 찾지 못함".into());
            return;
        }
        self.works.warning = None;
        let home = std::env::home_dir().unwrap_or_default();
        let mut detail: Vec<String> = providers
            .iter()
            .map(|p| {
                let words = if on {
                    connect::words(*p, &shorten(&program)).join(" ")
                } else {
                    "mcp remove jihwi".into()
                };
                format!("{} {words}", p.name())
            })
            .collect();
        for file in connect::skill_files(&home) {
            let what = if on { "만들 스킬" } else { "지울 스킬" };
            detail.push(format!("{what}: {}", shorten(&file.display().to_string())));
        }
        if on {
            detail.push(
                "연결한 CLI는 워크플로우를 읽고, 고치자고 제안하고, 켜진 것을 시작할 수 있습니다. 제안은 여기서 저장해야 적용됩니다.".into(),
            );
        }
        self.works.mode = Mode::Confirm(Confirm {
            title: if on {
                "CLI에서 워크플로우를 고치게 연결"
            } else {
                "CLI와의 연결 해제"
            }
            .into(),
            detail,
            wire: Some(Wire {
                on,
                providers,
                program,
            }),
            ..Confirm::default()
        });
    }

    pub(crate) fn do_wire(&mut self, wire: Wire, cx: &mut Context<Self>) {
        self.works.mode = Mode::Flows;
        self.works.warning = Some("연결을 바꾸는 중".into());
        cx.spawn(async move |this, cx| {
            let work = move || {
                let home = std::env::home_dir().context("HOME이 없음")?;
                if wire.on {
                    connect::connect(&wire.providers, &wire.program, &home)?;
                    Ok("연결함. 새로 여는 세션부터 쓸 수 있음")
                } else {
                    connect::disconnect(&wire.providers, &home)?;
                    Ok("연결을 해제함")
                }
            };
            let done: Result<&str> = cx.background_spawn(async move { work() }).await;
            this.update(cx, |this, cx| {
                this.works.warning = Some(match done {
                    Ok(done) => done.into(),
                    Err(e) => format!("{e:#}"),
                });
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }
}
