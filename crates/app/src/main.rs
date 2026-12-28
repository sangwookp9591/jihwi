use std::{
    path::PathBuf,
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result};
use gpui::{
    App, AsyncApp, Bounds, QuitMode, TaskExt, TitlebarOptions, WeakEntity, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use jihwi_app::{
    command,
    view::{BudgetLine, Jihwi},
};
use jihwi_core::{graph, layout, provider, store::Store};

const REFRESH: Duration = Duration::from_secs(2);
const ORCA_REFRESH: Duration = Duration::from_secs(10);
const BUDGET_REFRESH: Duration = Duration::from_secs(300);

fn main() -> Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME이 없음")?);
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            command::bind(cx);
            cx.set_reduce_motion(system_reduces_motion());
            let bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Jihwi".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| Jihwi::new(window, cx));
                let weak = view.downgrade();
                cx.spawn({
                    let weak = weak.clone();
                    async move |cx: &mut AsyncApp| watch_sessions(home, weak, cx).await
                })
                .detach();
                cx.spawn(async move |cx: &mut AsyncApp| watch_budgets(weak, cx).await)
                    .detach();
                view
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

async fn watch_sessions(home: PathBuf, view: WeakEntity<Jihwi>, cx: &mut AsyncApp) {
    let path = home.join("Library/Application Support/jihwi/events.sqlite");
    let mut store = None;
    let mut orca_at: Option<Instant> = None;
    loop {
        let with_orca = orca_at.is_none_or(|t| t.elapsed() >= ORCA_REFRESH);
        if with_orca {
            orca_at = Some(Instant::now());
        }
        let (home, path, taken) = (home.clone(), path.clone(), store.take());
        let result = cx
            .background_spawn(async move {
                let mut store = match taken {
                    Some(store) => store,
                    None => Store::open(&path)?,
                };
                let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
                for batch in provider::scan(&home, with_orca)? {
                    store.record(&batch, now)?;
                }
                let layout = layout::layout(&graph::build(&store.current()?));
                anyhow::Ok((store, layout))
            })
            .await;
        let updated = match result {
            Ok((returned, layout)) => {
                store = Some(returned);
                view.update(cx, |view, cx| view.set_layout(layout, cx))
            }
            Err(e) => view.update(cx, |view, cx| {
                view.set_error(format!("세션을 읽지 못함: {e:#}"), cx)
            }),
        };
        if updated.is_err() {
            return;
        }
        cx.background_executor().timer(REFRESH).await;
    }
}

async fn watch_budgets(view: WeakEntity<Jihwi>, cx: &mut AsyncApp) {
    loop {
        let lines = cx
            .background_spawn(async {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                provider::budgets()
                    .into_iter()
                    .map(|(provider, budgets)| {
                        // 프로바이더마다 기본 모델 묶음 하나만 보여준다.
                        let budget = budgets.ok().and_then(|b| b.into_iter().next());
                        BudgetLine {
                            name: provider.into(),
                            state: budget
                                .as_ref()
                                .map_or(jihwi_core::budget::BudgetState::Unknown, |b| b.state(now)),
                            used: budget.and_then(|b| {
                                b.windows.iter().map(|w| w.used_percent).reduce(f64::max)
                            }),
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .await;
        if view
            .update(cx, |view, cx| view.set_budgets(lines, cx))
            .is_err()
        {
            return;
        }
        cx.background_executor().timer(BUDGET_REFRESH).await;
    }
}

/// macOS의 '동작 줄이기' 설정
fn system_reduces_motion() -> bool {
    Command::new("defaults")
        .args(["read", "com.apple.universalaccess", "reduceMotion"])
        .output()
        .is_ok_and(|o| o.stdout.starts_with(b"1"))
}
