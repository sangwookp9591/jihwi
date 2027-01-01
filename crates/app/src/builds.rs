//! 쓰지 않는 빌드 결과를 보여 주고 지운다. 관리 봇이 정해 둔 만큼 안 쓴 것을 맡는다.
//!
//! 찾고 지우는 규칙은 `core::builds`에 있다.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Result;
use gpui::{AnyElement, Context, FontWeight, MouseButton, Role, SharedString, div, prelude::*, px};
use jihwi_core::{
    builds::{self, Build},
    deed::Deed,
    metrics::format_bytes,
    model::{Fact, ago_at},
};

use crate::{
    alert::Alert,
    processes::ProcessSort,
    theme::{Theme, color},
    view::{Jihwi, popup, row},
    work::{Mode, shorten},
};

pub type FindBuilds = Arc<dyn Fn(&[PathBuf]) -> Vec<Build> + Send + Sync>;
pub type ClearBuild = Arc<dyn Fn(&Build) -> Result<u64> + Send + Sync>;

/// 봇이 맡았을 때 다시 살펴볼 때까지(초). 크기를 재려면 파일을 모두 봐야 한다.
const EVERY: i64 = 6 * 3600;
/// 화면을 다시 열었을 때 새로 읽을 때까지(초)
const STALE: i64 = 60;
const DAY: i64 = 86_400;
/// 봇은 이보다 작은 것을 건드리지 않는다.
const FLOOR: u64 = 100 * 1024 * 1024;
/// 처음 켰을 때의 날 수
const DAYS: u32 = 3;
/// 가장 길게 정할 수 있는 날 수
const MOST: u32 = 365;
/// 날 수를 바꾼 뒤 봇이 지우기까지(초). 바꾸다 지나친 값으로 지우지 않는다.
const SETTLE: i64 = 60;

pub(crate) struct Builds {
    find: FindBuilds,
    clear: ClearBuild,
    pub list: Vec<Build>,
    disk: Option<(u64, u64)>,
    /// 찾거나 지우는 중이면 그 이름. 둘을 함께 하지 않는다.
    busy: Option<&'static str>,
    looked: Option<i64>,
    /// 한 번 더 누르면 지울 것
    armed: Vec<PathBuf>,
    /// 사람이 이번에는 두자고 한 봇과 그때
    passed: HashMap<String, i64>,
    /// 날 수를 마지막으로 바꾼 때
    turned: Option<i64>,
}

impl Default for Builds {
    /// 앱은 켤 때 정한다. 정하지 않은 테스트가 사용자의 폴더를 건드리지 않게 한다.
    fn default() -> Self {
        Self {
            find: Arc::new(|_| Vec::new()),
            clear: Arc::new(|_| anyhow::bail!("지울 수 없음")),
            list: Vec::new(),
            disk: None,
            busy: None,
            looked: None,
            armed: Vec::new(),
            passed: HashMap::new(),
            turned: None,
        }
    }
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn mark(bot: &str) -> String {
    format!("tidy:{bot}")
}

fn name_of(build: &Build) -> String {
    let name = build.project.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn total(list: &[Build]) -> u64 {
    list.iter().map(|b| b.bytes).sum()
}

/// 봇의 활동과 승인 카드에 적을 목록
fn listed(list: &[Build]) -> String {
    let line = |b: &Build| {
        format!(
            "{} · {} · {}에 마지막으로 씀",
            shorten(&b.folder.display().to_string()),
            format_bytes(b.bytes),
            ago_at(b.used_at)
        )
    };
    list.iter().map(line).collect::<Vec<_>>().join("\n")
}

pub(crate) fn turn_days(days: u32, by: isize) -> u32 {
    match (days, by) {
        (0, 1..) => DAYS,
        _ => days.saturating_add_signed(by as i32).min(MOST),
    }
}

/// 적은 글에서 날 수를 읽는다. 비우면 맡기지 않는다.
pub(crate) fn read_days(text: &str) -> Option<u32> {
    let text = text.trim();
    let number = text.strip_suffix('일').unwrap_or(text).trim();
    match number {
        "" => text.is_empty().then_some(0),
        number => number.parse().ok().filter(|days| *days <= MOST),
    }
}

pub(crate) fn days_name(days: u32) -> String {
    match days {
        0 => "안 함".into(),
        1 => "하루 안 쓰면".into(),
        days => format!("{days}일 안 쓰면"),
    }
}

impl Jihwi {
    pub fn use_builds(&mut self, trash: PathBuf) {
        let kept = trash.clone();
        self.replace_builds(
            Arc::new(move |roots| {
                builds::empty(&kept);
                builds::find(roots)
            }),
            Arc::new(move |build| builds::clear(build, &trash)),
        );
    }

    pub fn replace_builds(&mut self, find: FindBuilds, clear: ClearBuild) {
        (self.builds.find, self.builds.clear) = (find, clear);
    }

    /// 1초마다 부른다.
    pub(crate) fn build_tick(&mut self, second: i64, cx: &mut Context<Self>) {
        let kept = self.works.settings.groups.values().any(|g| g.tidy > 0);
        if self.builds.busy.is_some() || !(kept || self.builds_open()) {
            return;
        }
        let late = |wait| self.builds.looked.is_none_or(|at| second - at >= wait);
        if late(EVERY) {
            self.find_builds(cx);
        } else {
            self.tidy(second, cx);
        }
    }

    pub(crate) fn open_builds(&mut self, cx: &mut Context<Self>) {
        self.works.mode = Mode::Processes {
            row: 0,
            sort: ProcessSort::Builds,
        };
        self.builds.armed.clear();
        if self.builds.looked.is_none_or(|at| now() - at >= STALE) {
            self.find_builds(cx);
        }
        cx.notify();
    }

    fn find_builds(&mut self, cx: &mut Context<Self>) {
        if self.builds.busy.is_some() {
            return;
        }
        self.builds.busy = Some("찾는 중");
        let settings = &self.works.settings;
        let seen = self.observed.iter().filter_map(|fact| match fact {
            Fact::Node { cwd, .. } => cwd.as_ref().map(PathBuf::from),
            _ => None,
        });
        let own = self.works.list.iter().map(|w| w.record.spec.cwd.clone());
        let recent = settings.recent_folders.iter().map(PathBuf::from);
        let groups = settings.groups.values().flat_map(|g| &g.folders);
        let known = seen.chain(own).chain(recent);
        let known = known.chain(groups.map(PathBuf::from));
        let mut known: Vec<PathBuf> = known.collect();
        known.push(self.runs.grounds());
        let find = self.builds.find.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async move {
                let home = std::env::home_dir().unwrap_or_default();
                let found = find(&builds::roots(&known, &home));
                (found, builds::disk(&home))
            });
            let (found, disk) = found.await;
            this.update(cx, |this, cx| {
                (this.builds.list, this.builds.disk) = (found, disk);
                this.builds.looked = Some(now());
                this.builds.busy = None;
                this.read_passed();
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn read_passed(&mut self) {
        let Some(journal) = &self.runs.journal else {
            return;
        };
        for bot in self.works.settings.groups.keys() {
            if let Ok(Some(at)) = journal.mark(&mark(bot)) {
                self.builds.passed.insert(bot.clone(), at);
            }
        }
    }

    /// 지금 이 프로젝트에서 일하는 세션이 있는지
    fn worked_on(&self, project: &Path, writers: &[PathBuf]) -> bool {
        writers.iter().any(|folder| {
            // 여러 프로젝트를 담은 폴더에서 일하는 세션이 그 전부를 막지는 않는다.
            let whole = project.starts_with(folder) && folder.join(".git").exists();
            folder.starts_with(project) || whole
        })
    }

    fn working_folders(&self) -> Vec<PathBuf> {
        self.writers().into_iter().map(|(.., f)| f).collect()
    }

    /// 이 봇이 지워도 되는 것. 맡은 폴더가 있으면 그 안에서만 고른다.
    pub(crate) fn tidy_of(&self, bot: &str, second: i64) -> Vec<Build> {
        let group = self.works.settings.groups.get(bot);
        let Some(group) = group.filter(|g| g.tidy > 0 && self.worker(bot).is_some()) else {
            return Vec::new();
        };
        let writers = self.working_folders();
        let old = second - i64::from(group.tidy) * DAY;
        let list = self.builds.list.iter().filter(|b| {
            (group.folders.is_empty() || group.covers_folder(&b.folder))
                && b.bytes >= FLOOR
                && b.used_at <= old
                && !b.building
                && !self.worked_on(&b.project, &writers)
        });
        list.cloned().collect()
    }

    fn tidies_alone(&self, bot: &str) -> bool {
        let group = self.works.settings.groups.get(bot);
        group.is_some_and(|g| g.auto) && !self.works.settings.hold
    }

    pub(crate) fn tidy_days(&self, bot: &str) -> u32 {
        let group = self.works.settings.groups.get(bot);
        group.map_or(0, |g| g.tidy)
    }

    /// 이 봇이 며칠 안 쓴 것을 지울지 정한다.
    pub(crate) fn set_tidy(&mut self, bot: &str, days: u32, cx: &mut Context<Self>) {
        let mut settings = self.works.settings.clone();
        settings.groups.entry(bot.to_owned()).or_default().tidy = days;
        self.builds.turned = Some(now());
        self.builds.passed.remove(bot);
        self.keep(settings, cx);
    }

    fn tidy(&mut self, second: i64, cx: &mut Context<Self>) {
        let fresh = self.builds.turned.is_some_and(|at| second - at < SETTLE);
        if fresh || self.builds.list.is_empty() {
            return;
        }
        let bots: Vec<String> = self.works.settings.groups.keys().cloned().collect();
        for bot in bots.into_iter().filter(|b| self.tidies_alone(b)) {
            let list = self.tidy_of(&bot, second);
            if !list.is_empty() {
                return self.clear_builds(list, Some(bot), cx);
            }
        }
    }

    /// 사람에게 물을 봇
    pub(crate) fn waiting_tidies(&self) -> Vec<String> {
        if self.builds.list.is_empty() || self.builds.busy.is_some() {
            return Vec::new();
        }
        let second = now();
        let asks = |bot: &&String| {
            let passed = self.builds.passed.get(*bot);
            !self.tidies_alone(bot)
                && passed.is_none_or(|at| second - at >= DAY)
                && !self.tidy_of(bot, second).is_empty()
        };
        let groups = self.works.settings.groups.keys();
        groups.filter(asks).cloned().collect()
    }

    /// 승인 카드의 제목과 목록
    pub(crate) fn tidy_text(&self, bot: &str) -> Option<(String, String)> {
        let list = self.tidy_of(bot, now());
        (!list.is_empty()).then(|| {
            let size = format_bytes(total(&list));
            (
                format!("안 쓰는 빌드 결과를 지워 {size}를 비울까요?"),
                format!(
                    "{}\n\n소스는 그대로이고, 다음에 빌드할 때 처음부터 다시 만듭니다.",
                    listed(&list)
                ),
            )
        })
    }

    pub(crate) fn answer_tidy(&mut self, bot: &str, yes: bool, cx: &mut Context<Self>) {
        let second = now();
        if yes {
            let list = self.tidy_of(bot, second);
            self.clear_builds(list, Some(bot.to_owned()), cx);
        } else {
            self.builds.passed.insert(bot.to_owned(), second);
            if let Some(journal) = &self.runs.journal {
                journal.set_mark(&mark(bot), second).ok();
            }
        }
    }

    fn clear_builds(&mut self, list: Vec<Build>, bot: Option<String>, cx: &mut Context<Self>) {
        if self.builds.busy.is_some() || list.is_empty() {
            return;
        }
        self.builds.busy = Some("지우는 중");
        self.builds.armed.clear();
        let clear = self.builds.clear.clone();
        cx.spawn(async move |this, cx| {
            let done = cx.background_spawn(async move {
                let done = list.into_iter().map(|b| (clear(&b), b));
                let done: Vec<_> = done.collect();
                (
                    done,
                    builds::disk(&std::env::home_dir().unwrap_or_default()),
                )
            });
            let (done, disk) = done.await;
            this.update(cx, |this, cx| {
                this.builds.busy = None;
                this.builds.disk = disk;
                this.cleared(done, bot.as_deref());
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn cleared(&mut self, done: Vec<(Result<u64>, Build)>, bot: Option<&str>) {
        // 못 지운 것도 빼서, 다음에 살펴볼 때까지 되풀이하지 않는다.
        let tried = |b: &Build| done.iter().any(|(_, d)| d.folder == b.folder);
        self.builds.list.retain(|b| !tried(b));
        let (mut gone, mut left) = (Vec::new(), Vec::new());
        for (result, mut build) in done {
            match result {
                Ok(bytes) => {
                    build.bytes = bytes;
                    gone.push(build);
                }
                Err(e) => left.push((build, format!("{e:#}"))),
            }
        }
        let left_text: Vec<String> = left
            .iter()
            .map(|(b, why)| format!("남김: {} ({why})", name_of(b)))
            .collect();
        let freed = format_bytes(total(&gone));
        let said = match gone.len() {
            0 => "빌드 결과를 지우지 못함".to_owned(),
            count => format!("빌드 결과 {count}개를 지워 {freed}를 비움"),
        };
        if let Some(bot) = bot {
            let deed = match gone.is_empty() {
                true => Deed::Failed,
                false => Deed::Finished,
            };
            let mut detail: Vec<String> = Vec::new();
            detail.extend((!gone.is_empty()).then(|| listed(&gone)));
            detail.extend(left_text.iter().cloned());
            self.deed(bot, deed, "", &said, &detail.join("\n"));
        }
        // 사람이 눌렀으면 직접 지운 것이므로 다음에 열 때 다시 읽는다.
        if bot.is_none() {
            self.builds.list.extend(left.into_iter().map(|(b, _)| b));
        }
        let text = match left_text.is_empty() {
            true => said,
            false => format!("{said}. {}", left_text.join(", ")),
        };
        self.works.warning = Some(match gone.is_empty() {
            true => Alert::failed(text),
            false => Alert::info(text),
        });
    }

    // PC 화면

    pub(crate) fn builds_open(&self) -> bool {
        self.process_sort() == Some(ProcessSort::Builds)
    }

    pub(crate) fn shown_builds(&self) -> Vec<&Build> {
        let query = self.input_query().to_lowercase();
        let list = self.builds.list.iter();
        list.filter(|b| {
            let path = b.folder.to_string_lossy().to_lowercase();
            query.is_empty() || path.contains(&query)
        })
        .collect()
    }

    /// 고른 줄을 지운다. 다시 빌드하려면 오래 걸리므로 두 번 눌러야 한다.
    pub(crate) fn press_build(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Mode::Processes { row, .. } = &mut self.works.mode {
            *row = at;
        }
        let build = self.shown_builds().get(at).map(|b| (*b).clone());
        let Some(build) = build.filter(|_| self.builds.busy.is_none()) else {
            return;
        };
        if build.building {
            self.works.warning = Some("빌드하는 중이라 지울 수 없음".into());
        } else if self.builds.armed == [build.folder.clone()] {
            self.clear_builds(vec![build], None, cx);
        } else {
            self.builds.armed = vec![build.folder];
        }
        cx.notify();
    }

    pub(crate) fn disarm_builds(&mut self) {
        self.builds.armed.clear();
    }

    pub(crate) fn render_builds(
        &self,
        at: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = color(theme.muted);
        let list = self.shown_builds();
        let at = at.min(list.len().saturating_sub(1));
        let writers = self.working_folders();
        let disk = self.builds.disk.map(|(free, all)| {
            format!(
                "디스크 {} 중 {} 남음",
                format_bytes(all),
                format_bytes(free)
            )
        });
        let sum = (!self.builds.list.is_empty())
            .then(|| format!("모두 {}", format_bytes(total(&self.builds.list))));
        let busy = self.builds.busy.map(str::to_owned);
        let summary: Vec<String> = disk.into_iter().chain(sum).chain(busy).collect();
        let empty = match (self.builds.busy, self.builds.list.is_empty()) {
            _ if !list.is_empty() => None,
            (Some(_), _) => Some("찾아서 크기를 재는 중"),
            (None, true) => Some("지울 수 있는 빌드 결과가 없음"),
            (None, false) => Some("맞는 폴더가 없음"),
        };
        let rows: Vec<_> = list
            .into_iter()
            .enumerate()
            .map(|(i, build)| self.render_build(i, i == at, build, &writers, theme, cx))
            .collect();
        popup("builds", "빌드 결과", 780.0, theme)
            .role(Role::ListBox)
            .child(
                row(theme, false)
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child("빌드 결과"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(muted)
                            .child(summary.join(" · ")),
                    )
                    .child(self.render_resource_tabs(theme, cx)),
            )
            .child(
                div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .text_size(px(12.0))
                    .text_color(muted)
                    .child(
                        "다시 만들 수 있는 Cargo 빌드 폴더만 보입니다. 봇 설정의 ‘안 쓰는 빌드 결과 지우기’를 켜면 봇이 맡습니다.",
                    ),
            )
            .children(empty.map(|text| row(theme, false).text_color(muted).child(text)))
            .child(
                div()
                    .id("build-rows")
                    .max_h(px(460.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.runs.scroll)
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_build(
        &self,
        i: usize,
        selected: bool,
        build: &Build,
        writers: &[PathBuf],
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = color(theme.muted);
        let (name, size) = (name_of(build), format_bytes(build.bytes));
        let state = match () {
            _ if build.building => "빌드하는 중".to_owned(),
            _ if self.worked_on(&build.project, writers) => "세션이 일하는 중".into(),
            _ => ago_at(build.used_at),
        };
        let armed = self.builds.armed.contains(&build.folder);
        let act = if armed {
            "한 번 더 눌러 지우기"
        } else {
            "지우기"
        };
        let able = !build.building && self.builds.busy.is_none();
        let path = shorten(&build.folder.display().to_string());
        div()
            .id(("build", i))
            .role(Role::ListBoxOption)
            .aria_label(SharedString::from(format!("{name}, {size}, {state}")))
            .aria_selected(selected)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(5.0))
            .line_height(px(18.0))
            .when(selected, |el| el.bg(color(theme.selection)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if let Mode::Processes { row, .. } = &mut this.works.mode {
                        *row = i;
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(name.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(muted)
                            .child(path),
                    ),
            )
            .child(div().flex_none().text_color(muted).child(state))
            .child(
                div()
                    .flex_none()
                    .min_w(px(64.0))
                    .text_right()
                    .child(size.clone()),
            )
            .child(
                div()
                    .id(("build-clear", i))
                    .debug_selector(move || format!("build-clear-{i}"))
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("{name} {act}")))
                    .flex_none()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(color(if armed { theme.danger } else { theme.border }))
                    .bg(color(theme.background))
                    .text_color(color(match (able, armed) {
                        (false, _) => theme.muted,
                        (true, true) => theme.danger,
                        (true, false) => theme.text,
                    }))
                    .when(able, |el| el.cursor_pointer())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.press_build(i, cx);
                    }))
                    .child(act),
            )
            .into_any_element()
    }
}
