//! 끝난 작업의 QA와 봇의 판단을 설치된 CLI로 확인한다. 구독 사용량이 든다.
//!
//! `cargo run -p jihwi-core --example qa -- <claude|codex> <모델> <변경이 있는 git 폴더> <맡긴 일> [ego|http|terminal]`

use std::{path::PathBuf, sync::mpsc, time::Duration};

use anyhow::{Context, Result, bail};
use jihwi_core::{
    keeper::{self, Scene},
    plan::Assigned,
    qa::{self, Plan, Target, Tool},
    review,
    session::{Agent, Grant, Provider, Session, Spec, Update},
    worktree,
};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let provider = match args.next().as_deref() {
        Some("claude") => Provider::Claude,
        Some("codex") => Provider::Codex,
        _ => bail!("claude, codex 중 하나를 고르세요"),
    };
    let model = args.next().context("모델이 필요함")?;
    let cwd = PathBuf::from(args.next().context("폴더가 필요함")?);
    let task = args.next().context("맡긴 일이 필요함")?;
    let grant = Grant::Commands;
    let mut plan = Plan::new(grant);
    match args.next().as_deref() {
        Some("ego") => plan.turn(Tool::EgoBrowser),
        Some("http") => plan.turn(Tool::Http),
        Some("terminal") => plan.turn(Tool::Terminal),
        _ => {}
    }
    let diff = worktree::changes(&cwd, None)?;
    let (tx, rx) = mpsc::channel();
    let spec = Spec {
        provider,
        model: Some(model.clone()),
        resume: None,
        effort: Some("low".into()),
        cwd: cwd.clone(),
        prompt: qa::prompt(
            &plan,
            &Target {
                task: &task,
                diff: &diff,
                guide: "",
                refused: &[],
                role: "",
            },
        ),
        read_only: false,
        grant,
        wide: false,
    };
    let session = Session::start(&spec, move |u| drop(tx.send(u)))?;
    let mut answer = String::new();
    loop {
        let update = rx
            .recv_timeout(Duration::from_secs(180))
            .context("응답 없음")?;
        match update {
            // 앱이 대신 받지 않는 요청은 사람 자리에서 거부한다.
            Update::Ask(ask) => {
                let own = ask.harmless(grant.auto(), &cwd);
                println!("  물음: {} → 앱이 허용 {own}", ask.title);
                session.answer(&ask.id, own);
            }
            Update::Tool(tool) => println!("  {}", tool.lines().next().unwrap_or_default()),
            Update::Text(text) => answer = text,
            Update::Error(e) => println!("  오류: {e}"),
            Update::Idle => break,
            Update::Exited(e) => bail!("도중에 끝남: {e:?}"),
            _ => {}
        }
    }
    session.close();
    let (answer, tip) = qa::take_tip(&answer);
    println!("다음 QA에도 쓸 것: {tip:#?}");
    println!(
        "{answer}\n\n판정: {:?}",
        review::said(&answer).map(|v| v.problems.len())
    );
    println!(
        "파일이 그대로인지: {}",
        worktree::changes(&cwd, None)? == diff
    );

    let [(bot, _), ..] = keeper::templates();
    let scene = Scene {
        task,
        answer: "다 고쳤습니다.".into(),
        checked: vec![format!("QA 답: {answer}")],
        ..Scene::default()
    };
    let by = Assigned {
        provider,
        model,
        effort: Some("low".into()),
        reason: String::new(),
    };
    let prompt = keeper::prompt(&bot, "", &scene);
    println!(
        "봇: {:#?}",
        keeper::decide(&by, cwd, &prompt, &Default::default())?
    );
    Ok(())
}
