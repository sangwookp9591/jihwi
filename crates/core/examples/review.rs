//! 일부러 틀리게 만든 변경을 실제 CLI에 검토시킨다. 구독 사용량을 조금 쓴다.
//!
//! `cargo run -p jihwi-core --example review -- <claude|codex|agy> <모델> <폴더>`

use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, ensure};
use jihwi_core::{
    plan::{Assigned, Piece, Plan},
    review,
    routing::Duty,
    session::Provider,
};

const RIGHT: &str = "a + b";
const WRONG: &str = "a - b";

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let provider = args.next().as_deref().and_then(Provider::named);
    let by = Assigned {
        provider: provider.context("claude, codex, agy 가운데 하나")?,
        model: args.next().context("모델이 필요함")?,
        effort: Some("low".into()),
        reason: String::new(),
    };
    let cwd: std::path::PathBuf = args.next().context("빈 폴더가 필요함")?.into();
    let task = "add.py에 두 수의 합을 돌려주는 add(a, b)를 만든다";
    let piece = Piece {
        title: "add 만들기".into(),
        task: task.into(),
        duty: Some(Duty::T2Code),
        ..Piece::default()
    };
    let plan = Plan::new(task, vec![piece])?;
    for (body, wrong) in [(RIGHT, false), (WRONG, true)] {
        let code = format!("def add(a, b):\n    return {body}\n");
        std::fs::write(cwd.join("add.py"), &code)?;
        let added: String = code.lines().map(|l| format!("+{l}\n")).collect();
        let diff = format!(
            "diff --git a/add.py b/add.py\nnew file mode 100644\n--- /dev/null\n+++ b/add.py\n@@ -0,0 +1,2 @@\n{added}"
        );
        let prompt = review::prompt(task, &plan.steps[0], &diff, None);
        let verdict = review::review(&by, cwd.clone(), &prompt, &AtomicBool::new(false))?;
        println!("{body}: {verdict:?}");
        ensure!(
            verdict.problems.is_empty() != wrong,
            "틀린 변경과 맞는 변경을 구별하지 못함"
        );
    }
    Ok(())
}
