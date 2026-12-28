//! 컨텍스트가 찬 세션을 새 세션에 넘기는 과정을 설치된 CLI로 시험한다. 창은 뜨지 않고 사용량이 조금 든다.
//!
//! `cargo run -p jihwi-app --example handover -- <claude|codex|agy> <빈 폴더>`

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{AppContext, HeadlessAppContext, px, size};
use jihwi_app::{
    command::{self, NewWork, Open},
    view::Jihwi,
    work::Sink,
};
use jihwi_core::{
    session::{Choice, Line, Provider, Session, Spec, Update},
    settings::Settings,
    transcript,
};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (provider, model) = match args.next().as_deref() {
        Some("claude") => (Provider::Claude, "haiku"),
        Some("codex") => (Provider::Codex, "gpt-6-luna"),
        Some("agy") => (Provider::Agy, "gemini-helium"),
        _ => bail!("claude, codex, agy 중 하나를 고르세요"),
    };
    let folder = PathBuf::from(args.next().context("폴더가 필요함")?);
    let file = folder.join("settings.json");
    // 조금만 써도 찬 것으로 보게 한다.
    Settings {
        model: Some(model.into()),
        effort: Some("low".into()),
        full_percent: 1,
        ..Settings::default()
    }
    .save(&file)?;

    let mut cx = HeadlessAppContext::new(gpui_platform::current_platform(true).text_system());
    let cx = &mut cx;
    cx.update(command::bind);
    let window = cx.open_window(size(px(1180.0), px(720.0)), |window, cx| {
        cx.new(|cx| Jihwi::new(window, cx))
    })?;
    // 화면 쪽 실행기는 한 스레드만 받으므로 사건을 모았다가 여기서 넘긴다.
    let (sender, updates) = mpsc::channel::<(usize, Update)>();
    let sinks: Arc<Mutex<Vec<Sink>>> = Arc::default();
    let specs: Arc<Mutex<Vec<Spec>>> = Arc::default();
    let (kept, seen) = (sinks.clone(), specs.clone());
    let cwd = folder.clone();
    window.update(cx, |view, _, cx| {
        view.replace_backend(
            Box::new(move |spec, sink| {
                let mut kept = kept.lock().unwrap();
                let index = kept.len();
                kept.push(sink);
                let spec = Spec {
                    cwd: cwd.clone(),
                    ..spec.clone()
                };
                seen.lock().unwrap().push(spec.clone());
                let sender = sender.clone();
                let sink = move |update| drop(sender.send((index, update)));
                Ok(Box::new(Session::start(&spec, sink)?))
            }),
            Arc::new(|_| bail!("쓰지 않음")),
            Arc::new(transcript::history),
            Arc::new(|_, _, _| bail!("쓰지 않음")),
        );
        view.load_settings(file.clone());
        view.set_models(
            vec![Choice {
                provider,
                model: model.into(),
                name: model.into(),
                efforts: vec!["low".into()],
            }],
            cx,
        );
    })?;

    let say = |cx: &mut HeadlessAppContext, text: &str| -> Result<()> {
        window.update(cx, |view, window, cx| {
            view.type_text(text, window, cx);
            window.dispatch_action(Box::new(Open), cx);
        })?;
        cx.run_until_parked();
        Ok(())
    };
    // 세션이 정한 수만큼 뜨고 마지막 세션의 차례가 끝나고 사용량까지 올 때까지 기다린다.
    let wait = |cx: &mut HeadlessAppContext, session: usize, usage: bool| -> Result<()> {
        let start = Instant::now();
        let (mut idle, mut known) = (false, !usage);
        while !(idle && known) {
            ensure!(start.elapsed() < Duration::from_secs(90), "응답 없음");
            let Ok((index, update)) = updates.recv_timeout(Duration::from_secs(1)) else {
                continue;
            };
            if matches!(
                update,
                Update::Ask(_) | Update::Exited(_) | Update::Error(_)
            ) {
                println!("  {index}: {update:?}");
            }
            if index == session {
                idle |= update == Update::Idle;
                known |= matches!(update, Update::Usage(_));
            }
            (sinks.lock().unwrap()[index])(update);
            cx.run_until_parked();
        }
        Ok(())
    };

    window.update(cx, |_, window, cx| {
        window.dispatch_action(Box::new(NewWork), cx)
    })?;
    cx.run_until_parked();
    say(
        cx,
        "이 작업의 배포 이름은 '파란고래42'로 정했어. 도구를 쓰지 말고 '기억함'이라고만 답해.",
    )?;
    window.update(cx, |view, window, cx| {
        view.type_text(&folder.display().to_string(), window, cx)
    })?;
    cx.run_until_parked();
    window.update(cx, |_, window, cx| {
        window.dispatch_action(Box::new(Open), cx)
    })?;
    cx.run_until_parked();
    let warning = window.update(cx, |view, _, _| view.warning().map(str::to_owned))?;
    ensure!(
        specs.lock().unwrap().len() == 1,
        "시작하지 못함: {warning:?}"
    );
    wait(cx, 0, true)?;
    println!("1. 첫 세션 응답");

    say(cx, "정한 배포 이름이 뭐였지? 도구를 쓰지 말고 이름만 답해.")?;
    wait(cx, 0, false)?;
    ensure!(specs.lock().unwrap().len() == 2, "새 세션을 만들지 않음");
    println!("2. 메모를 받고 새 세션을 시작");
    wait(cx, 1, false)?;
    let answer = window.update(cx, |view, _, _| match view.chat().last() {
        Some(Line::Agent(text)) => text.clone(),
        other => format!("{other:?}"),
    })?;
    println!("3. 새 세션의 답: {answer}");
    ensure!(answer.contains("파란고래42"), "앞 세션의 내용을 모름");
    window.update(cx, |view, _, _| view.close_all())?;
    std::thread::sleep(Duration::from_secs(2));
    Ok(())
}
