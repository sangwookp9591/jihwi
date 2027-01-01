//! 새 워크플로우를 만드는 방법과 더할 단계의 종류를 고르는 화면과 조작.

use anyhow::{Result, ensure};
use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use jihwi_core::{
    plan::Kind,
    workflow::{self, Drafted, Workflow},
};

use crate::{
    alert::Alert,
    flows::{Flows, Want},
    theme::{Theme, color},
    view::{Jihwi, MARGIN},
};

/// 새 워크플로우를 만드는 방법
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Way {
    #[default]
    Hand,
    Words,
    Example,
    Issue,
}

const WAYS: [Way; 4] = [Way::Hand, Way::Words, Way::Example, Way::Issue];
const KINDS: [Kind; 3] = [Kind::Agent, Kind::Command, Kind::Approval];

impl Way {
    pub fn name(self) -> &'static str {
        match self {
            Self::Hand => "직접 조립",
            Self::Words => "말로 만들기",
            Self::Example => "에러 대응 예시",
            Self::Issue => "이슈 처리 예시",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Hand => "이름을 짓고 단계를 하나씩 더합니다. 모델을 쓰지 않습니다.",
            Self::Words => "되풀이할 일을 적으면 모델이 단계와 봇을 그립니다.",
            Self::Example => "세 봇이 원인을 찾고 판정 봇이 복구할지 정합니다.",
            Self::Issue => "라벨이 붙은 GitHub 이슈를 고치고, 사람이 PR로 올립니다.",
        }
    }

    /// 오른쪽에 적는 순서
    pub fn guide(self) -> &'static str {
        match self {
            Self::Hand => {
                "1. 이름을 적고 ↩\n2. 첫 단계의 종류를 고르고 할 일을 적습니다. 이때부터 저장됩니다.\n3. 단계를 고르고 ⌘N을 누르면 다음 단계를 더합니다.\n4. 단계를 끌어 다른 단계에 놓으면 잇습니다."
            }
            Self::Words => {
                "1. 언제 무엇을 되풀이할지 적고 ↩\n2. 모델이 그린 것을 그래프로 봅니다.\n3. ↩로 저장하거나 더 고칠 것을 적습니다. 저장하기 전에는 남지 않습니다."
            }
            Self::Example | Self::Issue => {
                "1. ↩로 예시를 엽니다.\n2. 단계를 고르고 ↩를 누르면 직접 고칩니다.\n3. 목록으로 나와 ↩로 저장합니다."
            }
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Self::Hand => "워크플로우의 이름을 적고 ↩",
            Self::Words => "되풀이할 일을 적고 ↩. 예: 매일 아침 깨진 링크를 찾아 고치기",
            Self::Example | Self::Issue => "↩로 예시 열기",
        }
    }

    pub fn enter(self) -> &'static str {
        match self {
            Self::Hand => "조립 시작",
            Self::Words => "그리기",
            Self::Example | Self::Issue => "예시 보기",
        }
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Agent => "세션",
        Kind::Command => "명령",
        Kind::Approval => "승인",
    }
}

fn kind_about(kind: Kind) -> &'static str {
    match kind {
        Kind::Agent => "Claude, Codex, agy 중 하나가 일합니다",
        Kind::Command => "정해 둔 명령을 앱이 묻지 않고 실행합니다",
        Kind::Approval => "사람이 승인할 때까지 멈춥니다",
    }
}

pub(crate) fn kind_placeholder(kind: Kind) -> &'static str {
    match kind {
        Kind::Agent => "세션이 할 일을 적고 ↩. 예: 깨진 링크를 찾아 고쳐",
        Kind::Command => "실행할 명령을 적고 ↩. 예: cargo test",
        Kind::Approval => "사람에게 물을 말을 적고 ↩. 예: 배포할까요?",
    }
}

fn moved<T: Copy + PartialEq>(all: &[T], now: T, by: isize, around: bool) -> T {
    let at = all.iter().position(|v| *v == now).unwrap_or(0);
    let last = all.len() - 1;
    let next = if around {
        (at + 1) % all.len()
    } else {
        at.saturating_add_signed(by).min(last)
    };
    all[next]
}

impl Flows {
    /// 만드는 방법을 고르는 중인지. 아무것도 없을 때도 여기서 시작한다.
    pub fn making(&self) -> bool {
        self.thinking.is_none()
            && !self.history
            && (self.want == Want::New
                || (self.want == Want::Edit && self.proposal.is_none() && self.item().is_none()))
    }

    /// 이름만 지어 아직 저장할 수 없는 워크플로우가 있는지
    pub fn bare(&self) -> bool {
        self.proposal
            .as_ref()
            .is_some_and(|p| p.flow.steps.is_empty())
    }

    fn free_id(&self, base: &str) -> String {
        let taken = |id: &String| self.list.iter().any(|f| f.id == *id);
        let mut ids = (1..).map(|n| format!("{base}-{n}"));
        ids.find(|id| !taken(id)).unwrap_or_default()
    }

    /// 고르는 중인 것을 옮긴다. 고르는 화면이 아니면 false
    pub fn turn_choice(&mut self, by: isize, around: bool) -> bool {
        if self.making() {
            self.way = moved(&WAYS, self.way, by, around);
        } else if let Want::Step { kind, .. } = &mut self.want {
            *kind = moved(&KINDS, *kind, by, around);
        } else {
            return false;
        }
        true
    }
}

impl Jihwi {
    pub(crate) fn make_flow(&mut self, text: &str, cx: &mut Context<Self>) -> Result<()> {
        match self.flows.way {
            Way::Hand => {
                ensure!(!text.is_empty(), "이름을 먼저 적으세요");
                let id = self.flows.free_id("flow");
                self.flows.proposal = Some(Drafted {
                    flow: Workflow {
                        name: text.into(),
                        ..Workflow::blank(&id, self.flow_folder())
                    },
                    bots: Vec::new(),
                });
                self.flows.spot = None;
                self.flows.want = Want::first_step();
                Ok(())
            }
            Way::Words => {
                ensure!(!text.is_empty(), "되풀이할 일을 먼저 적으세요");
                self.draft_flow(text, true, cx)
            }
            Way::Example | Way::Issue => {
                ensure!(
                    text.is_empty(),
                    "예시는 적은 글을 쓰지 않음. 지우고 ↩를 누르세요"
                );
                self.offer_example();
                self.flows.spot = None;
                self.flows.want = Want::Edit;
                Ok(())
            }
        }
    }

    /// 입력줄에 적고 `↩`를 누른 것과 같다.
    pub fn enter_flow_text(&mut self, text: &str, window: &Window, cx: &mut Context<Self>) {
        self.submit_flows(text, window, cx);
    }

    fn offer_example(&mut self) {
        let folder = self.flow_folder();
        let key = folder.to_string_lossy().into_owned();
        let check = self.works.settings.folder_checks.get(&key);
        let check = check.map(String::as_str).unwrap_or_default();
        let mut made = match self.flows.way {
            Way::Issue => workflow::issue_example(folder, check),
            _ => workflow::example(folder, check),
        };
        if self.flows.list.iter().any(|f| f.id == made.flow.id) {
            made.flow.id = self.flows.free_id(&made.flow.id);
        }
        made.bots
            .retain(|b| !self.flows.bots.iter().any(|old| old.id == b.id));
        self.flows.proposal = Some(made);
    }

    /// 첫 단계를 더하면 저장할 수 있으므로 바로 저장한다.
    pub(crate) fn add_step(&mut self, kind: Kind, text: &str, root: bool) -> Result<()> {
        let after = self.picked_step().filter(|_| !root);
        let first = self.flows.bare();
        let at = self.edit_steps(|f| f.add(after, kind, text))?;
        self.flows.want = Want::Edit;
        self.flows.field = None;
        if first {
            self.keep_proposal()?;
            // 단계가 없는 모습으로는 되돌릴 수 없다.
            self.flows.undo.clear();
            self.works.warning = Some(Alert::info("저장함. ⌘N으로 다음 단계를 더하세요"));
        }
        self.pick_step(at);
        Ok(())
    }

    fn choice_rows<T: Copy + PartialEq + 'static>(
        &self,
        theme: Theme,
        rows: impl Iterator<Item = (T, &'static str, &'static str)>,
        now: T,
        pick: fn(&mut Self, T, &Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        rows.enumerate()
            .map(|(at, (value, name, about))| {
                let on = value == now;
                div()
                    .id(("flow-choice", at))
                    .role(Role::ListBoxOption)
                    .aria_label(SharedString::from(format!("{name}. {about}")))
                    .aria_selected(on)
                    .flex()
                    .flex_none()
                    .gap(px(10.0))
                    .mx(px(-10.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .when(on, |el| el.bg(color(theme.selection)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        pick(this, value, window, cx);
                        cx.notify();
                    }))
                    .child(div().flex_none().w(px(88.0)).child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(color(theme.muted))
                            .child(about),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// 가운데에 만드는 방법을, 단계를 더할 때는 그래프 위에 종류를 보인다.
    pub(crate) fn render_choices(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (title, note, save, stop, rows) = if self.flows.making() {
            let ways = WAYS.iter().map(|w| (*w, w.name(), w.about()));
            let pick = |this: &mut Self, way: Way, window: &Window, cx: &mut Context<Self>| {
                // 예시는 적을 것이 없으므로 고른 것을 다시 누르면 연다.
                if way == Way::Example && this.flows.way == way {
                    this.submit_flows("", window, cx);
                } else {
                    this.flows.way = way;
                }
            };
            let note = "어떻게 만들지 고르고 적으세요.".to_owned();
            let rows = self.choice_rows(theme, ways, self.flows.way, pick, cx);
            let stop = self.flows.want == Want::New;
            let save = self.flows.way.enter();
            ("새 워크플로우".to_owned(), note, save, stop, rows)
        } else if let Want::Step { root, kind } = self.flows.want {
            let flow = self.flows.flow()?;
            let before = self.picked_step().filter(|_| !root);
            let title = match before {
                _ if self.flows.bare() => "첫 단계".to_owned(),
                Some(at) => format!("‘{}’ 다음 단계", flow.steps[at].title),
                None => "바로 시작하는 단계".to_owned(),
            };
            let kinds = KINDS.iter().map(|k| (*k, kind_name(*k), kind_about(*k)));
            let pick = |this: &mut Self, picked: Kind, _: &Window, _: &mut Context<Self>| {
                if let Want::Step { kind, .. } = &mut this.flows.want {
                    *kind = picked;
                }
            };
            let note = "누가 할지 고르고 할 일을 적으세요.".to_owned();
            let rows = self.choice_rows(theme, kinds, kind, pick, cx);
            (title, note, "단계 더하기", true, rows)
        } else {
            return None;
        };
        Some(
            div()
                .id("flow-choices")
                .role(Role::ListBox)
                .aria_label(SharedString::from(title.clone()))
                .flex_none()
                .px(px(MARGIN))
                .pt(px(10.0))
                .pb(px(10.0))
                .flex()
                .flex_col()
                .when(!self.flows.making(), |el| {
                    el.border_b_1().border_color(color(theme.line))
                })
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(title),
                )
                .child(
                    div()
                        .pb(px(8.0))
                        .text_size(px(12.0))
                        .text_color(color(theme.muted))
                        .child(note),
                )
                .children(rows)
                .child(
                    div()
                        .max_w(px(560.0))
                        .pt(px(6.0))
                        .child(self.flow_field(save, stop, theme)),
                )
                .into_any_element(),
        )
    }
}
