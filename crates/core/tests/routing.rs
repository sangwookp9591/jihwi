use std::collections::HashMap;

use jihwi_core::{
    budget::BudgetState::{self, *},
    model::Fact,
    routing::{Kind, route},
    session::{
        Choice,
        Provider::{self, *},
    },
    settings::{Settings, WhenFull},
};

fn models() -> Vec<Choice> {
    let choice = |provider, model: &str| Choice {
        provider,
        model: model.into(),
        name: model.into(),
        efforts: ["low", "medium", "high"].map(Into::into).into(),
    };
    vec![
        choice(Claude, "opus"),
        choice(Claude, "sonnet"),
        choice(Claude, "haiku"),
        choice(Codex, "gpt-6-luna"),
        choice(Codex, "gpt-6.1-terra"),
        choice(Codex, "gpt-6.2-astra"),
        choice(Codex, "gpt-6.3-astra"),
        choice(Codex, "gpt-6.2-sol"),
        choice(Agy, "gemini-4-neon"),
        choice(Agy, "gemini-helium"),
    ]
}

fn pick(task: &str, budgets: &[(Provider, BudgetState)]) -> (String, String) {
    let models = models();
    let budgets: HashMap<_, _> = budgets.iter().copied().collect();
    let route = route(task, &models, &budgets).unwrap();
    let choice = &models[route.model];
    (choice.model.clone(), choice.efforts[route.effort].clone())
}

fn is(found: (String, String), model: &str, effort: &str) {
    assert_eq!((found.0.as_str(), found.1.as_str()), (model, effort));
}

#[test]
fn each_kind_of_work_gets_its_first_choice() {
    is(pick("목록 화면에 정렬 추가", &[]), "opus", "medium");
    is(pick("정렬 기능 추가", &[]), "gpt-6.2-sol", "medium");
    is(
        pick("앱이 꺼지는 원인 알아봐", &[]),
        "gpt-6.3-astra",
        "medium",
    );
    is(pick("결제 API 설계 검토", &[]), "opus", "medium");
    is(pick("모듈 설계 검토", &[]), "opus", "high");
    is(pick("쓰지 않는 함수 찾아줘", &[]), "gpt-6-luna", "low");
    assert_eq!(Kind::guess("build the parser"), Kind::Build);
}

#[test]
fn plan_that_will_not_last_until_reset_is_avoided() {
    is(pick("정렬 기능 추가", &[(Codex, Low)]), "sonnet", "low");
    is(
        pick("정렬 기능 추가", &[(Codex, Exhausted), (Claude, Low)]),
        "gemini-helium",
        "medium",
    );
    is(
        pick("모듈 설계 검토", &[(Claude, Low)]),
        "gpt-6.3-astra",
        "high",
    );
}

#[test]
fn spare_quota_is_used_only_for_easily_checked_work() {
    let budgets = [(Codex, Normal), (Claude, Ample)];
    is(pick("정렬 기능 추가", &budgets), "sonnet", "low");
    let budgets = [(Claude, Normal), (Codex, Ample)];
    is(pick("모듈 설계 검토", &budgets), "opus", "high");
}

#[test]
fn excluded_models_never_appear() {
    let all_low = [(Claude, Low), (Codex, Low), (Agy, Low)];
    for budgets in [&all_low[..], &[(Codex, Exhausted)], &[(Codex, Low)], &[]] {
        let security = pick("보안 취약점 점검", budgets).0;
        assert!(!["opus", "sonnet", "haiku"].contains(&security.as_str()));
        let deploy = pick("서버에 배포해줘", budgets).0;
        assert!(!deploy.contains("terra") && !deploy.contains("astra"));
    }
    let none = [(Claude, Exhausted), (Codex, Exhausted), (Agy, Exhausted)];
    assert!(route("아무 일", &models(), &none.into_iter().collect()).is_none());
}

#[test]
fn settings_survive_a_restart_and_reject_broken_files() {
    let folder = std::env::temp_dir().join(format!("jihwi-settings-{}", std::process::id()));
    let path = folder.join("settings.json");
    assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    let mut settings = Settings {
        when_full: WhenFull::KeepGoing,
        ..Settings::default()
    };
    settings.toggle(Agy);
    settings.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap(), settings);
    std::fs::write(&path, "{").unwrap();
    assert!(Settings::load(&path).is_err());
    std::fs::remove_dir_all(&folder).unwrap();

    let node = |address: &str| Fact::Node {
        address: address.into(),
        agent: String::new(),
        label: String::new(),
        state: String::new(),
        cwd: None,
        pid: None,
        model: None,
    };
    let facts = [
        node("agy:1"),
        node("claude-sub:1"),
        node("term_1"),
        Fact::Alias {
            address: "term_1".into(),
            target: "agy:1".into(),
        },
    ];
    assert_eq!(settings.visible(&facts), [&facts[1]]);
    settings.toggle(Agy);
    assert_eq!(settings.visible(&facts).len(), 4);
    settings.toggle(Claude);
    assert!(!settings.visible(&facts).contains(&&facts[1]));
}
