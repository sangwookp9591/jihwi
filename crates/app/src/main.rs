use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod macos;

use anyhow::{Context as _, Result};
use gpui::{
    App, AsyncApp, Bounds, QuitMode, TaskExt, TitlebarOptions, WeakEntity, WindowBounds,
    WindowOptions, point, prelude::*, px, size,
};
use jihwi_app::{
    command, icons,
    view::{BudgetLine, Jihwi},
};
use jihwi_core::{
    awake::Awake,
    host::Hosts,
    living,
    metrics::{self, Meter},
    model::Fact,
    provider,
    session::{self, Provider},
    shell,
    store::Store,
    transcript,
};

const REFRESH: Duration = Duration::from_secs(2);
const ORCA_REFRESH: Duration = Duration::from_secs(10);
const MODEL_RETRY: Duration = Duration::from_secs(120);
const BUDGET_REFRESH: Duration = Duration::from_secs(300);

fn main() -> Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME이 없음")?);
    // CLI가 MCP 서버로 부르면 화면을 띄우지 않는다.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        let library = jihwi_core::workflow::Library::new(home.join(".jihwi"));
        return jihwi_core::mcp::serve(&library, std::io::stdin().lock(), std::io::stdout());
    }
    if std::env::args().nth(1).as_deref() == Some("host") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let [folder, id] = &args[..] else {
            anyhow::bail!("폴더와 이름이 필요함");
        };
        return jihwi_core::host::serve(Path::new(folder), id);
    }
    find_clis(&home);
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            command::bind(cx);
            cx.set_app_identity("io.github.sangwookp9591.jihwi", "Jihwi");
            cx.set_reduce_motion(system_reduces_motion());
            let bounds = Bounds::centered(None, size(px(1320.0), px(860.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Jihwi".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.0), px(16.0))),
                }),
                window_min_size: Some(size(px(960.0), px(600.0))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| {
                    let mut view = Jihwi::new(window, cx);
                    let folder = home.join("Library/Application Support/jihwi");
                    view.load_settings(folder.join("settings.json"));
                    view.use_awake(Awake::default());
                    let hosts = std::env::current_exe()
                        .context("실행 파일을 찾을 수 없음")
                        .and_then(|exe| Hosts::new(home.join(".jihwi/hosts"), exe));
                    let hosted = hosts.map(|hosts| view.use_hosts(hosts));
                    // 공백이 든 경로를 못 다루는 도구가 많아 홈 폴더에 둔다.
                    let grounds = home.join(".jihwi/worktrees");
                    view.load_runs(&folder.join("runs.sqlite"), grounds);
                    view.use_builds(home.join(".jihwi/trash"));
                    view.load_flows(home.join(".jihwi"), Some(jihwi_core::hook::PORT), cx);
                    match hosted {
                        Ok(()) => view.load_sessions(cx),
                        Err(e) => view.set_error(format!("앱을 끄면 세션도 끝남. {e:#}"), cx),
                    }
                    view
                });
                let weak = view.downgrade();
                let shown_window = window.window_handle();
                cx.on_system_notification_response(move |_, cx| {
                    cx.activate(true);
                    shown_window
                        .update(cx, |_, window, cx| {
                            window.dispatch_action(Box::new(command::Flows), cx);
                        })
                        .ok();
                });
                let closing = weak.clone();
                window.on_window_should_close(cx, move |_, cx| {
                    closing
                        .update(cx, |view, cx| view.may_quit(cx))
                        .unwrap_or(true)
                });
                let window_handle = window.window_handle();
                let async_cx = cx.to_async();
                let dock_quit = weak.clone();
                macos::install_quit_guard(move || {
                    async_cx
                        .clone()
                        .update_window(window_handle, |_, _, cx| {
                            let allow = dock_quit
                                .update(cx, |view, cx| view.may_quit(cx))
                                .unwrap_or(true);
                            if !allow {
                                cx.activate(true);
                            }
                            allow
                        })
                        .unwrap_or(true)
                });
                let quitting = weak.clone();
                cx.on_app_quit(move |cx| {
                    macos::clear_quit_guard();
                    // 세션은 저마다의 프로세스에 남고, 다시 켜면 붙는다.
                    quitting.update(cx, |view, _| view.leave_all()).ok();
                    // 여기서 돌려준 일은 0.2초만 기다려 주므로 끝날 때까지 직접 기다린다.
                    living::end_all();
                    async {}
                })
                .detach();
                let shown = weak.clone();
                cx.spawn(async move |cx: &mut AsyncApp| {
                    let found = cx.background_spawn(async { icons::load() }).await;
                    shown
                        .update(cx, |view, cx| {
                            view.icons = found;
                            cx.notify();
                        })
                        .ok();
                })
                .detach();
                let models = weak.clone();
                cx.spawn(async move |cx: &mut AsyncApp| watch_models(models, cx).await)
                    .detach();
                cx.spawn({
                    let weak = weak.clone();
                    async move |cx: &mut AsyncApp| watch_sessions(home, weak, cx).await
                })
                .detach();
                let flows = weak.clone();
                cx.spawn(async move |cx: &mut AsyncApp| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let now = jiff::Zoned::now();
                        if flows
                            .update(cx, |view, cx| view.flow_tick(&now, cx))
                            .is_err()
                        {
                            return;
                        }
                    }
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

/// 앱과 앱이 띄우는 모든 명령이 터미널에서처럼 CLI를 찾게 한다.
fn find_clis(home: &Path) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let folders = shell::complete(&path, home, &shell);
    if let Some(path) = folders.and_then(|f| std::env::join_paths(f).ok()) {
        // SAFETY: 창을 띄우기 전이라 환경 변수를 읽는 다른 스레드가 없다. 셸의 출력을 읽는
        // 스레드가 남아 있을 수 있지만 환경 변수는 보지 않는다.
        unsafe { std::env::set_var("PATH", path) };
    }
}

async fn watch_sessions(home: PathBuf, view: WeakEntity<Jihwi>, cx: &mut AsyncApp) {
    let path = home.join("Library/Application Support/jihwi/events.sqlite");
    let mut store = None;
    let mut meter: Option<Meter> = None;
    let mut orca_at: Option<Instant> = None;
    loop {
        let with_orca = orca_at.is_none_or(|t| t.elapsed() >= ORCA_REFRESH);
        if with_orca {
            orca_at = Some(Instant::now());
        }
        let Ok((skip, mut known_pids, wants_processes)) = view.read_with(cx, |v, _| {
            (
                v.settings().disconnected.clone(),
                v.known_pids(),
                v.processes_open(),
            )
        }) else {
            return;
        };
        let (home, path, taken, taken_meter) =
            (home.clone(), path.clone(), store.take(), meter.take());
        let result = cx
            .background_spawn(async move {
                let mut store = match taken {
                    Some(store) => store,
                    None => Store::open(&path)?,
                };
                let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
                let mut meter = taken_meter.or_else(|| Meter::new().ok());
                let mut batches = if let Some(m) = meter.as_mut() {
                    m.refresh();
                    let procs = m.procs();
                    provider::scan_with_procs(&home, with_orca, &skip, &procs)
                } else {
                    provider::scan(&home, with_orca, &skip)?
                };
                let vitals = transcript::vitals(&home, &mut batches);
                let talks = jihwi_core::talk::talks(&home, &batches);
                for batch in batches {
                    store.record(&batch, now)?;
                }
                let facts = store.current()?;
                for fact in &facts {
                    if let Fact::Node {
                        address,
                        pid: Some(pid),
                        ..
                    } = fact
                    {
                        known_pids.entry(*pid).or_insert_with(|| address.clone());
                    }
                }
                let snapshot = meter
                    .as_ref()
                    .map(|m| m.snapshot(&known_pids, wants_processes))
                    .unwrap_or_else(metrics::SystemSnapshot::default);
                anyhow::Ok((store, meter, facts, (vitals, talks), snapshot))
            })
            .await;
        let updated = match result {
            Ok((returned, returned_meter, facts, (vitals, talks), snapshot)) => {
                store = Some(returned);
                meter = returned_meter;
                view.update(cx, |view, cx| {
                    view.vitals = vitals;
                    view.talks = talks;
                    view.set_facts(facts, cx);
                    view.set_metrics(snapshot, cx);
                })
            }
            Err(e) => view.update(cx, |view, cx| {
                view.set_error(format!("세션을 읽지 못함: {e:#}"), cx)
            }),
        };
        if updated.is_err() {
            return;
        }
        // 프로세스 목록을 막 열었으면 다음 주기를 기다리지 않고 바로 채운다.
        let waited = Instant::now();
        while waited.elapsed() < REFRESH {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let Ok(need_now) = view.read_with(cx, |v, _| {
                v.processes_open() && v.metrics.processes.is_empty()
            }) else {
                return;
            };
            if need_now {
                break;
            }
        }
    }
}

/// 모델 목록은 드물게 바뀌므로 구독 연결을 바꾸거나 못 읽은 것이 있을 때만 다시 읽는다.
async fn watch_models(view: WeakEntity<Jihwi>, cx: &mut AsyncApp) {
    loop {
        let Ok(skip) = view.read_with(cx, |v, _| v.settings().disconnected.clone()) else {
            return;
        };
        let skipped = skip.clone();
        let found = cx
            .background_spawn(async move { session::models(&skipped) })
            .await;
        let missing = Provider::ALL
            .iter()
            .any(|p| !skip.contains(p) && !found.iter().any(|m| m.provider == *p));
        if view
            .update(cx, |view, cx| view.set_models(found, cx))
            .is_err()
        {
            return;
        }
        let read = Instant::now();
        while !missing || read.elapsed() < MODEL_RETRY {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            match view.read_with(cx, |v, _| v.settings().disconnected == skip) {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => return,
            }
        }
    }
}

async fn watch_budgets(view: WeakEntity<Jihwi>, cx: &mut AsyncApp) {
    loop {
        let Ok(skip) = view.read_with(cx, |v, _| v.settings().disconnected.clone()) else {
            return;
        };
        let skipped = skip.clone();
        let lines = cx
            .background_spawn(async move {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                provider::budgets(&skipped)
                    .into_iter()
                    .map(|(provider, budgets)| {
                        // 프로바이더마다 기본 모델 묶음 하나만 보여준다.
                        let budget = budgets.ok().and_then(|b| b.into_iter().next());
                        BudgetLine {
                            name: provider.name().into(),
                            state: budget
                                .as_ref()
                                .map_or(jihwi_core::budget::BudgetState::Unknown, |b| b.state(now)),
                            note: budget
                                .as_ref()
                                .and_then(|b| b.tightest(now))
                                .map(|w| w.describe(now)),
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
        // 연결을 바꾸면 다음 차례를 기다리지 않고 다시 읽는다.
        let read = Instant::now();
        while read.elapsed() < BUDGET_REFRESH {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if !view
                .read_with(cx, |v, _| v.settings().disconnected == skip)
                .unwrap_or(false)
            {
                break;
            }
        }
    }
}

/// macOS의 '동작 줄이기' 설정
fn system_reduces_motion() -> bool {
    Command::new("defaults")
        .args(["read", "com.apple.universalaccess", "reduceMotion"])
        .output()
        .is_ok_and(|o| o.stdout.starts_with(b"1"))
}
