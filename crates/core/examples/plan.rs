//! 할 일을 실제 CLI로 나누고 배치한 계획을 보여준다. 폴더는 읽기만 하고 사용량이 조금 든다.
//!
//! `cargo run -p jihwi-core --example plan -- <claude|codex|agy> <폴더> "할 일"`

use std::{collections::HashMap, sync::atomic::AtomicBool, time::Instant};

use anyhow::{Context, Result};
use jihwi_core::{
    plan::Plan,
    planner::{self, Request},
    routing::{Duty, Rules},
    session::{self, Provider},
};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let provider = args.next().as_deref().and_then(Provider::named);
    let provider = provider.context("claude, codex, agy 중 하나를 고르세요")?;
    let cwd = args.next().context("폴더가 필요함")?.into();
    let task = args.next().context("할 일이 필요함")?;
    let rules = Rules::default();
    let models = session::models(&[]);
    let own: Vec<_> = models
        .iter()
        .filter(|m| m.provider == provider)
        .cloned()
        .collect();
    let route = rules
        .route(&Duty::T1Judge.into(), &own, &HashMap::new())
        .context("쓸 수 있는 모델이 없음")?;
    let choice = &own[route.model];
    let request = Request {
        task,
        cwd,
        provider,
        model: choice.model.clone(),
        effort: choice.efforts.get(route.effort).cloned(),
    };
    let start = Instant::now();
    let pieces = planner::split(&request, &rules, &AtomicBool::new(false))?;
    println!(
        "{} {:?}, {:.0?}",
        request.model,
        request.effort,
        start.elapsed()
    );
    let mut plan = Plan::new(&request.task, pieces)?;
    plan.assign(&rules, &models, &HashMap::new());
    println!(
        "{}: {}. 세션 {}개, 동시에 {}개",
        plan.pattern.name(),
        plan.reason,
        plan.sessions(),
        plan.together
    );
    for (at, step) in plan.steps.iter().enumerate() {
        let after: Vec<usize> = step.after.iter().map(|i| i + 1).collect();
        println!(
            "{}. {} {:?} 앞 {after:?} 파일 {:?}",
            at + 1,
            step.title,
            step.duty,
            step.files
        );
        println!("   완료 조건: {}", step.goal().unwrap_or("없음".into()));
        if let Some(a) = &step.assigned {
            println!("   {} {:?}, {}", a.model, a.effort, a.reason);
        }
    }
    Ok(())
}
