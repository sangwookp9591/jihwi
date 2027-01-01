//! 창 없이 진짜 앱을 켜고, 파일에 적은 대로 키를 눌러 쓴다. Jihwi로 Jihwi를 고칠 때와 실제 CLI로
//! 처음부터 끝까지 확인할 때 쓴다.
//!
//! `cargo run -p jihwi-app --example operate -- <자료 폴더>`
//!
//! 설정, 기록, 워크플로우, 작업용 폴더는 모두 `<자료 폴더>`에 두므로 쓰던 앱과 섞이지 않는다. CLI의
//! 로그인은 그대로 쓰니 구독 사용량이 든다. `<자료 폴더>/do`에 한 줄에 하나씩 적으면 차례로 하고 지운다.
//!
//! - `key cmd-i`: 키를 누른다. 빈칸으로 여러 개
//! - `text 글`: 글을 적는다
//! - `click 300 200`: 그 자리를 누른다
//! - `scroll 600 400 300`: 그 자리에서 300만큼 내린다
//! - `shot 이름`: 화면을 `<자료 폴더>/이름.png`로 저장한다
//! - `quit`: 세션을 모두 끝내고 나간다

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use gpui::{
    AppContext, HeadlessAppContext, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, point, px, size,
};
use jihwi_app::{command, view::Jihwi};
use jihwi_core::{living, session};

const STEP: Duration = Duration::from_millis(100);

fn main() -> Result<()> {
    let home = PathBuf::from(std::env::args().nth(1).context("자료 폴더가 필요함")?);
    std::fs::create_dir_all(&home)?;
    let home = home.canonicalize()?;
    let text = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    // 세션과 명령은 진짜 프로세스라 다른 스레드에서 답이 온다.
    cx.allow_parking();
    cx.update(|cx| {
        command::bind(cx);
        cx.set_reduce_motion(true);
    });
    let models = session::models(&[]);
    for model in &models {
        println!(
            "모델 {} {} {:?}",
            model.provider.name(),
            model.model,
            model.efforts
        );
    }
    let folder = home.clone();
    let window = cx.open_window(size(px(1320.0), px(860.0)), |window, cx| {
        cx.new(|cx| {
            let mut view = Jihwi::new(window, cx);
            view.load_settings(folder.join("settings.json"));
            view.load_runs(&folder.join("runs.sqlite"), folder.join("worktrees"));
            view.load_flows(folder.join("library"), None, cx);
            view.set_models(models, cx);
            view
        })
    })?;
    let any = window.into();
    let orders = home.join("do");
    let (mut ticked, mut said) = (Instant::now(), String::new());
    loop {
        std::thread::sleep(STEP);
        cx.advance_clock(STEP);
        cx.run_until_parked();
        if ticked.elapsed() >= Duration::from_secs(1) {
            // 뒤에서 오래 걸린 명령만큼 앱의 시계도 맞춘다.
            cx.advance_clock(ticked.elapsed().saturating_sub(Duration::from_secs(1)));
            ticked = Instant::now();
            window.update(&mut cx, |view, _, cx| {
                view.flow_tick(&jiff::Zoned::now(), cx)
            })?;
            cx.run_until_parked();
        }
        let now = window.update(&mut cx, |view, _, _| state(view))?;
        if now != said {
            println!("[{}] {now}", jiff::Zoned::now().strftime("%H:%M:%S"));
            said = now;
        }
        let Ok(lines) = std::fs::read_to_string(&orders) else {
            continue;
        };
        std::fs::remove_file(&orders)?;
        for line in lines.lines().map(str::trim).filter(|l| !l.is_empty()) {
            println!("> {line}");
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "quit" => {
                    window.update(&mut cx, |view, _, _| view.leave_all())?;
                    living::end_all();
                    return Ok(());
                }
                "shot" => cx
                    .capture_screenshot(any)?
                    .save(home.join(format!("{rest}.png")))?,
                "key" | "text" => {
                    let keys: Vec<String> = match word {
                        "key" => rest.split(' ').map(str::to_owned).collect(),
                        _ => rest.chars().map(String::from).collect(),
                    };
                    for key in keys {
                        // 누를 키는 몇 개뿐이라 남겨 두어도 된다.
                        let key = match key.as_str() {
                            " " => "space",
                            key => String::leak(key.to_owned()),
                        };
                        let key = Keystroke::parse(key)?;
                        cx.update_window(any, |_, window, cx| {
                            window.dispatch_keystroke(key, cx);
                        })?;
                        cx.run_until_parked();
                    }
                }
                "click" => {
                    let (x, y) = rest.split_once(' ').context("자리는 `x y`로 적음")?;
                    let position = point(px(x.parse()?), px(y.parse()?));
                    cx.update_window(any, |_, window, cx| {
                        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
                        let down = MouseDownEvent {
                            position,
                            modifiers,
                            button,
                            click_count: 1,
                            first_mouse: false,
                        };
                        window.dispatch_event(PlatformInput::MouseDown(down), cx);
                        let up = MouseUpEvent {
                            position,
                            modifiers,
                            button,
                            click_count: 1,
                        };
                        window.dispatch_event(PlatformInput::MouseUp(up), cx);
                    })?;
                }
                "scroll" => {
                    let mut numbers = rest.split(' ').map(str::parse::<f32>);
                    let mut next = || numbers.next().context("`x y 내릴만큼`으로 적음");
                    let (x, y, down) = (next()??, next()??, next()??);
                    let wheel = ScrollEvent {
                        position: point(px(x), px(y)),
                        delta: ScrollDelta::Pixels(point(px(0.0), px(-down))),
                        ..Default::default()
                    };
                    cx.update_window(any, |_, window, cx| {
                        window.dispatch_event(PlatformInput::Scroll(wheel), cx);
                    })?;
                }
                _ => println!("모르는 말: {line}"),
            }
            // 눌러서 시작한 일과 승인 화면의 잠깐 잠금이 끝나기를 기다린다.
            for _ in 0..6 {
                std::thread::sleep(STEP);
                cx.advance_clock(STEP);
                cx.run_until_parked();
            }
        }
    }
}

/// 단계와 PR의 상태, 아래 한 줄. 바뀔 때만 적는다.
fn state(view: &Jihwi) -> String {
    let runs = view.all_runs().map(|run| {
        let steps = run.plan.steps.iter().enumerate().map(|(i, step)| {
            let part = &run.parts[i];
            let model = step.assigned.as_ref().map(|a| a.model.as_str());
            let (model, tries) = (model.unwrap_or("-"), part.attempts);
            format!("{}({model}) {} {tries}", step.title, run.state(i))
        });
        let steps: Vec<_> = steps.collect();
        let pull = run.watch.as_ref().map(|w| format!(" | {}", w.status()));
        format!("{}{}", steps.join(" / "), pull.unwrap_or_default())
    });
    let runs: Vec<_> = runs.collect();
    format!(
        "{} || 답을 기다림 {} || {}",
        runs.join("\n"),
        view.waiting(),
        view.warning().unwrap_or_default()
    )
}
