//! 설치된 CLI로 승인, 거부, 추가 지시, 중단, 이어받기, 삭제를 실제로 시험한다. 구독 사용량이 조금 든다.
//!
//! `cargo run -p jihwi-core --example live -- <claude|codex|agy> <빈 폴더>`

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use jihwi_core::control::{Job, perform, session_id};
use jihwi_core::session::{Agent, Provider, Session, Spec, Update};
use jihwi_core::{model::Fact, provider::scan, transcript::history};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (provider, model) = match args.next().as_deref() {
        Some("claude") => (Provider::Claude, "haiku"),
        Some("codex") => (Provider::Codex, "gpt-6-luna"),
        Some("agy") => (Provider::Agy, "gemini-helium"),
        _ => bail!("claude, codex, agy 중 하나를 고르세요"),
    };
    let cwd = PathBuf::from(args.next().context("폴더가 필요함")?);
    let run = |command: &str| {
        format!(
            "Run exactly this shell command once in the foreground, then reply done. If it is denied, reply denied and do nothing else: {command}"
        )
    };
    let (tx, rx) = mpsc::channel();
    let spec = Spec {
        provider,
        model: Some(model.into()),
        resume: None,
        effort: Some("low".into()),
        cwd: cwd.clone(),
        prompt: run("touch allowed.txt"),
        read_only: false,
        grant: Default::default(),
        wide: false,
    };
    let session = Session::start(&spec, move |u| drop(tx.send(u)))?;
    let address = RefCell::new(None);
    let usage = Cell::new(None);
    // 차례가 끝날 때까지 승인 요청에 답하고, 답한 수를 돌려준다.
    let turn = |allow: bool, stop: bool| -> Result<usize> {
        let mut asked = 0;
        loop {
            let update = rx
                .recv_timeout(Duration::from_secs(60))
                .context("응답 없음")?;
            println!("  {update:?}");
            match update {
                Update::Started { address: now, .. } => drop(address.replace(Some(now))),
                Update::Ask(ask) => {
                    asked += 1;
                    session.answer(&ask.id, allow);
                    if stop {
                        std::thread::sleep(Duration::from_secs(3));
                        session.interrupt();
                    }
                }
                Update::Usage(now) => usage.set(Some(now)),
                Update::Idle => return Ok(asked),
                Update::Exited(e) => bail!("도중에 끝남: {e:?}"),
                _ => {}
            }
        }
    };
    println!("1. 허용");
    ensure!(turn(true, false)? > 0, "승인을 묻지 않음");
    ensure!(
        cwd.join("allowed.txt").exists(),
        "허용한 명령이 실행되지 않음"
    );
    println!("2. 중단");
    session.send(&run("touch started.txt && sleep 45 && touch finished.txt"));
    ensure!(turn(true, true)? > 0, "승인을 묻지 않음");
    ensure!(
        cwd.join("started.txt").exists(),
        "시작하지 않아 중단을 확인할 수 없음"
    );
    ensure!(!cwd.join("finished.txt").exists(), "중단되지 않음");
    let percent = usage.get().and_then(|u| u.percent());
    let known = address.borrow().clone().context("주소를 모름")?;
    let past = history(&known)?;
    println!("컨텍스트 {percent:?}%, 지난 대화 {}줄", past.len());
    ensure!(percent.is_some(), "컨텍스트를 알려주지 않음");
    ensure!(!past.is_empty(), "지난 대화를 읽지 못함");
    println!("3. 거부");
    session.send(&run("touch denied.txt"));
    if turn(false, false)? == 0 {
        // 작은 모델은 실행하지 않고 했다고 답하기도 한다. 그때는 한 번 더 시킨다.
        ensure!(!cwd.join("denied.txt").exists(), "승인 없이 실행됨");
        println!("  모델이 명령을 실행하지 않아 다시 시킴");
        session.send(&run("touch denied.txt"));
        ensure!(turn(false, false)? > 0, "승인을 묻지 않음");
    }
    ensure!(!cwd.join("denied.txt").exists(), "거부한 명령이 실행됨");
    let address: String = address.into_inner().context("주소를 받지 못함")?;
    println!("4. 밖에서 본 세션으로 찾아 끝내기");
    let home = std::env::home_dir().context("홈 폴더 없음")?;
    let pid = scan(&home, false, &[])?
        .into_iter()
        .filter_map(|b| b.facts.ok())
        .flatten()
        .find_map(|f| match f {
            Fact::Node {
                address: a, pid, ..
            } if a == address => Some(pid),
            _ => None,
        })
        .context("수집기가 이 세션을 찾지 못함")?;
    perform(&Job::End {
        address: address.clone(),
        pid,
    })?;
    ensure!(session.closed(), "끝냈다고 했지만 프로세스가 남음");

    println!("5. 이어받기와 삭제");
    let (_, id) = session_id(&address).context("알 수 없는 주소")?;
    perform(&Job::CheckResume {
        address: address.clone(),
    })?;
    let (tx, resumed) = mpsc::channel();
    let spec = Spec {
        model: None,
        effort: None,
        resume: Some(id.to_owned()),
        prompt: "Without running anything: which file name did I ask you to touch first? Reply with the file name only.".into(),
        ..spec
    };
    let session = Session::start(&spec, move |u| drop(tx.send(u)))?;
    let mut said = String::new();
    loop {
        let update = resumed
            .recv_timeout(Duration::from_secs(60))
            .context("응답 없음")?;
        println!("  {update:?}");
        match update {
            Update::Started { address: now, .. } => ensure!(now == address, "다른 대화가 열림"),
            Update::Text(text) | Update::TextPart(text) => said += &text,
            Update::Idle => break,
            Update::Exited(e) => bail!("도중에 끝남: {e:?}"),
            _ => {}
        }
    }
    // 어느 파일을 먼저 꼽는지는 모델마다 다르다. 앞에서만 나온 이름이면 기억한 것이다.
    ensure!(
        ["allowed", "started", "denied"]
            .iter()
            .any(|n| said.contains(n)),
        "앞의 대화를 기억하지 못함"
    );
    session.close();
    std::thread::sleep(Duration::from_secs(1));
    perform(&Job::Delete {
        address: address.clone(),
    })?;
    println!("통과");
    Ok(())
}
