//! 고른 설정을 누른 자리에서 고치는 오른쪽 칸. 시작하는 때는 요일과 시각을 눌러서 정한다.

use anyhow::Result;
use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, Role, SharedString, StyledText, Window, div,
    prelude::*, px,
};
use jihwi_core::{
    cron::Often,
    flowlog::Trials,
    hook::Auth,
    run::{Auto, Merging},
    workflow::{Ending, Trigger, Workflow},
};

use crate::{
    alert::Alert,
    command::{Delete, Dismiss, NewWork, Open, Verify},
    dialog::{Look, press, press_with},
    flow_view::auto_help,
    flows::{Spot, Want},
    theme::{Theme, color},
    view::Jihwi,
};

const WEEK: [(usize, &str); 7] = [
    (1, "월"),
    (2, "화"),
    (3, "수"),
    (4, "목"),
    (5, "금"),
    (6, "토"),
    (0, "일"),
];

/// 더할 수 있는 시작하는 때
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Start {
    Clock,
    Gap,
    Hook,
    Issue,
    After,
}

const STARTS: [(Start, &str, &str); 5] = [
    (Start::Clock, "정한 시각", "요일과 시각을 골라 시작합니다."),
    (
        Start::Gap,
        "일정한 간격",
        "5분에서 1시간까지 간격을 골라 되풀이합니다.",
    ),
    (
        Start::Hook,
        "웹훅",
        "Sentry, GitHub, 다른 서비스가 부르면 시작합니다.",
    ),
    (
        Start::Issue,
        "GitHub 이슈",
        "정한 라벨이 붙은 이슈를 하나씩 맡습니다. 끝나면 사람이 PR로 올립니다.",
    ),
    (
        Start::After,
        "다른 워크플로우 뒤",
        "앞의 워크플로우가 끝나면 시작합니다.",
    ),
];

type Act = Box<dyn Fn(&mut Jihwi, &mut Window, &mut Context<Jihwi>)>;

fn act(run: impl Fn(&mut Jihwi, &mut Window, &mut Context<Jihwi>) + 'static) -> Act {
    Box::new(run)
}

/// 백틱으로 감싼 말을 백틱 없이 도드라지게 보인다.
pub(crate) fn rich(text: &str, theme: Theme) -> StyledText {
    let mut plain = String::with_capacity(text.len());
    let mut marks = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('`') {
        // 짝이 없거나 비었거나 줄을 넘는 백틱은 글자 그대로 둔다.
        let word = after.split_once('`');
        let word = word.filter(|(word, _)| !word.is_empty() && !word.contains('\n'));
        plain.push_str(before);
        let Some((word, next)) = word else {
            plain.push('`');
            rest = after;
            continue;
        };
        let from = plain.len();
        plain.push_str(word);
        let style = HighlightStyle {
            font_weight: Some(FontWeight::MEDIUM),
            background_color: Some(color(theme.selection)),
            ..HighlightStyle::default()
        };
        marks.push((from..plain.len(), style));
        rest = next;
    }
    plain.push_str(rest);
    StyledText::new(plain).with_highlights(marks)
}

/// 하나를 고르는 작은 단추
fn chip(
    name: &str,
    on: bool,
    theme: Theme,
    cx: &Context<Jihwi>,
    act: impl Fn(&mut Jihwi, &mut Window, &mut Context<Jihwi>) + 'static,
) -> AnyElement {
    let label = SharedString::from(name.to_owned());
    let named = label.clone();
    div()
        .id(label.clone())
        .debug_selector(move || format!("tune-{named}"))
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_selected(on)
        .min_w(px(34.0))
        .px(px(8.0))
        .py(px(4.0))
        .flex()
        .justify_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(color(if on { theme.text } else { theme.line }))
        .when(on, |el| {
            el.bg(color(theme.selection))
                .font_weight(FontWeight::MEDIUM)
        })
        .cursor_pointer()
        .hover(|el| el.bg(color(theme.selection)))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            act(this, window, cx);
        }))
        .child(label)
        .into_any_element()
}

fn chips(id: &'static str, all: Vec<AnyElement>) -> gpui::Stateful<gpui::Div> {
    div().id(id).flex().flex_wrap().gap(px(4.0)).children(all)
}

pub(crate) fn part(name: &'static str, theme: Theme, body: impl IntoElement) -> AnyElement {
    div()
        .pt(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(color(theme.muted))
                .child(name),
        )
        .child(body)
        .into_any_element()
}

/// 이름과 설명이 있는 고를 것. 고른 것은 테두리로 보인다.
fn choice(
    name: impl Into<SharedString>,
    about: &str,
    on: bool,
    theme: Theme,
    cx: &Context<Jihwi>,
    act: impl Fn(&mut Jihwi, &mut Window, &mut Context<Jihwi>) + 'static,
) -> AnyElement {
    let name = name.into();
    let selector = format!("tune-{name}");
    div()
        .id(name.clone())
        .debug_selector(move || selector)
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{name}. {about}")))
        .aria_selected(on)
        .mt(px(8.0))
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(color(if on { theme.text } else { theme.line }))
        .when(on, |el| el.bg(color(theme.selection)))
        .cursor_pointer()
        .hover(|el| el.bg(color(theme.selection)))
        .on_click(cx.listener(move |this, _, window, cx| act(this, window, cx)))
        .child(div().font_weight(FontWeight::MEDIUM).child(name))
        .child(
            div()
                .pt(px(2.0))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(color(theme.muted))
                .child(rich(about, theme)),
        )
        .into_any_element()
}

pub(crate) fn row() -> gpui::Div {
    div().pt(px(16.0)).flex().flex_wrap().gap(px(8.0))
}

impl Jihwi {
    /// 입력칸이 아래 카드가 아니라 고치는 자리에 있는지
    pub(crate) fn field_in_flow(&self) -> bool {
        if !self.in_flows() || self.flows.thinking.is_some() {
            return false;
        }
        match self.flows.want {
            _ if self.flows.making() => true,
            Want::Step { .. } => self.flows.flow().is_some(),
            Want::Name => self.flows.flow().is_some() && !self.flows.history,
            Want::Field(field) => self.picked_field() == Some(field),
            Want::Secret => self.secret_here(),
            Want::Label => self.issue_here(),
            _ => false,
        }
    }

    /// 누른 자리의 입력칸과 단추
    pub(crate) fn flow_field(&self, save: &'static str, stop: bool, theme: Theme) -> gpui::Div {
        div()
            .pt(px(6.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(self.lifted_field(theme))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .when(stop, |el| {
                        el.child(press("취소", Look::Plain, true, theme, || {
                            Box::new(Dismiss)
                        }))
                    })
                    .child(press(save, Look::Main, true, theme, || Box::new(Open))),
            )
    }

    /// 고치던 칸을 저장하고 비운다. 저장하지 못하면 그대로 두고 false를 돌린다.
    pub(crate) fn keep_flow_field(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let kept = match self.flows.want {
            Want::Field(field) if self.field_in_flow() => {
                let text = self.input.read(cx).text().to_owned();
                let old = self.picked_step().zip(self.flows.flow());
                match old.map(|(at, flow)| flow.text(at, field)) {
                    Some(old) if old.trim() != text.trim() => self.write_field(field, &text),
                    _ => Ok(()),
                }
            }
            Want::Name if self.field_in_flow() => {
                let text = self.input.read(cx).text().to_owned();
                self.write_flow_name(&text)
            }
            Want::Label if self.field_in_flow() => {
                let text = self.input.read(cx).text().to_owned();
                self.write_label(&text)
            }
            Want::Field(_) | Want::Name | Want::Secret | Want::Label => Ok(()),
            Want::Edit => return true,
            // 저장할 곳이 없는 글은 말없이 지우지 않는다.
            _ if !self.input.read(cx).text().trim().is_empty() => Err(anyhow::anyhow!(
                "적던 글이 있음. ↩로 쓰거나 esc로 그만두세요"
            )),
            Want::Input | Want::Again(_) => {
                self.flows.want = Want::Edit;
                Ok(())
            }
            Want::Step { .. } | Want::New => Ok(()),
        };
        if let Err(e) = kept {
            self.works.warning = Some(Alert::from_error(&e));
            cx.notify();
            return false;
        }
        if matches!(self.flows.want, Want::Field(_) | Want::Name) {
            self.flows.want = Want::Edit;
        }
        self.clear_input(window, cx);
        true
    }

    /// 입력칸을 다른 글에 쓰기 전에 부른다. 아래에 적던 글이 있으면 덮어쓰지 않고 false를 돌린다.
    pub(crate) fn free_field(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.keep_flow_field(window, cx) {
            return false;
        }
        let free = self.input.read(cx).text().trim().is_empty();
        if !free {
            self.works.warning = Some("아래에 적던 글이 있음. ↩로 보내거나 esc로 지우세요".into());
            cx.notify();
        }
        free
    }

    pub(crate) fn flow_field_note(&self) -> &'static str {
        match self.flows.want {
            Want::Field(_) | Want::Secret | Want::Label => "오른쪽 칸에 적고 있습니다",
            _ => "위에 적고 있습니다",
        }
    }

    /// 고른 것과 상관없이 처음부터 시작할 준비를 한다.
    pub(crate) fn start_from_top(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.flows.proposal.is_none() && self.free_field(window, cx) {
            self.stop_editing();
            self.flows.spot = None;
            self.flows.want = Want::Input;
            self.clear_input(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn turn_whole_flow(&mut self, cx: &mut Context<Self>) {
        self.tune(cx, |f| f.enabled = !f.enabled);
    }

    pub(crate) fn write_flow_name(&mut self, text: &str) -> Result<()> {
        let name = text.trim();
        anyhow::ensure!(!name.is_empty(), "이름을 적으세요");
        if self.flows.flow().is_some_and(|f| f.name != name) {
            self.change_flow(|f| f.name = name.to_owned())?;
        }
        self.flows.want = Want::Edit;
        Ok(())
    }

    fn tune(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Workflow)) {
        self.works.warning = self
            .change_flow(change)
            .err()
            .map(|e| Alert::failed(format!("{e:#}")));
        cx.notify();
    }

    fn tune_trigger(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Trigger)) {
        if let Some(Spot::Trigger(at)) = self.spot() {
            self.tune(cx, |f| change(&mut f.triggers[at]));
        }
    }

    fn tune_often(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Often)) {
        self.tune_trigger(cx, |trigger| {
            if let Trigger::Schedule { cron, .. } = trigger {
                let mut often = Often::read(cron).unwrap_or_default();
                change(&mut often);
                *cron = often.cron();
            }
        });
    }

    /// 서명하는 쪽이 바뀌면 예전 비밀값은 맞지 않으므로 지운다.
    fn tune_auth(&mut self, to: Auth, cx: &mut Context<Self>) {
        let now = match (self.spot(), self.flows.flow()) {
            (Some(Spot::Trigger(at)), Some(flow)) => match flow.triggers.get(at) {
                Some(Trigger::Webhook { auth, .. }) => *auth,
                _ => return,
            },
            _ => return,
        };
        if now == to {
            return;
        }
        let had = self
            .flows
            .flow()
            .is_some_and(|f| self.flows.has_secret(&f.id));
        self.flows.want = Want::Edit;
        self.tune_trigger(cx, |trigger| {
            let on = trigger.on();
            if let Some(mut made) = Trigger::from_words(match to {
                Auth::Token => "웹훅",
                Auth::Sentry => "웹훅 sentry",
                Auth::Github => "웹훅 github",
            }) {
                if made.on() != on {
                    made.flip();
                }
                *trigger = made;
            }
        });
        if self.works.warning.is_some() || self.flows.proposal.is_some() {
            return;
        }
        if had {
            self.works.warning = Some(Alert::info("보내는 쪽이 바뀌어 예전 비밀값을 지움"));
        }
    }

    pub(crate) fn add_start(&mut self, start: Start, cx: &mut Context<Self>) {
        let Some(flow) = self.flows.flow() else {
            return;
        };
        let enabled = flow.enabled;
        let made = match start {
            Start::Clock => Some(Trigger::Schedule {
                cron: Often::default().cron(),
                on: true,
                late: true,
            }),
            Start::Gap => Some(Trigger::Schedule {
                cron: Often::Every(30).cron(),
                on: true,
                late: true,
            }),
            Start::Hook => match flow.webhook() {
                Some(_) => {
                    self.works.warning = Some("웹훅은 워크플로우마다 하나만 둡니다".into());
                    None
                }
                None => Trigger::from_words("웹훅"),
            },
            Start::Issue => {
                let had = flow
                    .triggers
                    .iter()
                    .any(|t| matches!(t, Trigger::Issue { .. }));
                if had {
                    self.works.warning = Some("GitHub 이슈는 워크플로우마다 하나만 둡니다".into());
                }
                Trigger::from_words("이슈").filter(|_| !had)
            }
            Start::After => {
                let other = self.flows.list.iter().find(|f| f.id != flow.id);
                if other.is_none() {
                    self.works.warning = Some("앞에 둘 다른 워크플로우가 없음".into());
                }
                other.map(|other| Trigger::After {
                    workflow: other.id.clone(),
                    ending: Ending::default(),
                    on: true,
                })
            }
        };
        if let Some(mut made) = made {
            // 켜진 워크플로우에 바로 켜서 더하면 고르는 사이에 시작할 수 있다.
            if enabled {
                made.flip();
            }
            let at = flow.triggers.len();
            self.tune(cx, |f| f.triggers.push(made));
            if self.works.warning.is_none() {
                let mut spots = self.spots().into_iter();
                self.flows.spot = spots.position(|s| s == Spot::Trigger(at));
                self.reveal_spot();
                if enabled {
                    self.works.warning = Some(Alert::info("꺼 둔 채로 더함. 고른 뒤 켜세요"));
                }
            }
        }
        cx.notify();
    }

    /// 글로 적지 않는 단계의 칸에서 고를 값
    pub(crate) fn render_options(
        &self,
        at: usize,
        field: jihwi_core::edit::Field,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let bots = self.flows.all_bots();
        let (names, now) = self.flows.flow()?.options(at, field, &bots);
        let why = match field {
            jihwi_core::edit::Field::When => {
                "앞 단계의 ‘고를 말’을 먼저 적으면 조건을 고를 수 있습니다."
            }
            _ => "아직 봇이 없습니다. 봇 화면에서 만들면 여기서 고를 수 있습니다.",
        };
        if names.len() < 2 && (field == jihwi_core::edit::Field::When || now == Some(0)) {
            let note = div()
                .pt(px(4.0))
                .text_size(px(12.0))
                .text_color(color(theme.muted))
                .child(why);
            return Some(note.into_any_element());
        }
        let all = names.into_iter().enumerate().map(|(to, name)| {
            chip(&name, now == Some(to), theme, cx, move |this, _, cx| {
                let bots = this.flows.all_bots();
                let done = this.edit_steps(|f| f.choose(at, field, to, &bots));
                this.works.warning = done.err().map(|e| Alert::failed(format!("{e:#}")));
                cx.notify();
            })
        });
        Some(
            chips("flow-options", all.collect())
                .pt(px(6.0))
                .into_any_element(),
        )
    }

    /// 시험 운영이 무엇인지와 지금까지의 결과
    fn trial_text(&self) -> String {
        let about = "합치기는 사람이 하고, 앱이라면 합쳤을지를 실행 기록에 남깁니다. 앱에 맡기기 전에 써 보세요.";
        let made = Trials::count(&self.flows.entries);
        if made == Trials::default() {
            return about.into();
        }
        let dropped = match made.dropped {
            0 => String::new(),
            dropped => format!("(그 가운데 사람이 버린 것 {dropped}번)"),
        };
        format!(
            "{about} 지금까지 합쳤을 것 {}번{dropped}, 사람에게 넘겼을 것 {}번.",
            made.would, made.held
        )
    }

    /// 고른 설정을 눌러서 고치는 것들
    pub(crate) fn render_setting(&self, theme: Theme, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(flow) = self.flows.flow() else {
            return Vec::new();
        };
        if self.flows.history || self.flows.making() || self.flows.thinking.is_some() {
            return Vec::new();
        }
        match self.spot() {
            Some(Spot::Auto) => [Auto::Ask, Auto::Edits, Auto::Commands]
                .into_iter()
                .map(|auto| {
                    let on = auto == flow.auto;
                    choice(
                        auto.label(),
                        auto_help(auto),
                        on,
                        theme,
                        cx,
                        move |t, _, cx| t.tune(cx, |f| f.auto = auto),
                    )
                })
                .collect(),
            Some(Spot::Merge) => [
                (
                    Merging::Person,
                    "사람이 합침",
                    "모두 끝나면 바뀐 것을 보고 사람이 합칩니다.".to_owned(),
                ),
                (Merging::Trial, "시험 운영", self.trial_text()),
                (
                    Merging::App,
                    "모두 확인되면 앱이 합침",
                    "완료 명령이 성공하고 필요한 검토를 받은 결과만 원래 브랜치에 합칩니다. 하나라도 확인하지 못했거나 `.github`처럼 검사를 정하는 파일을 고쳤으면 사람을 기다립니다.".to_owned(),
                ),
            ]
            .into_iter()
            .map(|(merge, name, about)| {
                let on = merge == flow.merge;
                choice(name, &about, on, theme, cx, move |t, _, cx| {
                    t.tune(cx, |f| f.merge = merge)
                })
            })
            .collect(),
            Some(Spot::Bots) => {
                let id = flow.id.clone();
                let bots = self.flows.bots.iter();
                bots.map(|bot| {
                    let on = bot.workflows.contains(&id);
                    let about = match self.works.settings.groups.get(&bot.id) {
                        Some(group) if !group.is_empty() => self.group_text(group),
                        _ => "아직 맡은 세션이 없음. 봇 화면에서 고르세요.".into(),
                    };
                    let (bot, id) = (bot.id.clone(), id.clone());
                    let name = self.bot_name(&bot);
                    choice(name, &about, on, theme, cx, move |t, _, cx| {
                        t.turn_handler(&bot, &id, cx)
                    })
                })
                .collect()
            }
            Some(Spot::Add) => STARTS
                .into_iter()
                .map(|(start, name, about)| {
                    choice(name, about, false, theme, cx, move |t, _, cx| {
                        t.add_start(start, cx)
                    })
                })
                .collect(),
            None if !flow.steps.is_empty() => self.render_ahead(flow, theme, cx),
            Some(Spot::Trigger(at)) => self.render_trigger(&flow.triggers[at], theme, cx),
            Some(Spot::Node(_)) => vec![
                row()
                    .child(press("다음 단계 더하기", Look::Plain, true, theme, || {
                        Box::new(NewWork)
                    }))
                    .child(press("단계 지우기", Look::Plain, true, theme, || {
                        Box::new(Delete)
                    }))
                    .into_any_element(),
            ],
            _ => Vec::new(),
        }
    }

    /// 켜기 전에 볼 것. 어느 길로 가는지와 고칠 만한 곳, 앞 버전
    fn render_ahead(&self, flow: &Workflow, theme: Theme, cx: &Context<Self>) -> Vec<AnyElement> {
        const SHOWN: usize = 6;
        let line = |text: String, ink: u32| {
            div()
                .pt(px(6.0))
                .line_height(px(19.0))
                .text_color(color(ink))
                .child(rich(&text, theme))
                .into_any_element()
        };
        let mut rows = Vec::new();
        match self.rehearsed(flow) {
            Err(e) => rows.push(line(e, theme.danger)),
            Ok(made) => {
                let title = |at: usize| flow.steps[at].title.clone();
                for (at, note) in &made.notes {
                    rows.push(line(format!("{}: {note}", title(*at)), theme.attention));
                }
                for path in made.paths.iter().take(SHOWN) {
                    let picks = path.picks.iter();
                    let picks: Vec<_> = picks
                        .map(|(at, pick)| format!("{} → {pick}", title(*at)))
                        .collect();
                    let name = match picks.is_empty() {
                        true => "처음부터 끝까지".to_owned(),
                        false => picks.join(", "),
                    };
                    let waits = match path.waits {
                        0 => String::new(),
                        n => format!(", 사람 승인 {n}번"),
                    };
                    let (steps, calls) = (path.steps.len(), path.calls);
                    let sum = format!("{steps}단계, 모델 {calls}번{waits}");
                    let cell = div()
                        .pt(px(8.0))
                        .child(div().line_height(px(19.0)).child(name))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(color(theme.muted))
                                .child(sum),
                        );
                    rows.push(cell.into_any_element());
                }
                if made.cut || made.paths.len() > SHOWN {
                    let more = "갈림길이 많아 일부만 보입니다.".to_owned();
                    rows.push(line(more, theme.muted));
                }
            }
        }
        let rows = div()
            .id("flow-ahead")
            .debug_selector(|| "flow-ahead".into())
            .children(rows);
        let mut all = vec![part("미리 돌려 보기", theme, rows.into_any_element())];
        let old = self.flows.kept.iter().take(SHOWN).map(|old| {
            let version = old.version;
            let name = format!("v{version} · {}단계", old.steps.len());
            chip(&name, false, theme, cx, move |t, window, cx| {
                if t.keep_flow_field(window, cx) {
                    t.restore_flow(version, cx);
                }
            })
        });
        let old: Vec<_> = old.collect();
        if !old.is_empty() && self.flows.proposal.is_none() {
            all.push(part("앞 버전으로 되돌리기", theme, chips("versions", old)));
        }
        all
    }

    fn render_trigger(
        &self,
        trigger: &Trigger,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = match trigger {
            Trigger::Schedule { cron, late, .. } => {
                let mut rows = self.render_often(cron, theme, cx);
                let kinds = [(true, "켜면 한 번 하기"), (false, "거르기")];
                let kinds = kinds.into_iter().map(|(to, name)| {
                    chip(name, *late == to, theme, cx, move |t, _, cx| {
                        t.tune_trigger(cx, |now| {
                            if let Trigger::Schedule { late, .. } = now {
                                *late = to;
                            }
                        })
                    })
                });
                let kinds = chips("late", kinds.collect());
                rows.push(part("앱이 꺼져 있어 놓친 때", theme, kinds));
                rows
            }
            Trigger::After {
                workflow, ending, ..
            } => {
                let here = self.flows.flow().map(|f| f.id.clone());
                let others = self
                    .flows
                    .list
                    .iter()
                    .filter(|f| Some(&f.id) != here.as_ref());
                let others = others.map(|f| {
                    let id = f.id.clone();
                    chip(&f.name, f.id == *workflow, theme, cx, move |t, _, cx| {
                        t.tune_trigger(cx, |now| {
                            if let Trigger::After { workflow, .. } = now {
                                workflow.clone_from(&id);
                            }
                        })
                    })
                });
                let endings = [
                    (Ending::Passed, "성공하면"),
                    (Ending::Failed, "실패하면"),
                    (Ending::Any, "끝나면"),
                ];
                let endings = endings.into_iter().map(|(to, name)| {
                    chip(name, *ending == to, theme, cx, move |t, _, cx| {
                        t.tune_trigger(cx, |now| {
                            if let Trigger::After { ending, .. } = now {
                                *ending = to;
                            }
                        })
                    })
                });
                vec![
                    part("앞의 워크플로우", theme, chips("before", others.collect())),
                    part(
                        "어떻게 끝났을 때",
                        theme,
                        chips("ending", endings.collect()),
                    ),
                ]
            }
            Trigger::Webhook { auth, .. } => self.render_hook(*auth, theme, cx),
            Trigger::Issue { label, .. } => self.render_issue(label, theme, cx),
        };
        let turn = if trigger.on() { "끄기" } else { "켜기" };
        let look = if trigger.on() {
            Look::Plain
        } else {
            Look::Main
        };
        rows.push(
            row()
                .child(press(turn, look, true, theme, || Box::new(Verify)))
                .child(press("지우기", Look::Plain, true, theme, || {
                    Box::new(Delete)
                }))
                .into_any_element(),
        );
        rows
    }

    fn render_hook(&self, auth: Auth, theme: Theme, cx: &Context<Self>) -> Vec<AnyElement> {
        let from = [
            (Auth::Token, "토큰"),
            (Auth::Sentry, "Sentry"),
            (Auth::Github, "GitHub"),
        ];
        let from = from.into_iter().map(|(to, name)| {
            chip(name, auth == to, theme, cx, move |t, window, cx| {
                if t.keep_flow_field(window, cx) {
                    t.tune_auth(to, cx);
                }
            })
        });
        let mut rows = vec![part("보내는 쪽 확인", theme, chips("auth", from.collect()))];
        if self.flows.proposal.is_some() {
            return rows;
        }
        if self.flows.want == Want::Secret {
            let name = match auth {
                Auth::Sentry => "비밀값 (Sentry의 Client Secret)",
                _ => "보내는 서비스의 비밀값",
            };
            rows.push(part(name, theme, self.flow_field("저장", true, theme)));
            return rows;
        }
        let known = self
            .flows
            .flow()
            .is_some_and(|f| self.flows.has_secret(&f.id));
        let copy = if auth == Auth::Token {
            "호출 예시 복사"
        } else {
            "주소 복사"
        };
        let secret = act(|t, window, cx| {
            if t.free_field(window, cx) {
                t.flows.want = Want::Secret;
            }
            cx.notify();
        });
        rows.push(
            row()
                .when(known || auth == Auth::Token, |el| {
                    el.child(press(copy, Look::Plain, true, theme, || Box::new(Open)))
                })
                .when(auth != Auth::Token, |el| {
                    let (name, look) = match known {
                        true => ("비밀값 바꾸기", Look::Plain),
                        false => ("비밀값 정하기", Look::Main),
                    };
                    el.child(press_with(
                        name,
                        look,
                        true,
                        theme,
                        cx.listener(move |this, _, window, cx| secret(this, window, cx)),
                    ))
                })
                .into_any_element(),
        );
        rows
    }

    fn render_often(&self, cron: &str, theme: Theme, cx: &Context<Self>) -> Vec<AnyElement> {
        let often = Often::read(cron);
        let gap = matches!(often, Some(Often::Every(_)));
        let mut rows = Vec::new();
        if often.is_none() {
            let note = format!("직접 적은 일정 `{cron}`입니다. 아래에서 고르면 바뀝니다.");
            let note = div()
                .pt(px(10.0))
                .text_color(color(theme.muted))
                .child(rich(&note, theme));
            rows.push(note.into_any_element());
        }
        let kinds = [(false, "정한 시각"), (true, "일정한 간격")];
        let kinds = kinds.into_iter().map(|(to, name)| {
            let on = often.is_some() && gap == to;
            chip(name, on, theme, cx, move |t, _, cx| {
                t.tune_often(cx, |often| {
                    *often = match to {
                        _ if on => return,
                        true => Often::Every(30),
                        false => Often::default(),
                    }
                })
            })
        });
        rows.push(part("되풀이", theme, chips("often", kinds.collect())));
        match often {
            Some(Often::Every(now)) => {
                let gaps = Often::GAPS.into_iter().map(|gap| {
                    chip(
                        &format!("{gap}분"),
                        gap == now,
                        theme,
                        cx,
                        move |t, _, cx| t.tune_often(cx, |often| *often = Often::Every(gap)),
                    )
                });
                rows.push(part("간격", theme, chips("gaps", gaps.collect())));
            }
            Some(Often::Days { days, hour, minute }) => {
                let sets = [
                    ("매일", [true; 7]),
                    ("평일", [false, true, true, true, true, true, false]),
                    ("주말", [true, false, false, false, false, false, true]),
                ];
                let sets = sets.into_iter().map(|(name, set)| {
                    chip(name, days == set, theme, cx, move |t, _, cx| {
                        t.tune_often(cx, |often| {
                            if let Often::Days { days, .. } = often {
                                *days = set;
                            }
                        })
                    })
                });
                let week = WEEK.into_iter().map(|(day, name)| {
                    chip(name, days[day], theme, cx, move |t, _, cx| {
                        t.tune_often(cx, |often| {
                            if let Often::Days { days, .. } = often {
                                let mut next = *days;
                                next[day] = !next[day];
                                // 요일이 하나도 없으면 시작할 때가 없다.
                                if next.contains(&true) {
                                    *days = next;
                                }
                            }
                        })
                    })
                });
                rows.push(part(
                    "요일",
                    theme,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(chips("day-sets", sets.collect()))
                        .child(chips("week", week.collect())),
                ));
                let hours = (0..24_u8).map(|to| {
                    chip(
                        &format!("{to}시"),
                        to == hour,
                        theme,
                        cx,
                        move |t, _, cx| {
                            t.tune_often(cx, |often| {
                                if let Often::Days { hour, .. } = often {
                                    *hour = to;
                                }
                            })
                        },
                    )
                });
                let hours = hours.map(|chip| div().w(px(46.0)).flex().flex_col().child(chip));
                let hours = hours.map(IntoElement::into_any_element).collect();
                rows.push(part("시", theme, chips("hours", hours)));
                let mut minutes: Vec<u8> = (0..60).step_by(10).collect();
                if !minutes.contains(&minute) {
                    minutes.push(minute);
                    minutes.sort_unstable();
                }
                let minutes = minutes.into_iter().map(|to| {
                    chip(
                        &format!("{to:02}분"),
                        to == minute,
                        theme,
                        cx,
                        move |t, _, cx| {
                            t.tune_often(cx, |often| {
                                if let Often::Days { minute, .. } = often {
                                    *minute = to;
                                }
                            })
                        },
                    )
                });
                rows.push(part("분", theme, chips("minutes", minutes.collect())));
            }
            None => {}
        }
        rows
    }
}
