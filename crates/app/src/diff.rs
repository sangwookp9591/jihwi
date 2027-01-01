//! 인앱 코드 Diff 뷰어. 합치기·PR 확인창, 승인 카드, 세션 채팅에서 파일·줄 단위 변경을 보여준다.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use gpui::{
    Animation, AnimationExt, AnyElement, Context, FontWeight, MouseButton, Role, SharedString, div,
    ease_out_quint, prelude::*, px,
};
use jihwi_core::{
    diff::{DiffBundle, DiffLineKind, FileDiff},
    worktree,
};

use crate::{
    command::Dismiss,
    dialog::{Look, press_with},
    frame::{Icon, icon},
    theme::{Theme, color},
    view::{Jihwi, LEAVE, one_line, popup},
    work::{MONO, shorten},
};

#[derive(Debug, Clone)]
pub(crate) enum LiveDiffState {
    Loading,
    Ready(DiffBundle),
    Error(String),
}

#[derive(Debug, Clone)]
pub(crate) struct LiveDiff {
    pub title: String,
    pub folder: PathBuf,
    pub base: Option<String>,
    pub state: LiveDiffState,
}

#[derive(Default)]
pub(crate) struct DiffView {
    /// 채팅·메뉴에서 연 라이브 코드 diff 모달
    pub open: Option<LiveDiff>,
    /// 접어 둔 파일 경로
    pub collapsed: HashSet<String>,
    /// 승인 화면에서 인라인 diff를 펼친 worktree 폴더
    pub expanded_lands: HashSet<PathBuf>,
}

impl Jihwi {
    pub(crate) fn diff_open(&self) -> bool {
        self.diff.open.is_some()
    }

    pub(crate) fn close_diff(&mut self, cx: &mut Context<Self>) -> bool {
        if self.diff.open.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn toggle_diff_file(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.diff.collapsed.remove(&key) {
            self.diff.collapsed.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn set_diff_files_collapsed(
        &mut self,
        keys: Vec<String>,
        collapse: bool,
        cx: &mut Context<Self>,
    ) {
        if collapse {
            self.diff.collapsed.extend(keys);
        } else {
            for key in keys {
                self.diff.collapsed.remove(&key);
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_land_diff(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if !self.diff.expanded_lands.remove(&folder) {
            self.diff.expanded_lands.insert(folder);
        }
        cx.notify();
    }

    /// 현재 고른 세션 폴더의 변경 내용을 비동기로 읽어 모달을 연다.
    pub(crate) fn open_session_diff(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.selected_node() else {
            return;
        };
        let Some(cwd) = node.cwd.as_ref().map(PathBuf::from) else {
            self.works.warning = Some("폴더가 없는 세션입니다".into());
            cx.notify();
            return;
        };
        let title = one_line(&node.label);
        let grounds = self.runs.grounds();
        let base = worktree::home_of(&cwd, &grounds).map(|(_, home)| home.base);
        self.open_diff_for(title, cwd, base, cx);
    }

    pub(crate) fn open_diff_for(
        &mut self,
        title: String,
        folder: PathBuf,
        base: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.palette = None;
        self.diff.open = Some(LiveDiff {
            title,
            folder: folder.clone(),
            base: base.clone(),
            state: LiveDiffState::Loading,
        });
        cx.notify();
        self.reload_live_diff(folder, base, cx);
    }

    fn reload_live_diff(&mut self, folder: PathBuf, base: Option<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let cwd = folder.clone();
            let base_ref = base.clone();
            let result = cx
                .background_spawn(async move { worktree::cwd_diff(&cwd, base_ref.as_deref()) })
                .await;
            this.update(cx, |this, cx| {
                let Some(live) = this.diff.open.as_mut() else {
                    return;
                };
                if live.folder != folder {
                    return;
                }
                live.state = match result {
                    Ok(bundle) => LiveDiffState::Ready(bundle),
                    Err(e) => LiveDiffState::Error(format!("{e:#}")),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 세션의 작업 폴더가 git 저장소인지 (git 프로세스를 띄우지 않고 빠르게 확인)
    pub(crate) fn in_git_folder(&self, cwd: Option<&str>) -> bool {
        cwd.is_some_and(|p| worktree::root_of(Path::new(p)).is_some())
    }

    pub(crate) fn render_diff_modal(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let live = self.diff.open.as_ref()?;
        let muted = color(theme.muted);
        let folder = live.folder.clone();
        let base = live.base.clone();
        let quick_apps: Vec<_> = self.external_apps.iter().copied().take(2).collect();
        let quick_buttons: Vec<AnyElement> = quick_apps
            .into_iter()
            .map(|app| {
                let target = live.folder.clone();
                press_with(
                    app.label(),
                    Look::Plain,
                    true,
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.open_external(app, target.clone(), cx);
                    }),
                )
                .into_any_element()
            })
            .collect();
        let body: AnyElement = match &live.state {
            LiveDiffState::Loading => div()
                .py(px(28.0))
                .text_center()
                .text_color(muted)
                .child("변경 내용을 읽는 중...")
                .into_any_element(),
            LiveDiffState::Error(err) => div()
                .p(px(14.0))
                .rounded(px(8.0))
                .bg(color(theme.background))
                .text_color(color(theme.danger))
                .child(err.clone())
                .into_any_element(),
            LiveDiffState::Ready(bundle) if bundle.is_empty() => div()
                .py(px(28.0))
                .text_center()
                .text_color(muted)
                .child("바뀐 파일이 없습니다")
                .into_any_element(),
            LiveDiffState::Ready(bundle) => {
                render_bundle("live-diff", bundle, &self.diff.collapsed, 480.0, theme, cx)
            }
        };
        let panel = popup("diff-modal", "변경 보기", 740.0, theme)
            .debug_selector(|| "diff-modal".into())
            .role(Role::Dialog)
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // Esc 키 입력을 받을 수 있도록 포커스 핸들을 유지한다.
            .child(
                div()
                    .absolute()
                    .h(px(0.0))
                    .overflow_hidden()
                    .child(self.input.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icon(Icon::Branch, 16.0, theme.message))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(16.0))
                                            .line_height(px(22.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(format!("변경 보기: {}", live.title)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(muted)
                                    .truncate()
                                    .child(shorten(&live.folder.display().to_string())),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .children(quick_buttons)
                            .child(press_with(
                                "새로 고침",
                                Look::Plain,
                                true,
                                theme,
                                cx.listener(move |this, _, _, cx| {
                                    this.reload_live_diff(folder.clone(), base.clone(), cx);
                                }),
                            ))
                            .child(press_with(
                                "닫기",
                                Look::Main,
                                true,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.dismiss(&Dismiss, window, cx);
                                }),
                            )),
                    ),
            )
            .child(body);
        Some(
            div()
                .id("diff-behind")
                .absolute()
                .inset_0()
                .occlude()
                .bg(gpui::black().opacity(0.45))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.dismiss(&Dismiss, window, cx)),
                )
                .px(px(24.0))
                .py(px(32.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(panel)
                .with_animation(
                    "diff-enter",
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    |el, t| el.opacity(t),
                ),
        )
    }
}

/// 파일·줄 단위 unified diff를 접고 펼 수 있는 카드로 그린다.
pub(crate) fn render_bundle(
    prefix: &str,
    bundle: &DiffBundle,
    collapsed: &HashSet<String>,
    max_height: f32,
    theme: Theme,
    cx: &mut Context<Jihwi>,
) -> AnyElement {
    let muted = color(theme.muted);
    let total_files = bundle.files.len() + bundle.truncated_files;
    let keys: Vec<String> = bundle
        .files
        .iter()
        .map(|file| format!("{prefix}:{}", file.path))
        .collect();
    let all_closed = !keys.is_empty() && keys.iter().all(|key| collapsed.contains(key));
    let toggle_all = (bundle.files.len() > 1).then(|| {
        let label = if all_closed {
            "모두 펼치기"
        } else {
            "모두 접기"
        };
        let next_collapse = !all_closed;
        let toggle_keys = keys.clone();
        div()
            .id(SharedString::from(format!("{prefix}-toggle-all")))
            .debug_selector({
                let p = prefix.to_owned();
                move || format!("{p}-toggle-all")
            })
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(color(theme.border))
            .text_size(px(11.5))
            .text_color(color(theme.text))
            .cursor_pointer()
            .hover(|el| el.bg(color(theme.selection)))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.set_diff_files_collapsed(toggle_keys.clone(), next_collapse, cx);
            }))
            .child(label)
    });

    let summary = div()
        .w_full()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(12.0))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(theme.text))
                .child(format!("변경 파일 {total_files}개")),
        )
        .child(
            div()
                .font_family(MONO)
                .text_color(color(theme.active))
                .child(format!("+{}", bundle.total_added)),
        )
        .child(
            div()
                .font_family(MONO)
                .text_color(color(theme.danger))
                .child(format!("-{}", bundle.total_removed)),
        )
        .when(bundle.truncated_files > 0, |el| {
            el.child(
                div()
                    .text_color(muted)
                    .child(format!("(외 {}개 파일 생략)", bundle.truncated_files)),
            )
        })
        .child(div().flex_1())
        .children(toggle_all);

    let files: Vec<AnyElement> = bundle
        .files
        .iter()
        .enumerate()
        .map(|(idx, file)| render_file(prefix, idx, file, collapsed, theme, cx))
        .collect();

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(summary)
        .child(
            // 스크롤 영역 자체를 flex column으로 두면 max_h 안에서 자식 카드들이 압축되므로
            // 블록 스크롤 컨테이너 안에 flex_none 카드 목록을 감싼다.
            div()
                .id(SharedString::from(format!("{prefix}-scroll")))
                .w_full()
                .max_h(px(max_height))
                .overflow_y_scroll()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .pb(px(4.0))
                        .children(files),
                ),
        )
        .into_any_element()
}

fn render_file(
    prefix: &str,
    idx: usize,
    file: &FileDiff,
    collapsed: &HashSet<String>,
    theme: Theme,
    cx: &mut Context<Jihwi>,
) -> AnyElement {
    let key = format!("{prefix}:{}", file.path);
    let closed = collapsed.contains(&key);
    let marker = if closed { "▸" } else { "▾" };
    let muted = color(theme.muted);
    let toggle_key = key.clone();

    let header = div()
        .id(SharedString::from(format!("{prefix}-file-{idx}")))
        .debug_selector({
            let path = file.path.clone();
            move || format!("diff-file-{path}")
        })
        .role(Role::Button)
        .aria_label(SharedString::from(format!(
            "{} diff 펼치기, 접기",
            file.path
        )))
        .flex_none()
        .w_full()
        .px(px(10.0))
        .py(px(6.0))
        .bg(color(theme.selection))
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .hover(|el| el.opacity(0.9))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_diff_file(toggle_key.clone(), cx);
        }))
        .child(
            div()
                .flex_none()
                .text_size(px(12.0))
                .text_color(muted)
                .child(marker),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(MONO)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(theme.text))
                .child(file.path.clone()),
        )
        .when(file.binary, |el| {
            el.child(
                div()
                    .text_size(px(12.0))
                    .text_color(muted)
                    .child("이진 파일"),
            )
        })
        .when(!file.binary, |el| {
            el.child(
                div()
                    .flex_none()
                    .font_family(MONO)
                    .text_size(px(12.0))
                    .text_color(color(theme.active))
                    .child(format!("+{}", file.added)),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(MONO)
                    .text_size(px(12.0))
                    .text_color(color(theme.danger))
                    .child(format!("-{}", file.removed)),
            )
        });

    let body = (!closed && !file.binary).then(|| {
        let rows = file.lines.iter().map(|line| {
            let (bg, sign_ink, sign) = match line.kind {
                DiffLineKind::Add => (Some(color(theme.active).opacity(0.11)), theme.active, "+"),
                DiffLineKind::Del => (Some(color(theme.danger).opacity(0.11)), theme.danger, "-"),
                DiffLineKind::Hunk => (
                    Some(color(theme.selection).opacity(0.75)),
                    theme.message,
                    "",
                ),
                DiffLineKind::Meta => (None, theme.muted, ""),
                DiffLineKind::Context => (None, theme.muted, " "),
            };
            let old_s = line.old_no.map(|n| n.to_string()).unwrap_or_default();
            let new_s = line.new_no.map(|n| n.to_string()).unwrap_or_default();
            let text_ink = match line.kind {
                DiffLineKind::Hunk => theme.message,
                DiffLineKind::Meta => theme.muted,
                _ => theme.text,
            };
            div()
                .flex_none()
                .w_full()
                .px(px(6.0))
                .py(px(1.0))
                .when_some(bg, |el, bg| el.bg(bg))
                .flex()
                .items_start()
                .gap(px(6.0))
                .font_family(MONO)
                .text_size(px(11.5))
                .line_height(px(17.0))
                .when(line.kind != DiffLineKind::Hunk, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .w(px(30.0))
                            .text_right()
                            .text_color(muted)
                            .child(old_s),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(30.0))
                            .text_right()
                            .text_color(muted)
                            .child(new_s),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color(sign_ink))
                            .child(sign),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(color(text_ink))
                        .child(line.text.clone()),
                )
        });
        div()
            .flex_none()
            .w_full()
            .bg(color(theme.background))
            .py(px(4.0))
            .flex()
            .flex_col()
            .children(rows)
            .when(file.truncated, |el| {
                el.child(
                    div()
                        .flex_none()
                        .px(px(10.0))
                        .py(px(4.0))
                        .text_size(px(11.5))
                        .text_color(muted)
                        .child("… 파일이 길어 일부 줄을 생략했습니다"),
                )
            })
    });

    div()
        .flex_none()
        .w_full()
        .rounded(px(8.0))
        .border_1()
        .border_color(color(theme.border))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header)
        .children(body)
        .into_any_element()
}
