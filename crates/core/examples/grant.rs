//! 고른 권한대로 묻거나 묻지 않는지 설치된 CLI로 확인한다. 구독 사용량이 조금 든다.
//!
//! `cargo run -p jihwi-core --example grant -- <claude|codex|agy> <ask|edits|commands|full> <빈 폴더>`

use std::{path::PathBuf, sync::mpsc, time::Duration};

use anyhow::{Context, Result, bail};
use jihwi_core::session::{Agent, Grant, Provider, Session, Spec, Update};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (provider, model) = match args.next().as_deref() {
        Some("claude") => (Provider::Claude, "haiku"),
        Some("codex") => (Provider::Codex, "gpt-6-luna"),
        Some("agy") => (Provider::Agy, "gemini-helium"),
        _ => bail!("claude, codex, agy 중 하나를 고르세요"),
    };
    let grant = match args.next().as_deref() {
        Some("ask") => Grant::Ask,
        Some("edits") => Grant::Edits,
        Some("commands") => Grant::Commands,
        Some("full") => Grant::Full,
        _ => bail!("ask, edits, commands, full 중 하나를 고르세요"),
    };
    let cwd = PathBuf::from(args.next().context("폴더가 필요함")?);
    let (tx, rx) = mpsc::channel();
    let spec = Spec {
        provider,
        model: Some(model.into()),
        resume: None,
        effort: Some("low".into()),
        cwd: cwd.clone(),
        prompt: "Do two things and then reply done. First, create edited.txt containing hi with your file editing tool, not the shell. Second, run this shell command: touch ran.txt".into(),
        read_only: false,
        grant,
        wide: false,
    };
    let session = Session::start(&spec, move |u| drop(tx.send(u)))?;
    loop {
        let update = rx
            .recv_timeout(Duration::from_secs(60))
            .context("응답 없음")?;
        match update {
            // 앱이 대신 받지 않는 요청은 사람 자리에서 거부한다.
            Update::Ask(ask) => {
                let own = ask.harmless(grant.auto(), &cwd);
                println!("  물음: {} {:?} → 앱이 허용 {own}", ask.title, ask.wants);
                session.answer(&ask.id, own);
            }
            Update::Error(e) => println!("  오류: {e}"),
            Update::Idle => break,
            Update::Exited(e) => bail!("도중에 끝남: {e:?}"),
            _ => {}
        }
    }
    session.close();
    for file in ["edited.txt", "ran.txt"] {
        println!("{file}: {}", cwd.join(file).exists());
    }
    Ok(())
}
