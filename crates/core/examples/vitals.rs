//! 이 컴퓨터에서 도는 세션의 모델, effort, 컨텍스트를 읽어 본다. 대화 내용과 이름은 출력하지 않는다.
//!
//! `cargo run -p jihwi-core --example vitals`

use std::time::Instant;

use jihwi_core::{model::Fact, provider, transcript};

fn main() -> anyhow::Result<()> {
    let home = std::env::home_dir().unwrap_or_default();
    let mut batches = provider::scan(&home, false, &[])?;
    let start = Instant::now();
    let vitals = transcript::vitals(&home, &mut batches);
    let first = start.elapsed();
    let start = Instant::now();
    transcript::vitals(&home, &mut batches);
    println!("기록 읽기 {first:.0?}, 다시 읽기 {:.0?}", start.elapsed());
    for fact in batches.iter().flat_map(|b| b.facts.iter().flatten()) {
        let Fact::Node {
            address,
            agent,
            state,
            ..
        } = fact
        else {
            continue;
        };
        let Some(vital) = vitals.get(address) else {
            continue;
        };
        let lines = transcript::history(address).map_or(0, |l| l.len());
        println!(
            "{agent:7} {state:8} {:24} {:7} {:?} 대화 {lines}줄",
            vital.model.as_deref().unwrap_or("?"),
            vital.effort.as_deref().unwrap_or("?"),
            vital.usage.map(|u| (u.used, u.size, u.percent())),
        );
    }
    Ok(())
}
