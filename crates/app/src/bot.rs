//! 전체 세션에 대해 묻는 탭과 `@세션` 멘션 자동완성·전달.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use gpui::{Context, FontWeight, MouseButton, Role, ScrollHandle, Window, div, prelude::*, px};
use jihwi_core::{
    ledger,
    metrics::{format_bytes, format_cpu, format_since},
    model::ago_at,
    planner::Request,
    supervisor::{
        self, BotRole, BotTurn, MentionState, SessionBrief, build_tags, parse_mention,
        replace_mention_prefix, supervisor_prompt_with_ledger,
    },
};

use crate::{
    command::Bot,
    crew_map::is_group,
    frame::COLUMN,
    prose,
    theme::{Theme, color, state_label},
    view::{Detail, Jihwi, one_line, row},
    work::Mode,
};

const MAX_LOG: usize = 100;
const MAX_MENTIONS: usize = 8;

#[derive(Default)]
pub(crate) struct BotState {
    pub log: Vec<BotTurn>,
    pub thinking: Option<(String, Arc<AtomicBool>)>,
    pub scroll: ScrollHandle,
    /// 적은 `@태그`와 그때 그 태그가 가리킨 세션. 태그의 번호는 세션이 드나들면 밀린다.
    aimed: Option<(String, String)>,
}

impl BotState {
    pub fn push(&mut self, role: BotRole, text: String, at: i64) {
        self.log.push(BotTurn { role, text, at });
        if self.log.len() > MAX_LOG {
            let overflow = self.log.len() - MAX_LOG;
            self.log.drain(..overflow);
        }
        self.scroll.scroll_to_bottom();
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Jihwi {
    pub(crate) fn can_open_bot(&self) -> bool {
        (self.browsing() || self.on_page()) && !self.runs.editing_check()
    }

    pub(crate) fn bot_open(&self) -> bool {
        matches!(self.works.mode, Mode::Bot { .. })
    }

    pub(crate) fn stop_bot(&mut self) {
        if let Some((_, stop)) = self.bot.thinking.take() {
            stop.store(true, Ordering::Release);
        }
    }

    pub(crate) fn open_bot(&mut self, _: &Bot, window: &mut Window, cx: &mut Context<Self>) {
        // 봇 이름이나 역할을 적던 중이면 먼저 저장한다.
        if !self.can_open_bot() || self.in_crew() && !self.keep_field(window, cx) {
            return;
        }
        if !self.bot_open() && !self.leave_page(window, cx) {
            return;
        }
        if self.bot_open() {
            self.works.mode = Mode::Browse;
        } else {
            self.palette = None;
            self.detail = Detail::Closed;
            self.works.mode = Mode::Bot { pick: 0 };
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    /// `(address, tag, layout_index)` 목록. `orca-run` 묶음 노드는 뺀다.
    pub(crate) fn bot_sessions(&self) -> Vec<(String, String, usize)> {
        let items: Vec<(String, String, Option<String>)> = self
            .layout
            .nodes
            .iter()
            .filter(|p| !is_group(&p.node))
            .map(|p| {
                (
                    p.node.address.clone(),
                    p.node.label.clone(),
                    p.node.cwd.clone(),
                )
            })
            .collect();
        let tags = build_tags(&items);
        self.layout
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, p)| !is_group(&p.node))
            .filter_map(|(i, p)| {
                let tag = tags.get(&p.node.address)?.clone();
                Some((p.node.address.clone(), tag, i))
            })
            .collect()
    }

    pub(crate) fn mention_state(&self, cx: &Context<Self>) -> MentionState {
        parse_mention(self.input.read(cx).text())
    }

    pub(crate) fn mention_candidates(&self, raw: &str) -> Vec<(String, String, usize)> {
        let MentionState::Picking { query } = parse_mention(raw) else {
            return Vec::new();
        };
        self.bot_sessions()
            .into_iter()
            .filter(|(_, tag, idx)| {
                if query.is_empty() {
                    return true;
                }
                let node = &self.layout.nodes[*idx].node;
                tag.to_lowercase().contains(&query)
                    || node.label.to_lowercase().contains(&query)
                    || node
                        .cwd
                        .as_deref()
                        .is_some_and(|cwd| cwd.to_lowercase().contains(&query))
            })
            .take(MAX_MENTIONS)
            .collect()
    }

    pub(crate) fn step_bot_pick(&mut self, by: isize, cx: &Context<Self>) {
        let raw = self.input.read(cx).text().to_owned();
        let len = self.mention_candidates(&raw).len();
        if len == 0 {
            return;
        }
        if let Mode::Bot { pick } = &mut self.works.mode {
            *pick = (*pick).min(len - 1).saturating_add_signed(by).min(len - 1);
        }
    }

    pub(crate) fn reset_bot_pick(&mut self) {
        if let Mode::Bot { pick } = &mut self.works.mode {
            *pick = 0;
        }
    }

    /// 태그를 다 적은 순간의 세션을 기억한다.
    pub(crate) fn aim_mention(&mut self, text: &str) {
        let MentionState::Target { tag, .. } = parse_mention(text) else {
            self.bot.aimed = None;
            return;
        };
        let same = |t: &str| t.to_lowercase() == tag.to_lowercase();
        if self.bot.aimed.as_ref().is_some_and(|(t, _)| same(t)) {
            return;
        }
        let mut sessions = self.bot_sessions().into_iter();
        self.bot.aimed = sessions
            .find(|(_, t, _)| same(t))
            .map(|(address, tag, _)| (tag, address));
    }

    pub(crate) fn insert_session_mention(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, tag, _)) = self
            .bot_sessions()
            .into_iter()
            .find(|(a, _, _)| a == address)
        else {
            return;
        };
        let current = self.input.read(cx).text().to_owned();
        let next = replace_mention_prefix(&current, &tag);
        self.bot.aimed = Some((tag, address.to_owned()));
        self.input
            .update(cx, |input, cx| input.set_text(&next, window, cx));
        self.reset_bot_pick();
        cx.notify();
    }

    pub(crate) fn complete_bot_mention(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Mode::Bot { pick } = self.works.mode else {
            return false;
        };
        let raw = self.input.read(cx).text().to_owned();
        let candidates = self.mention_candidates(&raw);
        let Some((address, _, _)) = candidates.get(pick.min(candidates.len().saturating_sub(1)))
        else {
            return false;
        };
        let address = address.clone();
        self.insert_session_mention(&address, window, cx);
        true
    }

    pub(crate) fn submit_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.input.read(cx).text().to_owned();
        match parse_mention(&raw) {
            MentionState::Picking { .. } => {
                if !self.complete_bot_mention(window, cx) {
                    self.works.warning = Some("맞는 세션이 없습니다".into());
                    cx.notify();
                }
            }
            MentionState::Target { tag, message } => {
                if message.is_empty() {
                    return;
                }
                self.route_mention(&tag, message, window, cx);
            }
            MentionState::None => {
                let text = raw.trim().to_owned();
                if text.is_empty() {
                    return;
                }
                self.record_sent(&text);
                self.ask_supervisor(text, window, cx);
            }
        }
    }

    fn route_mention(
        &mut self,
        tag: &str,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.aim_mention(self.input.read(cx).text().to_owned().as_str());
        let aimed = self.bot.aimed.clone();
        let mut sessions = self.bot_sessions().into_iter();
        let found = aimed.and_then(|(tag, address)| {
            let (address, _, at) = sessions.find(|(a, _, _)| *a == address)?;
            Some((address, tag, at))
        });
        let Some((address, resolved_tag, idx)) = found else {
            self.works.warning = Some(format!("@{tag} 세션을 찾을 수 없음").into());
            cx.notify();
            return;
        };
        let is_own = self.record(&address).is_some();
        let can_resume = if !is_own {
            self.select(idx, window, cx);
            self.resumable().is_some()
        } else {
            false
        };
        if !is_own && !can_resume {
            self.bot.push(
                BotRole::System,
                format!("@{resolved_tag}는 다른 앱 세션이라 직접 보낼 수 없습니다"),
                now_secs(),
            );
            self.clear_input(window, cx);
            cx.notify();
            return;
        }
        let ledger_root = self.runs.ledger_root();
        let (delivered, packet) = ledger::prompt_or_packet(
            ledger_root.as_deref(),
            "mention",
            "bot",
            &address,
            &format!("@{resolved_tag} 지시"),
            None,
            &message,
        );
        if let Some(packet) = &packet {
            self.runs.record_packet(packet);
            self.runs.record_event(
                "mention_packet",
                "bot",
                &address,
                &format!("긴 @{} 지시 패킷화 ({})", resolved_tag, packet.id),
                &packet.file_path.display().to_string(),
            );
            self.runs.refresh_ledger_file();
        }
        if is_own && self.send_to_work(&address, &delivered, cx) {
            if packet.is_none() {
                self.runs
                    .record_event("mention", "bot", &address, &message, "");
                self.runs.refresh_ledger_file();
            }
            let shown = match &packet {
                Some(p) => format!("→ @{resolved_tag} (패킷 {}): {}", p.id, p.summary),
                None => format!("→ @{resolved_tag}: {message}"),
            };
            self.bot.push(BotRole::System, shown, now_secs());
            self.clear_input(window, cx);
            self.refresh(cx);
            cx.notify();
            return;
        }
        // 외부 세션은 기존 상세 선택 + 이어받기 흐름을 재사용한다.
        self.bot.push(
            BotRole::System,
            format!("→ @{resolved_tag} (이어받기 요청): {message}"),
            now_secs(),
        );
        self.clear_input(window, cx);
        self.take_over_and_send(delivered, window, cx);
        cx.notify();
    }

    fn ask_supervisor(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.bot.thinking.is_some() {
            self.works.warning = Some("아직 답하는 중입니다".into());
            cx.notify();
            return;
        }
        let Some(choice) = self.default_ai_choice() else {
            self.bot.push(
                BotRole::System,
                "답할 기본 AI 구독이 연결되어 있지 않습니다".into(),
                now_secs(),
            );
            self.clear_input(window, cx);
            cx.notify();
            return;
        };
        let history = self.bot.log.clone();
        self.bot.push(BotRole::User, text.clone(), now_secs());
        self.clear_input(window, cx);
        let sessions: Vec<SessionBrief> = self
            .bot_sessions()
            .into_iter()
            .map(|(address, tag, idx)| {
                let node = &self.layout.nodes[idx].node;
                let vital = self.vital(node);
                let metric = self.metrics.sessions.get(&address);
                let since = metric
                    .filter(|m| m.start_time > 0 || m.run_time > 0)
                    .map(|m| format_since(m.start_time, m.run_time));
                SessionBrief {
                    address: address.clone(),
                    tag,
                    label: one_line(&node.label),
                    agent: node.agent.clone(),
                    model: vital.model,
                    state: state_label(&node.state).to_owned(),
                    cwd: node.cwd.clone(),
                    cpu_percent: metric.map(|m| m.cpu_percent),
                    memory_bytes: metric.map(|m| m.memory_bytes),
                    since,
                    context_percent: vital
                        .usage
                        .and_then(|u| u.percent())
                        .map(|p| p.min(100) as u8),
                    trouble: self.troubles.get(&address).map(|t| t.advice()),
                }
            })
            .collect();
        let ledger_summary = self.runs.ledger_summary();
        let prompt = supervisor_prompt_with_ledger(
            self.metrics.host,
            &sessions,
            &history,
            &text,
            Some(&ledger_summary),
        );
        let effort = self
            .works
            .settings
            .effort
            .clone()
            .filter(|e| choice.efforts.contains(e))
            .or_else(|| choice.efforts.get(choice.default_effort()).cloned());
        let model_label = format!("{} {}", choice.provider.name(), choice.name);
        let req = Request {
            task: "감독 봇 답변".into(),
            cwd: std::env::temp_dir(),
            provider: choice.provider,
            model: choice.model,
            effort,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        self.bot.thinking = Some((model_label.clone(), stop));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { supervisor::ask(&req, &prompt, &stop_bg) })
                .await;
            this.update(cx, |this, cx| {
                this.bot.thinking = None;
                match result {
                    Ok(reply) => this.bot.push(BotRole::Bot, reply, now_secs()),
                    Err(e) => {
                        this.bot.push(
                            BotRole::System,
                            format!("{model_label} 응답 실패: {e:#}"),
                            now_secs(),
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn render_bot(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.bot_open() {
            return None;
        }
        let muted = color(theme.muted);
        let model_name = self
            .default_ai_choice()
            .map(|c| format!("{} {}", c.provider.name(), c.name))
            .unwrap_or_else(|| "연결된 구독 없음".into());
        let count = self.bot_sessions().len();
        let thinking = self.bot.thinking.as_ref().map(|(m, _)| m.clone());
        let empty = self.bot.log.is_empty() && thinking.is_none();
        let lines = self.bot.log.iter().enumerate();
        let lines = lines.map(|(at, turn)| match turn.role {
            BotRole::User => div()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(color(theme.selection))
                .child(turn.text.clone()),
            BotRole::Bot => div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(muted)
                        .child(format!("Jihwi · {}", ago_at(turn.at))),
                )
                .child(prose::render(
                    &format!("bot-{at}"),
                    &turn.text,
                    theme,
                    |_, _| None,
                )),
            BotRole::System => div()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .bg(color(theme.background))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(muted)
                .child(turn.text.clone()),
        });
        let title = div()
            .flex_none()
            .child(self.render_crew_back(theme, cx))
            .child(div().mt(px(6.0)).child(crate::crew::big("전체에 묻기")))
            .child(
                div()
                    .mt(px(2.0))
                    .text_color(color(theme.muted))
                    .child("모든 세션의 상태를 보고 질문에 답합니다. 보낼 때만 사용량을 씁니다."),
            );
        // 지도가 보이지 않으므로 바로 보낼 세션을 눌러서 고르게 한다.
        let targets: Vec<_> = self
            .bot_sessions()
            .into_iter()
            .take(MAX_MENTIONS)
            .enumerate()
            .map(|(i, (address, tag, at))| {
                let name = one_line(&self.layout.nodes[at].node.label);
                div()
                    .id(("bot-target", i))
                    .debug_selector(move || format!("bot-target-{i}"))
                    .role(Role::Button)
                    .aria_label(format!("@{tag}에 보내기"))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(color(theme.border))
                    .max_w(px(280.0))
                    .flex()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .hover(|el| el.bg(color(theme.selection)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.insert_session_mention(&address, window, cx);
                    }))
                    .child(
                        div()
                            .flex_none()
                            .text_color(color(theme.message))
                            .child(format!("@{tag}")),
                    )
                    .child(div().min_w_0().truncate().child(name))
            })
            .collect();
        Some(
            div()
                .id("bot-panel")
                .role(Role::Group)
                .aria_label("전체에 묻기")
                .flex_1()
                .min_w_0()
                .h_full()
                .px(px(32.0))
                .pt(px(28.0))
                .text_size(px(13.0))
                .line_height(px(20.0))
                .child(
                    div()
                        .size_full()
                        .max_w(px(COLUMN))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .child(title)
                        .child(
                            div()
                                .flex_none()
                                .mt(px(12.0))
                                .text_size(px(12.0))
                                .text_color(muted)
                                .child(format!("세션 {count}개를 봄 · 답하는 모델 {model_name}")),
                        )
                        .child(
                            div()
                                .id("bot-log")
                                .role(Role::Log)
                                .aria_label("전체에 묻기 대화")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&self.bot.scroll)
                                .py(px(16.0))
                                .flex()
                                .flex_col()
                                .gap(px(14.0))
                                .when(empty, |el| {
                                    el.child(
                                        div().text_color(muted).child(
                                            "예: 지금 멈춘 세션이 있어? 어느 작업부터 볼까?",
                                        ),
                                    )
                                    .when(
                                        !targets.is_empty(),
                                        |el| {
                                            el.child(
                                                div()
                                                    .mt(px(8.0))
                                                    .text_color(muted)
                                                    .child("세션에 바로 보내기"),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_wrap()
                                                    .gap(px(6.0))
                                                    .children(targets),
                                            )
                                        },
                                    )
                                })
                                .children(lines)
                                .when_some(thinking, |el, model| {
                                    el.child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(muted)
                                            .child(format!("{model} 답하는 중…")),
                                    )
                                }),
                        ),
                ),
        )
    }

    pub(crate) fn render_mention_popup(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let Mode::Bot { pick } = self.works.mode else {
            return None;
        };
        let raw = self.input.read(cx).text().to_owned();
        if !matches!(parse_mention(&raw), MentionState::Picking { .. }) {
            return None;
        }
        let candidates = self.mention_candidates(&raw);
        let active = pick.min(candidates.len().saturating_sub(1));
        let muted = color(theme.muted);
        let rows: Vec<_> = candidates
            .into_iter()
            .enumerate()
            .map(|(i, (address, tag, idx))| {
                let node = &self.layout.nodes[idx].node;
                let metric = self.metrics.sessions.get(&address);
                let res = metric
                    .map(|m| {
                        format!(
                            "{} · {}",
                            format_cpu(m.cpu_percent),
                            format_bytes(m.memory_bytes)
                        )
                    })
                    .unwrap_or_default();
                let selected = i == active;
                let addr = address.clone();
                div()
                    .id(("mention", i))
                    .role(Role::ListBoxOption)
                    .aria_label(format!("@{tag}, {}", one_line(&node.label)))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .when(selected, |el| el.bg(color(theme.selection)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.insert_session_mention(&addr, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color(theme.message))
                                    .child(format!("@{tag}")),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(one_line(&node.label)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(12.0))
                                    .text_color(muted)
                                    .child(state_label(&node.state).to_owned()),
                            )
                            .when(!res.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.0))
                                        .text_color(muted)
                                        .child(res),
                                )
                            }),
                    )
            })
            .collect();
        let empty = rows.is_empty();
        Some(
            div()
                .id("mention-popup")
                .role(Role::ListBox)
                .aria_label("세션 선택")
                .occlude()
                .w(px(520.0))
                .p(px(6.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(color(theme.border))
                .shadow_lg()
                .bg(color(theme.panel))
                .text_size(px(13.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .when(empty, |el| {
                    el.child(
                        row(theme, false)
                            .text_color(muted)
                            .child("맞는 세션이 없음"),
                    )
                })
                .children(rows),
        )
    }
}
