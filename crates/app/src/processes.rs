//! PC 전체 프로세스의 CPU·메모리 사용량을 보고 세션으로 이동하는 화면

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use gpui::{Context, FontWeight, Role, Window, div, prelude::*, px};
use jihwi_core::{
    metrics::{
        self, ProcessEntry, diagnose_prompt, format_bytes, format_cpu, format_duration,
        format_memory_pair,
    },
    model::ago_at,
    planner::Request,
    routing::{Duty, Need},
    session::Choice,
    supervisor::BotRole,
};

use crate::{
    command::Processes,
    theme::{Theme, color},
    view::{Jihwi, popup, row},
    work::Mode,
};

const SHOWN: usize = 100;
const HIGH_PROC_CPU: f32 = 100.0;
const HIGH_PROC_MEM: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessSort {
    Cpu,
    Memory,
    /// 프로세스가 아니라 디스크를 차지하는 빌드 결과
    Builds,
}

impl ProcessSort {
    fn toggled(self) -> Self {
        match self {
            Self::Cpu => Self::Memory,
            Self::Memory => Self::Builds,
            Self::Builds => Self::Cpu,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU 순",
            Self::Memory => "메모리 순",
            Self::Builds => "빌드 결과",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) enum Diagnosis {
    #[default]
    Idle,
    Running {
        model: String,
        stop: Arc<AtomicBool>,
    },
    Ready {
        summary: String,
        model: String,
        at: i64,
    },
    Failed {
        message: String,
        model: String,
    },
}

impl Jihwi {
    pub fn processes_open(&self) -> bool {
        matches!(self.works.mode, Mode::Processes { .. })
    }

    pub(crate) fn clear_processes(&mut self) {
        self.metrics.processes.clear();
        self.metrics.processes.shrink_to_fit();
    }

    pub(crate) fn stop_diagnosis(&mut self) {
        if let Diagnosis::Running { stop, .. } = &self.diagnosis {
            stop.store(true, Ordering::Release);
        }
    }

    pub(crate) fn default_ai_choice(&self) -> Option<Choice> {
        if let Some(choice) = self.default_choice()
            && self.works.settings.connected(choice.provider)
        {
            return Some(choice.clone());
        }
        self.choose_by_rule(&Need::from(Duty::T1Facts))
            .or_else(|| self.usable_models().into_iter().next())
    }

    pub(crate) fn trigger_diagnosis(&mut self, cx: &mut Context<Self>) {
        if matches!(self.diagnosis, Diagnosis::Running { .. }) {
            return;
        }
        if self.metrics.processes.is_empty() {
            return;
        }
        let (top_cpu, top_mem) = metrics::top_by_cpu_and_mem(&self.metrics.processes, 10);
        self.run_diagnosis(top_cpu, top_mem, cx);
    }

    fn run_diagnosis(
        &mut self,
        top_cpu: Vec<ProcessEntry>,
        top_mem: Vec<ProcessEntry>,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self.default_ai_choice() else {
            self.diagnosis = Diagnosis::Failed {
                message: "요약할 기본 AI 구독이 연결되어 있지 않음".into(),
                model: String::new(),
            };
            cx.notify();
            return;
        };
        let mut sessions: Vec<(String, metrics::ProcMetrics)> = self
            .layout
            .nodes
            .iter()
            .filter_map(|n| {
                let m = self.metrics.sessions.get(&n.node.address)?;
                let label = n
                    .node
                    .label
                    .lines()
                    .next()
                    .unwrap_or(&n.node.address)
                    .to_owned();
                Some((label, *m))
            })
            .collect();
        sessions.sort_by(|a, b| b.1.cpu_percent.total_cmp(&a.1.cpu_percent));
        sessions.truncate(8);
        let prompt = diagnose_prompt(self.metrics.host, &top_cpu, &top_mem, &sessions);
        let effort = self
            .works
            .settings
            .effort
            .clone()
            .filter(|e| choice.efforts.contains(e))
            .or_else(|| choice.efforts.get(choice.default_effort()).cloned());
        let model_label = format!("{} {}", choice.provider.name(), choice.name);
        let req = Request {
            task: "PC 자원 원인 요약".into(),
            cwd: std::env::temp_dir(),
            provider: choice.provider,
            model: choice.model,
            effort,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        self.diagnosis = Diagnosis::Running {
            model: model_label.clone(),
            stop,
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { metrics::diagnose(&req, &prompt, &stop_bg) })
                .await;
            this.update(cx, |this, cx| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                this.diagnosis = match result {
                    Ok(summary) => {
                        this.bot.push(
                            BotRole::System,
                            format!("[원인 요약 · {model_label}]\n{summary}"),
                            now,
                        );
                        Diagnosis::Ready {
                            summary,
                            model: model_label,
                            at: now,
                        }
                    }
                    Err(e) => Diagnosis::Failed {
                        message: format!("요약 실패: {e:#}"),
                        model: model_label,
                    },
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn can_open_processes(&self) -> bool {
        (self.on_page()
            || matches!(
                self.works.mode,
                Mode::Browse | Mode::Run | Mode::Runs | Mode::Processes { .. }
            ))
            && !self.runs.editing_check()
    }

    pub(crate) fn open_processes(
        &mut self,
        _: &Processes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_processes() || !self.leave_page(window, cx) {
            return;
        }
        if matches!(self.works.mode, Mode::Processes { .. }) {
            self.works.mode = Mode::Browse;
            self.clear_processes();
        } else {
            self.palette = None;
            self.works.mode = Mode::Processes {
                row: 0,
                sort: ProcessSort::Cpu,
            };
        }
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn process_sort(&self) -> Option<ProcessSort> {
        match self.works.mode {
            Mode::Processes { sort, .. } => Some(sort),
            _ => None,
        }
    }

    pub(crate) fn filtered_processes(&self) -> Vec<&ProcessEntry> {
        let sort = self.process_sort();
        let Some(sort) = sort.filter(|s| *s != ProcessSort::Builds) else {
            return Vec::new();
        };
        let query = self.input_query();
        let mut list: Vec<&ProcessEntry> = self
            .metrics
            .processes
            .iter()
            .filter(|entry| {
                if query.is_empty() {
                    return true;
                }
                let pid = entry.pid.to_string();
                if entry.name.to_lowercase().contains(query) || pid.contains(query) {
                    return true;
                }
                entry
                    .session
                    .as_deref()
                    .and_then(|addr| self.layout.position(addr))
                    .is_some_and(|i| {
                        self.layout.nodes[i]
                            .node
                            .label
                            .to_lowercase()
                            .contains(query)
                    })
            })
            .collect();
        match sort {
            ProcessSort::Cpu => list.sort_by(|a, b| {
                b.cpu_percent
                    .total_cmp(&a.cpu_percent)
                    .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                    .then_with(|| a.pid.cmp(&b.pid))
            }),
            ProcessSort::Memory => list.sort_by(|a, b| {
                b.memory_bytes
                    .cmp(&a.memory_bytes)
                    .then_with(|| b.cpu_percent.total_cmp(&a.cpu_percent))
                    .then_with(|| a.pid.cmp(&b.pid))
            }),
            ProcessSort::Builds => {}
        }
        list.truncate(SHOWN);
        list
    }

    pub(crate) fn selected_process_has_session(&self) -> bool {
        let Mode::Processes { row, .. } = self.works.mode else {
            return false;
        };
        self.filtered_processes()
            .get(row)
            .and_then(|p| p.session.as_deref())
            .and_then(|addr| self.layout.position(addr))
            .is_some()
    }

    pub(crate) fn reset_process_row(&mut self) {
        if let Mode::Processes { row, .. } = &mut self.works.mode {
            *row = 0;
        }
    }

    pub(crate) fn step_processes(&mut self, by: isize) {
        let len = match self.process_sort() {
            Some(ProcessSort::Builds) => self.shown_builds().len(),
            _ => self.filtered_processes().len(),
        };
        self.disarm_builds();
        if len == 0 {
            return;
        }
        if let Mode::Processes { row, .. } = &mut self.works.mode {
            *row = (*row).min(len - 1).saturating_add_signed(by).min(len - 1);
            self.runs.scroll.scroll_to_item(*row);
        }
    }

    pub(crate) fn toggle_process_sort(&mut self, cx: &mut Context<Self>) {
        if let Some(sort) = self.process_sort() {
            self.show_resource(sort.toggled(), cx);
        }
    }

    fn show_resource(&mut self, sort: ProcessSort, cx: &mut Context<Self>) {
        if sort == ProcessSort::Builds {
            self.open_builds(cx);
        } else {
            self.works.mode = Mode::Processes { row: 0, sort };
        }
        self.runs.scroll.scroll_to_item(0);
        cx.notify();
    }

    /// CPU 순, 메모리 순, 빌드 결과를 오가는 단추
    pub(crate) fn render_resource_tabs(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let now = self.process_sort();
        let tabs = [ProcessSort::Cpu, ProcessSort::Memory, ProcessSort::Builds];
        let tabs = tabs.map(|sort| {
            let (label, on) = (sort.label(), now == Some(sort));
            div()
                .id(label)
                .debug_selector(move || format!("resource-{label}"))
                .role(Role::Tab)
                .aria_label(label)
                .aria_selected(on)
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .map(|el| match on {
                    true => el.bg(color(theme.selection)),
                    false => el
                        .text_color(color(theme.muted))
                        .hover(|el| el.bg(color(theme.selection))),
                })
                .on_click(cx.listener(move |this, _, _, cx| this.show_resource(sort, cx)))
                .child(label)
        });
        div().flex_none().flex().gap(px(2.0)).children(tabs)
    }

    pub(crate) fn pick_process(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Processes { row, sort } = self.works.mode else {
            return;
        };
        if sort == ProcessSort::Builds {
            return self.press_build(row, cx);
        }
        let target = self
            .filtered_processes()
            .get(row)
            .and_then(|entry| entry.session.as_deref())
            .and_then(|addr| self.layout.position(addr));
        if let Some(index) = target {
            self.works.mode = Mode::Browse;
            self.clear_processes();
            self.clear_input(window, cx);
            self.select(index, window, cx);
        }
    }

    pub(crate) fn render_processes(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let Mode::Processes { row: at, sort } = self.works.mode else {
            return None;
        };
        if sort == ProcessSort::Builds {
            return Some(self.render_builds(at, theme, cx));
        }
        let list = self.filtered_processes();
        let active_row = at.min(list.len().saturating_sub(1));
        let host = self.metrics.host;
        let muted = color(theme.muted);
        let summary = if host.total_memory > 0 {
            format!(
                "CPU {} · 메모리 {} ({}%) · 전체 {}개",
                format_cpu(host.cpu_percent),
                format_memory_pair(host.used_memory, host.total_memory),
                host.memory_percent(),
                host.process_count
            )
        } else {
            "읽는 중".into()
        };
        let rows: Vec<_> = list
            .into_iter()
            .enumerate()
            .map(|(i, entry)| {
                let selected = i == active_row;
                let cpu = format_cpu(entry.cpu_percent);
                let mem = format_bytes(entry.memory_bytes);
                let cpu_ink = if entry.cpu_percent >= HIGH_PROC_CPU {
                    theme.attention
                } else {
                    theme.text
                };
                let mem_ink = if entry.memory_bytes >= HIGH_PROC_MEM {
                    theme.attention
                } else {
                    theme.text
                };
                let linked = entry
                    .session
                    .as_deref()
                    .and_then(|addr| self.layout.position(addr))
                    .is_some();
                let spoken = format!(
                    "{}, PID {}, 활성 {}, CPU {cpu}, 메모리 {mem}{}",
                    entry.name,
                    entry.pid,
                    format_duration(entry.run_time),
                    if linked { ", 세션" } else { "" }
                );
                div()
                    .id(("process", i))
                    .role(Role::ListBoxOption)
                    .aria_label(spoken)
                    .flex_none()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .when(selected, |el| el.bg(color(theme.selection)))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            if let Mode::Processes { row, .. } = &mut this.works.mode {
                                *row = i;
                            }
                            if event.click_count == 2 {
                                this.pick_process(window, cx);
                            } else {
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .line_height(px(20.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(div().min_w_0().truncate().child(entry.name.clone()))
                                    .when(linked, |el| {
                                        el.child(
                                            div()
                                                .flex_none()
                                                .px(px(5.0))
                                                .rounded(px(3.0))
                                                .bg(color(theme.background))
                                                .text_size(px(12.0))
                                                .text_color(muted)
                                                .child("세션"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(64.0))
                                    .text_color(muted)
                                    .child(entry.pid.to_string()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(76.0))
                                    .text_color(muted)
                                    .child(format_duration(entry.run_time)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(56.0))
                                    .text_color(color(cpu_ink))
                                    .child(cpu),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(68.0))
                                    .text_color(color(mem_ink))
                                    .child(mem),
                            ),
                    )
            })
            .collect();
        let empty = rows.is_empty();
        Some(
            popup("processes", "PC 프로세스", 780.0, theme)
                .role(Role::ListBox)
                .child(
                    row(theme, false)
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::MEDIUM)
                                .child("PC 프로세스"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(muted)
                                .child(summary),
                        )
                        .child(
                            div()
                                .id("process-diagnose")
                                .flex_none()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(color(theme.selection))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.trigger_diagnosis(cx);
                                }))
                                .child(match &self.diagnosis {
                                    Diagnosis::Running { .. } => "요약 중",
                                    Diagnosis::Ready { .. } => "다시 요약",
                                    _ => "원인 요약",
                                }),
                        )
                        .child(self.render_resource_tabs(theme, cx)),
                )
                .children(match &self.diagnosis {
                    Diagnosis::Idle => None,
                    Diagnosis::Running { model, .. } => Some(
                        div()
                            .mx(px(10.0))
                            .my(px(4.0))
                            .p(px(8.0))
                            .rounded(px(6.0))
                            .bg(color(theme.background))
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(muted)
                            .child(format!("{model}로 높은 사용률 원인을 요약하는 중…")),
                    ),
                    Diagnosis::Ready { summary, model, at } => Some(
                        div()
                            .mx(px(10.0))
                            .my(px(4.0))
                            .p(px(8.0))
                            .rounded(px(6.0))
                            .bg(color(theme.background))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .text_color(muted)
                                    .child(format!("AI 원인 요약 · {model}"))
                                    .child(div().ml_auto().child(ago_at(*at))),
                            )
                            .child(div().text_color(color(theme.text)).child(summary.clone())),
                    ),
                    Diagnosis::Failed { message, model } => Some(
                        div()
                            .mx(px(10.0))
                            .my(px(4.0))
                            .p(px(8.0))
                            .rounded(px(6.0))
                            .bg(color(theme.background))
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(color(theme.danger))
                            .child(if model.is_empty() {
                                message.clone()
                            } else {
                                format!("{model}: {message}")
                            }),
                    ),
                })
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .flex()
                        .gap(px(10.0))
                        .text_size(px(12.0))
                        .text_color(muted)
                        .child(div().flex_1().child("프로세스"))
                        .child(div().flex_none().w(px(64.0)).child("PID"))
                        .child(div().flex_none().w(px(76.0)).child("활성"))
                        .child(div().flex_none().w(px(56.0)).child("CPU"))
                        .child(div().flex_none().w(px(68.0)).child("메모리")),
                )
                .when(empty, |el| {
                    let message = if self.metrics.processes.is_empty() {
                        "프로세스 목록을 불러오는 중"
                    } else {
                        "맞는 프로세스가 없음"
                    };
                    el.child(row(theme, false).text_color(muted).child(message))
                })
                .when(!empty, |el| {
                    el.child(
                        div()
                            .id("process-rows")
                            .max_h(px(460.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.runs.scroll)
                            .flex()
                            .flex_col()
                            .children(rows),
                    )
                })
                .into_any_element(),
        )
    }
}
