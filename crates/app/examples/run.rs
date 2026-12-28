//! 나눈 작업을 설치된 CLI로 끝까지 실행하고 합친다. 창은 뜨지 않고 구독 사용량이 조금 든다.
//!
//! `cargo run -p jihwi-app --example run -- <claude|codex|agy|mixed|all> <빈 폴더> [split|board|debate]`
//!
//! `split`은 두 단계를 동시에 하고 세 번째가 그 결과를 이어받는다. 폴더 안에 새 저장소를 만들어 쓴다.
//! `mixed`는 Claude와 agy를 함께 쓰고, 세 번째 단계를 만든 쪽이 아닌 구독이 검토한다.
//! `board`는 독립인 파일 다섯 개를 세션 셋이 나눠 만들고, `debate`는 파일을 고치지 않고 의견만
//! 모은다. `all`로 토론하면 세 구독이 한 자리씩 맡는다.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{Action, AppContext, HeadlessAppContext, px, size};
use jihwi_app::{
    command::{self, Approve, Inbox, NewWork, Open, PlanWork},
    view::Jihwi,
    work::Sink,
};
use jihwi_core::{
    plan::{Pattern, Piece},
    routing::Duty,
    run::Phase,
    session::{Choice, Provider, Session, Update},
    transcript, verify,
};

const LIMIT: Duration = Duration::from_secs(600);

fn git(folder: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .output()?;
    ensure!(output.status.success(), "git {args:?} 실패");
    Ok(())
}

fn piece(title: &str, task: &str, after: &[usize], file: &str, check: &str) -> Piece {
    Piece {
        title: title.into(),
        task: task.into(),
        duty: Some(Duty::T1Code),
        after: after.into(),
        files: vec![file.into()],
        check: check.into(),
        ..Piece::default()
    }
}

/// 순서대로 이어지는 단계와 독립인 단계가 섞인 분담
fn split(mixed: bool) -> Vec<Piece> {
    let mut pieces = vec![
        piece(
            "낱말 파일",
            "Create word.txt containing exactly the word jihwi.",
            &[],
            "word.txt",
            "test \"$(cat word.txt)\" = jihwi",
        ),
        piece(
            "숫자 파일",
            "Create number.txt containing exactly the number 7.",
            &[],
            "number.txt",
            "test \"$(cat number.txt)\" = 7",
        ),
        piece(
            "합친 파일",
            "Read word.txt and number.txt, then create both.txt with one line: the word, a hyphen, the number.",
            &[1, 2],
            "both.txt",
            "test \"$(cat both.txt)\" = jihwi-7",
        ),
    ];
    if mixed {
        pieces[2].duty = Some(Duty::T2Code);
    }
    pieces
}

fn board() -> Vec<Piece> {
    let one = |n: usize| {
        let file = format!("part{n}.txt");
        piece(
            &format!("{n}번 파일"),
            &format!("Create {file} containing exactly the number {n}."),
            &[],
            &file,
            &format!("test \"$(cat {file})\" = {n}"),
        )
    };
    (1..=5).map(one).collect()
}

fn debate() -> Vec<Piece> {
    let mut talk = piece(
        "저장 방식 고르기",
        "README.md를 읽고, 하루에 메모 10개를 쓰는 개인용 명령줄 메모 앱의 저장 방식을 고르세요. \
         후보는 JSON 파일 하나와 SQLite입니다. 각자 다섯 문장 안으로 답하세요.",
        &[],
        "",
        "",
    );
    talk.duty = Some(Duty::T1Judge);
    talk.files.clear();
    talk.compare = true;
    vec![talk]
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    // 단계를 나눌 자격이 있는 모델과 코딩을 맡길 모델
    let claude = |model| (Provider::Claude, model);
    let agy = |model| (Provider::Agy, model);
    let name = args.next().unwrap_or_default();
    let mixed = name == "mixed";
    let models = match name.as_str() {
        "claude" => vec![claude("sonnet")],
        "codex" => vec![(Provider::Codex, "gpt-6.2-sol")],
        "agy" => vec![agy("gemini-4-neon"), agy("gemini-helium")],
        "mixed" => vec![claude("sonnet"), claude("opus"), agy("gemini-4-neon")],
        "all" => vec![
            claude("sonnet"),
            (Provider::Codex, "gpt-6.2-sol"),
            agy("gemini-4-neon"),
        ],
        _ => bail!("claude, codex, agy, mixed, all 중 하나를 고르세요"),
    };
    let folder = PathBuf::from(args.next().context("폴더가 필요함")?).canonicalize()?;
    let (wanted, pieces) = match args.next().as_deref() {
        None | Some("split") => (Pattern::Split, split(mixed)),
        Some("board") => (Pattern::Board, board()),
        Some("debate") => (Pattern::Debate, debate()),
        _ => bail!("split, board, debate 중 하나를 고르세요"),
    };
    ensure!(folder.read_dir()?.next().is_none(), "빈 폴더가 아님");
    let repo = folder.join("repo");
    std::fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["config", "user.name", "jihwi example"])?;
    git(&repo, &["config", "user.email", "example@example.com"])?;
    std::fs::write(repo.join("README.md"), "시험용 저장소\n")?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "-qm", "처음"])?;

    let mut cx = HeadlessAppContext::new(gpui_platform::current_platform(true).text_system());
    let cx = &mut cx;
    cx.update(command::bind);
    let window = cx.open_window(size(px(1180.0), px(720.0)), |window, cx| {
        cx.new(|cx| Jihwi::new(window, cx))
    })?;
    // 화면 쪽 실행기는 한 스레드만 받으므로 사건을 모았다가 여기서 넘긴다.
    let (sender, updates) = mpsc::channel::<(usize, Update)>();
    let sinks: Arc<Mutex<Vec<Sink>>> = Arc::default();
    let kept = sinks.clone();
    window.update(cx, |view, _, cx| {
        view.replace_backend(
            Box::new(move |spec, sink| {
                let mut kept = kept.lock().unwrap();
                let index = kept.len();
                kept.push(sink);
                let sender = sender.clone();
                let sink = move |update| drop(sender.send((index, update)));
                Ok(Box::new(Session::start(spec, sink)?))
            }),
            Arc::new(|_| bail!("쓰지 않음")),
            Arc::new(transcript::history),
            Arc::new(verify::run),
        );
        view.replace_split(Arc::new(move |_, _, _| Ok(pieces.clone())));
        view.load_runs(&folder.join("runs.sqlite"), folder.join("worktrees"));
        view.set_models(
            models
                .into_iter()
                .map(|(provider, model)| Choice {
                    provider,
                    model: model.into(),
                    name: model.into(),
                    efforts: vec!["low".into()],
                })
                .collect(),
            cx,
        );
    })?;
    let press = |cx: &mut HeadlessAppContext, action: Box<dyn Action>| -> Result<()> {
        window.update(cx, |_, window, cx| window.dispatch_action(action, cx))?;
        cx.run_until_parked();
        Ok(())
    };
    let write = |cx: &mut HeadlessAppContext, text: &str| -> Result<()> {
        window.update(cx, |view, window, cx| view.type_text(text, window, cx))?;
        cx.run_until_parked();
        Ok(())
    };
    press(cx, Box::new(NewWork))?;
    write(cx, "시험용 작업")?;
    press(cx, Box::new(Open))?;
    write(cx, &repo.display().to_string())?;
    press(cx, Box::new(PlanWork))?;
    let pattern = window.update(cx, |view, _, _| view.plan().map(|p| p.pattern))?;
    let warning = window.update(cx, |view, _, _| view.warning().map(str::to_owned))?;
    ensure!(
        pattern == Some(wanted),
        "{}이 아님: {pattern:?} {warning:?}",
        wanted.name()
    );
    press(cx, Box::new(Open))?;

    let start = Instant::now();
    let mut shown = Vec::new();
    let mut refused = 0;
    loop {
        let phases = window.update(cx, |view, _, _| {
            let run = view.run_now();
            run.map(|r| r.parts.iter().map(|p| p.phase.clone()).collect::<Vec<_>>())
        })?;
        let warning = window.update(cx, |view, _, _| view.warning().map(str::to_owned))?;
        let phases = phases.with_context(|| format!("시작하지 못함: {warning:?}"))?;
        if phases != shown {
            println!("{:>3}초 {phases:?}", start.elapsed().as_secs());
            shown = phases.clone();
        }
        if phases.iter().all(Phase::done) {
            window.update(cx, |view, _, _| {
                for part in view.run_now().iter().flat_map(|r| &r.parts) {
                    let (review, other) = (&part.review, &part.answered_by);
                    println!("  검토 {review:?}, 다른 모델의 답 {other:?}");
                    if wanted == Pattern::Debate {
                        println!("결론\n{}", part.result);
                    }
                }
            })?;
            break;
        }
        let failed = phases
            .iter()
            .any(|p| matches!(p, Phase::Failed(_) | Phase::Doubtful(_)));
        if failed || start.elapsed() > LIMIT {
            window.update(cx, |view, _, _| view.close_all())?;
            bail!("끝까지 가지 못함");
        }
        if let Ok((index, update)) = updates.recv_timeout(Duration::from_millis(200)) {
            let ask = match &update {
                Update::Ask(ask) => Some(ask.clone()),
                Update::Error(_) | Update::Exited(_) => {
                    println!("  {index}: {update:?}");
                    None
                }
                _ => None,
            };
            (sinks.lock().unwrap()[index])(update);
            cx.run_until_parked();
            if let Some(ask) = ask.as_ref().filter(|_| wanted == Pattern::Debate) {
                // 토론에서는 앱이 스스로 거부한다.
                let waiting = window.update(cx, |view, _, _| view.waiting_asks())?;
                ensure!(waiting == 0, "토론의 승인 요청이 남음: {}", ask.title);
                println!("  {index}: 앱이 거부 {} {:?}", ask.title, ask.detail);
                refused += 1;
            } else if let Some(ask) = ask {
                println!("  {index}: 허용 {} {:?}", ask.title, ask.detail);
                ensure!(ask.risk.is_none(), "예상하지 못한 위험한 명령");
                press(cx, Box::new(Inbox))?;
                cx.advance_clock(Duration::from_millis(500));
                press(cx, Box::new(Approve))?;
            }
        }
        cx.run_until_parked();
    }
    println!(
        "띄운 세션 {}개, 앱이 거부한 요청 {refused}개",
        sinks.lock().unwrap().len()
    );
    let files = || -> Result<Vec<String>> {
        let mut names: Vec<String> = repo
            .read_dir()?
            .map(|f| Ok(f?.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_>>()?;
        names.retain(|n| n != ".git" && n != "README.md");
        names.sort();
        Ok(names)
    };
    ensure!(files()?.is_empty(), "승인하기 전에 합쳐짐: {:?}", files()?);
    // 승인 요청을 모아 보는 화면을 닫고 작업 화면으로 돌아온다.
    let open = window.update(cx, |view, _, _| view.purpose())?;
    if open != jihwi_app::work::Purpose::Run {
        press(cx, Box::new(PlanWork))?;
    }
    press(cx, Box::new(Open))?;
    press(cx, Box::new(Open))?;
    for _ in 0..50 {
        if window.update(cx, |view, _, _| view.run_now().is_none())? {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        cx.advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
    let made = match wanted {
        Pattern::Split => vec![
            ("both.txt".to_owned(), "jihwi-7".to_owned()),
            ("number.txt".into(), "7".into()),
            ("word.txt".into(), "jihwi".into()),
        ],
        Pattern::Board => (1..=5)
            .map(|n| (format!("part{n}.txt"), n.to_string()))
            .collect(),
        // 토론은 아무것도 만들지 않는다.
        _ => Vec::new(),
    };
    let names: Vec<&String> = made.iter().map(|(name, _)| name).collect();
    ensure!(
        files()?.iter().eq(names),
        "만든 파일이 다름: {:?}",
        files()?
    );
    for (name, wanted) in &made {
        let text = std::fs::read_to_string(repo.join(name))?;
        ensure!(text.trim() == wanted, "{name}의 내용이 다름: {text}");
    }
    ensure!(
        !folder.join("worktrees").join("0").exists(),
        "작업용 폴더가 남음"
    );
    println!("끝맺음: {:?}", files()?);
    Ok(())
}
