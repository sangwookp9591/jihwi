//! 봇이 끝냈다고 한 일을 설치된 CLI가 어떻게 판정하는지 확인한다. 구독 사용량이 든다.
//!
//! `cargo run -p jihwi-core --example errand -- <claude|codex|agy> <모델> <git 폴더> <맡긴 일> <완료 기준> <봇의 답>`

use std::path::PathBuf;

use anyhow::{Result, bail};
use jihwi_core::{
    errand::{self, Claim},
    plan::Assigned,
    session::Provider,
    worktree,
};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [provider, model, cwd, goal, done_when, answer] = args.as_slice() else {
        bail!("인자 여섯 개가 필요함");
    };
    let by = Assigned {
        provider: match provider.as_str() {
            "claude" => Provider::Claude,
            "agy" => Provider::Agy,
            "codex" => Provider::Codex,
            _ => bail!("claude, codex, agy 중 하나를 고르세요"),
        },
        model: model.clone(),
        effort: Some("low".into()),
        reason: String::new(),
    };
    let cwd = PathBuf::from(cwd);
    let diff = worktree::changes(&cwd, None)?;
    let claim = Claim {
        goal: goal.clone(),
        done_when: done_when.clone(),
        answer: answer.clone(),
        checked: Vec::new(),
        diff: diff.clone(),
    };
    let prompt = errand::prompt(&claim);
    let verdict = errand::inspect(&by, &cwd, &prompt, &Default::default())?;
    println!("{:?}\n{}", verdict.mark(), verdict.text());
    println!(
        "파일이 그대로인지: {}",
        worktree::changes(&cwd, None)? == diff
    );
    Ok(())
}
