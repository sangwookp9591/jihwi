//! 지금 쓸 수 있는 모델과 남은 사용량으로 자동 선택이 어떻게 되는지 보여준다. 모델은 부르지 않는다.
//!
//! `cargo run -p jihwi-core --example route -- "할 일" ...`

use std::collections::HashMap;

use jihwi_core::{budget::BudgetState, provider, routing::Rules, session};

fn main() {
    let now = jiff::Timestamp::now().as_second();
    let (models, budgets) = std::thread::scope(|s| {
        let models = s.spawn(|| session::models(&[]));
        let budgets = provider::budgets(&[]);
        (models.join().unwrap_or_default(), budgets)
    });
    let mut states = HashMap::new();
    for (provider, budgets) in budgets {
        let budget = budgets.ok().and_then(|b| b.into_iter().next());
        let state = budget
            .as_ref()
            .map_or(BudgetState::Unknown, |b| b.state(now));
        let note = budget.and_then(|b| Some(b.tightest(now)?.describe(now)));
        println!("{} {state:?} {}", provider.name(), note.unwrap_or_default());
        states.insert(provider, state);
    }
    let rules = Rules::default();
    for task in std::env::args().skip(1) {
        match rules.route(&rules.guess(&task), &models, &states) {
            Some(route) => {
                let choice = &models[route.model];
                let effort = choice.efforts.get(route.effort);
                println!("{task}\n  {} {effort:?}, {}", choice.model, route.reason);
            }
            None => println!("{task}\n  쓸 수 있는 모델 없음"),
        }
    }
}
