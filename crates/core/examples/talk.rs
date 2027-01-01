//! 이 컴퓨터의 세션이 하위 세션과 주고받은 횟수와 세는 데 걸린 시간을 적는다.

use std::time::Instant;

use jihwi_core::{provider, talk};

fn main() -> anyhow::Result<()> {
    let home = std::env::home_dir().unwrap_or_default();
    let batches = provider::scan(&home, true, &[])?;
    // 긴 기록은 여러 번에 나누어 읽는다.
    for _ in 0..5 {
        let start = Instant::now();
        let talks = talk::talks(&home, &batches);
        let took = start.elapsed();
        let sum = |count: fn(&talk::Talk) -> u32| talks.values().map(count).sum::<u32>();
        println!(
            "{took:?}: 하위 {}개, 명령 {}번, 보고 {}번, 세는 중 {}개",
            talks.len(),
            sum(|t| t.orders),
            sum(|t| t.reports),
            talks.values().filter(|t| t.counting).count()
        );
    }
    for (address, talk) in talk::talks(&home, &batches) {
        let kind = address.split(':').next().unwrap_or_default();
        println!("{kind} 명령 {} 보고 {}", talk.orders, talk.reports);
    }
    Ok(())
}
