//! 같은 저장소에서 나눈 작업 둘을 설치된 CLI로 함께 돌리고 차례로 합친다. 구독 사용량이 조금 든다.
//!
//! `cargo run -p jihwi-app --example pair -- <빈 폴더>`
//!
//! 두 작업이 README.md의 같은 줄을 고치므로 두 번째는 충돌한다. 그때 원래 폴더가
//! 그대로인지 보고, 새 세션에 맡겨 풀고 합친다.
//! 단계는 모두 넷이지만 동시에 도는 세션은 셋을 넘지 않아야 한다.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{Action, AppContext, HeadlessAppContext, WindowHandle, px, size};
use jihwi_app::{
    command::{self, Approve, Dismiss, Inbox, MoveUp, NewWork, Open, PlanWork},
    view::Jihwi,
    work::{Purpose, Sink},
};
use jihwi_core::{
    plan::Piece,
    routing::Duty,
    run::{Phase, Run},
    session::{Choice, Provider, Session, Update},
    transcript, verify,
};

const LIMIT: Duration = Duration::from_secs(300);
const SESSIONS: usize = 3;

fn git(folder: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .output()?;
    ensure!(output.status.success(), "git {args:?} 실패");
    Ok(String::from_utf8(output.stdout)?)
}

/// 서로 독립인 두 단계. 하나는 두 작업이 함께 고치는 줄을 바꾼다.
fn pieces(word: &str) -> Vec<Piece> {
    let piece = |title: &str, task: String, file: String, check: String| Piece {
        title: title.into(),
        task,
        duty: Some(Duty::T1Code),
        files: vec![file],
        check,
        ..Piece::default()
    };
    vec![
        piece(
            "제목 바꾸기",
            format!("Replace the entire content of README.md with one line: title {word}"),
            "README.md".into(),
            format!("test \"$(cat README.md)\" = 'title {word}'"),
        ),
        piece(
            "낱말 파일",
            format!("Create {word}.txt containing exactly the word {word}."),
            format!("{word}.txt"),
            format!("test \"$(cat {word}.txt)\" = {word}"),
        ),
    ]
}

struct Desk<'a> {
    cx: &'a mut HeadlessAppContext,
    window: WindowHandle<Jihwi>,
}

impl Desk<'_> {
    fn press(&mut self, action: impl Action) -> Result<()> {
        self.window.update(self.cx, |_, window, cx| {
            window.dispatch_action(Box::new(action), cx)
        })?;
        self.cx.run_until_parked();
        Ok(())
    }

    fn write(&mut self, text: &str) -> Result<()> {
        self.window
            .update(self.cx, |view, window, cx| view.type_text(text, window, cx))?;
        self.cx.run_until_parked();
        Ok(())
    }

    fn read<T>(&mut self, look: impl FnOnce(&Jihwi) -> T) -> Result<T> {
        self.window.update(self.cx, |view, _, _| look(view))
    }

    fn begin(&mut self, task: &str, repo: &Path) -> Result<()> {
        self.press(NewWork)?;
        self.write(task)?;
        self.press(Open)?;
        self.write(&repo.display().to_string())?;
        self.press(PlanWork)?;
        self.press(Open)
    }

    fn merge(&mut self) -> Result<String> {
        self.press(Open)?;
        let purpose = self.read(|v| v.purpose())?;
        ensure!(purpose == Purpose::Confirm, "확인창이 아님: {purpose:?}");
        self.press(Open)?;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            self.cx.advance_clock(Duration::from_millis(100));
            self.cx.run_until_parked();
        }
        self.read(|v| v.warning().unwrap_or_default().to_owned())
    }
}

/// 모든 단계가 끝날 때까지 승인하며 기다린다. 동시에 가장 많이 돈 세션 수를 돌려준다.
fn wait(
    desk: &mut Desk,
    updates: &mpsc::Receiver<(usize, Update)>,
    sinks: &Mutex<Vec<Sink>>,
) -> Result<usize> {
    let start = Instant::now();
    let mut shown = Vec::new();
    let mut most = 0;
    loop {
        let phases = |r: &Run| r.parts.iter().map(|p| p.phase.clone()).collect::<Vec<_>>();
        let (now, used) = desk.read(|v| {
            let used: usize = v.all_runs().map(Run::sessions).sum();
            (v.all_runs().map(phases).collect::<Vec<_>>(), used)
        })?;
        most = most.max(used);
        if now != shown {
            println!("{:>3}초 세션 {used}개 {now:?}", start.elapsed().as_secs());
            shown = now;
        }
        if shown.iter().flatten().all(Phase::done) {
            break;
        }
        let failed = |p: &Phase| matches!(p, Phase::Failed(_) | Phase::Doubtful(_));
        if shown.iter().flatten().any(failed) || start.elapsed() > LIMIT {
            desk.window.update(desk.cx, |view, _, _| view.close_all())?;
            bail!("끝까지 가지 못함");
        }
        if let Ok((index, update)) = updates.recv_timeout(Duration::from_millis(200)) {
            let ask = match &update {
                Update::Ask(ask) => Some(ask.clone()),
                _ => None,
            };
            (sinks.lock().unwrap()[index])(update);
            desk.cx.run_until_parked();
            if let Some(ask) = ask {
                ensure!(ask.risk.is_none(), "예상하지 못한 명령: {}", ask.detail);
                desk.press(Inbox)?;
                desk.cx.advance_clock(Duration::from_millis(500));
                desk.press(Approve)?;
            }
        }
        desk.cx.run_until_parked();
    }
    Ok(most)
}

fn main() -> Result<()> {
    let folder = std::env::args().nth(1).context("폴더가 필요함")?;
    let folder = PathBuf::from(folder).canonicalize()?;
    ensure!(folder.read_dir()?.next().is_none(), "빈 폴더가 아님");
    let repo = folder.join("repo");
    std::fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["config", "user.name", "jihwi example"])?;
    git(&repo, &["config", "user.email", "example@example.com"])?;
    std::fs::write(repo.join("README.md"), "시험용 저장소\n")?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "-qm", "처음"])?;
    let settings = folder.join("settings.json");
    std::fs::write(&settings, format!("{{\"sessions\": {SESSIONS}}}"))?;

    let mut cx = HeadlessAppContext::new(gpui_platform::current_platform(true).text_system());
    let cx = &mut cx;
    cx.update(command::bind);
    let window = cx.open_window(size(px(1180.0), px(720.0)), |window, cx| {
        cx.new(|cx| Jihwi::new(window, cx))
    })?;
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
        view.replace_split(Arc::new(|request, _, _| Ok(pieces(&request.task))));
        view.load_settings(settings);
        view.load_runs(&folder.join("runs.sqlite"), folder.join("worktrees"));
        let choice = |provider, model: &str| Choice {
            provider,
            model: model.into(),
            name: model.into(),
            efforts: vec!["low".into()],
        };
        view.set_models(
            vec![
                choice(Provider::Claude, "sonnet"),
                choice(Provider::Codex, "gpt-6.2-sol"),
            ],
            cx,
        );
    })?;
    let mut desk = Desk { cx, window };
    desk.begin("alpha", &repo)?;
    desk.press(Dismiss)?;
    desk.begin("beta", &repo)?;
    println!("알림: {:?}", desk.read(|v| v.warning().map(str::to_owned))?);

    let most = wait(&mut desk, &updates, &sinks)?;
    ensure!(desk.read(|v| v.all_runs().count())? == 2);
    ensure!(most <= SESSIONS, "세션이 {most}개까지 돌았음");
    println!("동시에 가장 많이 돈 세션 {most}개");

    let readme = || std::fs::read_to_string(repo.join("README.md"));
    ensure!(readme()?.contains("시험용"), "승인하기 전에 합쳐짐");
    while desk.read(|v| v.purpose())? != Purpose::Runs {
        if desk.read(|v| v.purpose())? == Purpose::Find {
            desk.press(PlanWork)?;
        } else {
            desk.press(Dismiss)?;
        }
    }
    desk.press(MoveUp)?;
    desk.press(Open)?;
    println!("첫 작업: {}", desk.merge()?);
    ensure!(readme()?.trim() == "title alpha" && repo.join("alpha.txt").exists());
    desk.press(PlanWork)?;
    let said = desk.merge()?;
    println!("둘째 작업: {}", said.lines().next().unwrap_or_default());
    ensure!(said.contains("충돌"), "충돌을 알리지 않음");
    ensure!(readme()?.trim() == "title alpha" && !repo.join("beta.txt").exists());
    ensure!(git(&repo, &["status", "--porcelain"])?.is_empty());
    ensure!(desk.read(|v| v.all_runs().count())? == 1, "작업이 사라짐");
    println!("원래 폴더는 그대로임. 이제 새 세션이 충돌을 푼다");
    desk.press(Open)?;
    desk.press(Open)?;
    wait(&mut desk, &updates, &sinks)?;
    ensure!(!repo.join("beta.txt").exists(), "승인하기 전에 합쳐짐");
    let (answer, review) = desk.read(|v| {
        let part = v.run_now().and_then(|r| r.parts.last());
        part.map(|p| (p.result.clone(), p.review.clone()))
            .unwrap_or_default()
    })?;
    println!("세션의 답: {answer}\n검토: {review:?}");
    while desk.read(|v| v.purpose())? != Purpose::Run {
        desk.press(PlanWork)?;
    }
    for _ in 0..5 {
        desk.press(MoveUp)?;
    }
    println!("다시 합치기: {}", desk.merge()?);
    ensure!(repo.join("alpha.txt").exists() && repo.join("beta.txt").exists());
    ensure!(desk.read(|v| v.all_runs().count())? == 0, "작업이 남음");
    println!("README.md: {}", readme()?.trim());
    desk.window.update(desk.cx, |view, _, _| view.close_all())?;
    Ok(())
}
