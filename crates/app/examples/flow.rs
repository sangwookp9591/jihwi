//! 웹훅을 실제 HTTP로 보내 에러 대응 워크플로우를 설치된 CLI로 끝까지 돌린다. 창은 뜨지 않고 구독
//! 사용량이 조금 든다.
//!
//! `cargo run -p jihwi-app --example flow -- <빈 폴더>`
//!
//! 빈칸이 두 개면 죽는 함수를 두고 그 에러를 알린다. 앱이 스스로 합친 뒤 테스트가 통과하는지 본다.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{AppContext, HeadlessAppContext, px, size};
use jihwi_app::{
    command::{self, Approve, Inbox},
    view::Jihwi,
    work::Sink,
};
use jihwi_core::{
    run::Phase,
    session::{Choice, Provider, Session, Update},
    transcript, verify,
    workflow::{Library, Trigger, example},
};

const LIMIT: Duration = Duration::from_secs(900);
const CHECK: &str = "python3 -m unittest -q";

fn git(folder: &Path, args: &[&str]) -> Result<()> {
    let done = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .status()?;
    ensure!(done.success(), "git {args:?} 실패");
    Ok(())
}

fn main() -> Result<()> {
    let folder = PathBuf::from(std::env::args().nth(1).context("폴더가 필요함")?).canonicalize()?;
    ensure!(folder.read_dir()?.next().is_none(), "빈 폴더가 아님");
    let repo = folder.join("repo");
    std::fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["config", "user.name", "jihwi example"])?;
    git(&repo, &["config", "user.email", "example@example.com"])?;
    std::fs::write(
        repo.join("names.py"),
        "def initials(name):\n    return \"\".join(word[0] for word in name.split(\" \"))\n",
    )?;
    std::fs::write(
        repo.join("test_names.py"),
        "import unittest\n\nfrom names import initials\n\n\nclass Initials(unittest.TestCase):\n    \
         def test_two_words(self):\n        self.assertEqual(initials(\"Ada Lovelace\"), \"AL\")\n",
    )?;
    std::fs::write(repo.join(".gitignore"), "__pycache__/\n")?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "-qm", "처음"])?;

    let library = Library::new(folder.join("home"));
    let mut made = example(repo.clone(), CHECK);
    made.flow.enabled = true;
    made.flow.merge = jihwi_core::run::Merging::App;
    made.flow.triggers = Trigger::from_words("웹훅").into_iter().collect();
    for bot in &made.bots {
        library.save_bot(bot)?;
    }
    library.save(&made.flow)?;
    library.set_secret(&made.flow.id, "example-token".into())?;
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))?
        .local_addr()?
        .port();

    let mut cx = HeadlessAppContext::new(gpui_platform::current_platform(true).text_system());
    let cx = &mut cx;
    cx.update(command::bind);
    let window = cx.open_window(size(px(1180.0), px(720.0)), |window, cx| {
        cx.new(|cx| Jihwi::new(window, cx))
    })?;
    let (sender, updates) = mpsc::channel::<(usize, Update)>();
    let sinks: Arc<Mutex<Vec<Sink>>> = Arc::default();
    let kept = sinks.clone();
    let models = [
        (Provider::Claude, "opus"),
        (Provider::Codex, "gpt-6.2-sol"),
        (Provider::Agy, "gemini-4-neon"),
    ];
    let models = models.map(|(provider, model)| Choice {
        provider,
        model: model.into(),
        name: model.into(),
        efforts: vec!["low".into()],
    });
    window.update(cx, |view, _, cx| {
        view.replace_backend(
            Box::new(move |spec, sink| {
                let mut kept = kept.lock().unwrap();
                let index = kept.len();
                kept.push(sink);
                let sender = sender.clone();
                let sink = move |update| drop(sender.send((index, update)));
                println!("  {index}: {} {:?}", spec.provider.name(), spec.model);
                Ok(Box::new(Session::start(spec, sink)?))
            }),
            Arc::new(|_| bail!("쓰지 않음")),
            Arc::new(transcript::history),
            Arc::new(verify::run),
        );
        view.load_runs(&folder.join("runs.sqlite"), folder.join("worktrees"));
        view.set_models(models.into(), cx);
        view.load_flows(folder.join("home"), Some(port), cx);
    })?;

    let body = r#"{"error":"IndexError: string index out of range","where":"names.py:2 initials","input":"initials(\"Ada  Lovelace\")"}"#;
    let sent = Command::new("curl")
        .args(["-s", "-o", "/dev/null", "-w", "%{http_code}", "-X", "POST"])
        .args(["-H", "Authorization: Bearer example-token", "-d", body])
        .arg(format!("http://127.0.0.1:{port}/hook/error-response"))
        .output()?;
    println!("웹훅 응답 {}", String::from_utf8_lossy(&sent.stdout));

    let start = Instant::now();
    let mut shown = Vec::new();
    let mut last = None;
    loop {
        let now = jiff::Zoned::now();
        window.update(cx, |view, _, cx| view.flow_tick(&now, cx))?;
        cx.run_until_parked();
        let run = window.update(cx, |view, _, _| view.all_runs().next().cloned())?;
        let warning = window.update(cx, |view, _, _| view.warning().map(str::to_owned))?;
        match run {
            Some(run) => {
                let phases: Vec<Phase> = run.parts.iter().map(|p| p.phase.clone()).collect();
                if phases != shown {
                    let labels: Vec<_> = phases.iter().map(Phase::label).collect();
                    println!("{:>3}초 {labels:?}", start.elapsed().as_secs());
                    shown = phases;
                }
                last = Some(run);
            }
            None if last.is_some() => break,
            None => {}
        }
        let stuck = shown
            .iter()
            .find(|p| matches!(p, Phase::Failed(_) | Phase::Doubtful(_)));
        if stuck.is_some() || start.elapsed() > LIMIT {
            window.update(cx, |view, _, _| view.close_all())?;
            bail!("사람을 기다림: {stuck:?} {warning:?}");
        }
        let Ok((index, update)) = updates.recv_timeout(Duration::from_millis(200)) else {
            cx.advance_clock(Duration::from_millis(200));
            continue;
        };
        let ask = match &update {
            Update::Ask(ask) => Some(ask.clone()),
            _ => None,
        };
        (sinks.lock().unwrap()[index])(update);
        cx.run_until_parked();
        let Some(ask) = ask else { continue };
        if window.update(cx, |view, _, _| view.waiting_asks())? == 0 {
            println!("  {index}: 앱이 답함 {} {:?}", ask.title, ask.detail);
            continue;
        }
        println!("  {index}: 사람이 허용 {} {:?}", ask.title, ask.detail);
        ensure!(ask.risk.is_none(), "예상하지 못한 위험한 명령");
        window.update(cx, |_, window, cx| {
            window.dispatch_action(Box::new(Inbox), cx)
        })?;
        cx.run_until_parked();
        cx.advance_clock(Duration::from_millis(500));
        window.update(cx, |_, window, cx| {
            window.dispatch_action(Box::new(Approve), cx)
        })?;
        cx.run_until_parked();
    }
    let run = last.context("시작하지 못함")?;
    println!("판정\n{}", run.parts[3].result);
    println!(
        "선택 {:?}, 세션 {}개",
        run.parts[3].choice,
        sinks.lock().unwrap().len()
    );
    ensure!(run.changed(), "고치지 않기로 함");
    let fixed = Command::new("python3")
        .args([
            "-c",
            "from names import initials; print(initials('Ada  Lovelace'))",
        ])
        .current_dir(&repo)
        .output()?;
    let fixed = String::from_utf8_lossy(&fixed.stdout).trim().to_owned();
    ensure!(fixed == "AL", "고쳐지지 않음: {fixed}");
    println!("{}초 만에 고치고 합침", start.elapsed().as_secs());
    Ok(())
}
