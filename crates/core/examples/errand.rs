//! 봇이 끝냈다고 한 일을 설치된 CLI가 어떻게 판정하는지 확인한다. 구독 사용량이 든다.
//!
//! `cargo run -p jihwi-core --example errand -- <claude|codex|agy> <모델> <git 폴더> <맡긴 일> <완료 기준> <봇의 답>`
//!
//! 뒤에 더 붙일 수 있는 것: `session=<세션 주소>`, `ran=<명령과 출력을 적은 파일>`,
//! `check=<확인 명령>`, `base=<시작한 커밋>`

use std::path::PathBuf;

use anyhow::{Result, bail};
use jihwi_core::{
    errand::{self, Claim},
    plan::Assigned,
    session::Provider,
    transcript, verify, worktree,
};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(([provider, model, cwd, goal, done_when, answer], more)) = args.split_first_chunk()
    else {
        bail!("인자 여섯 개가 필요함");
    };
    let more = |name: &str| {
        let mut all = more.iter();
        all.find_map(|a| a.strip_prefix(name)?.strip_prefix('='))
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
    let stop = Default::default();
    let mut checked = Vec::new();
    let mut ran = String::new();
    if let Some(command) = more("check") {
        checked.push(verify::run(command, &cwd, &stop)?.evidence(command));
    }
    if let Some(address) = more("session") {
        let runs = transcript::runs(address)?;
        checked.extend(runs.sent_out());
        ran = runs.shown();
    }
    if let Some(file) = more("ran") {
        ran = std::fs::read_to_string(file)?;
    }
    if let Some(base) = more("base") {
        checked.push(worktree::since(&cwd, base)?);
    }
    let diff = worktree::changes(&cwd, more("base"))?;
    println!(
        "앱이 확인한 것: {checked:#?}\n명령 기록 {}자",
        ran.chars().count()
    );
    let claim = Claim {
        goal: goal.clone(),
        done_when: done_when.clone(),
        answer: answer.clone(),
        checked,
        ran,
        diff: diff.clone(),
    };
    let verdict = errand::inspect(&by, &cwd, &errand::prompt(&claim), &stop)?;
    println!("{:?}\n{}", verdict.mark(), verdict.text());
    println!(
        "파일이 그대로인지: {}",
        worktree::changes(&cwd, more("base"))? == diff
    );
    Ok(())
}
