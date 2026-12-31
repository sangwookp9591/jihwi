use std::collections::HashMap;

use jihwi_core::{
    budget::BudgetState::{self, *},
    metrics::ResourcePressure,
    model::Fact,
    plan::{Piece, Plan},
    routing::{Duty, Need, ResourceContext, Rules, Topic},
    run::Run,
    session::{
        Choice,
        Provider::{self, *},
    },
    settings::{Settings, WhenFull},
};

fn rules() -> &'static Rules {
    static RULES: std::sync::LazyLock<Rules> = std::sync::LazyLock::new(Rules::default);
    &RULES
}

fn choice(provider: Provider, model: &str) -> Choice {
    Choice {
        provider,
        model: model.into(),
        name: model.into(),
        efforts: ["low", "medium", "high", "xhigh"].map(Into::into).into(),
    }
}

fn models() -> Vec<Choice> {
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
        choice(Agy, "gemini-4-carbon"),
        choice(Agy, "gemini-helium"),
    ]
}

fn place(need: &Need, models: &[Choice], budgets: &[(Provider, BudgetState)]) -> Option<String> {
    let budgets: HashMap<_, _> = budgets.iter().copied().collect();
    let route = rules().route(need, models, &budgets)?;
    let choice = &models[route.model];
    Some(format!("{} {}", choice.model, choice.efforts[route.effort]))
}

/// 낱말로 짐작해 고른 모델
fn pick(task: &str, budgets: &[(Provider, BudgetState)]) -> String {
    place(&rules().guess(task), &models(), budgets).unwrap()
}

/// 배치표의 모든 줄: 세 구독이 있을 때, Claude만, Codex만, agy만
#[test]
fn every_row_of_the_table() {
    use Duty::*;
    let table = [
        (
            T0Machine,
            "gpt-6-luna low",
            "haiku low",
            "gpt-6-luna low",
            "gemini-helium low",
        ),
        (
            T1Code,
            "gpt-6.2-sol medium",
            "sonnet low",
            "gpt-6.2-sol medium",
            "gemini-helium medium",
        ),
        (
            T1Judge,
            "gpt-6.2-sol medium",
            "sonnet medium",
            "gpt-6.2-sol medium",
            "gemini-4-neon medium",
        ),
        (
            T1Vision,
            "gpt-6.3-astra medium",
            "sonnet medium",
            "gpt-6.3-astra medium",
            "gemini-helium medium",
        ),
        (
            T1Facts,
            "gpt-6.2-sol medium",
            "sonnet low",
            "gpt-6.2-sol medium",
            "gemini-helium medium",
        ),
        (
            T2Code,
            "gpt-6.3-astra medium",
            "opus medium",
            "gpt-6.3-astra medium",
            "gemini-4-neon high",
        ),
        (
            T2Design,
            "gpt-6.3-astra high",
            "opus medium",
            "gpt-6.3-astra high",
            "gemini-4-neon high",
        ),
        (
            T2Mockup,
            "opus medium",
            "opus medium",
            "gpt-6.3-astra high",
            "gemini-4-neon high",
        ),
        (
            T2Facts,
            "opus high",
            "opus high",
            "gpt-6.3-astra high",
            "gemini-4-carbon medium",
        ),
        (
            T2Judge,
            "opus high",
            "opus high",
            "gpt-6.3-astra high",
            "gemini-4-neon high",
        ),
        (
            T2Boundary,
            "opus medium",
            "opus medium",
            "gpt-6.2-sol medium",
            "gemini-4-neon high",
        ),
        (
            T2Writing,
            "opus medium",
            "opus medium",
            "gpt-6.3-astra high",
            "gemini-4-neon high",
        ),
        (
            T3Code,
            "opus high",
            "opus high",
            "gpt-6.3-astra high",
            "gemini-4-neon xhigh",
        ),
        (
            T3Research,
            "gpt-6.3-astra high",
            "opus high",
            "gpt-6.3-astra high",
            "gemini-4-carbon high",
        ),
    ];
    assert_eq!(table.map(|row| row.0), Duty::ALL, "빠진 줄이 없다");
    for (duty, all, claude, codex, agy) in table {
        let need = Need::from(duty);
        assert_eq!(place(&need, &models(), &[]).unwrap(), all, "{duty:?}");
        for (provider, expected) in [(Claude, claude), (Codex, codex), (Agy, agy)] {
            let mut only = models();
            only.retain(|m| m.provider == provider);
            assert_eq!(place(&need, &only, &[]).unwrap(), expected, "{duty:?}");
        }
    }
}

#[test]
fn excluded_models_never_appear() {
    let banned = |topic| match topic {
        Topic::Security | Topic::Pretraining => ["opus", "sonnet"],
        Topic::Boundary => ["terra", "astra"],
    };
    let states = [Ample, Normal, Low, Exhausted, Unknown];
    for (duty, topic) in Duty::ALL
        .into_iter()
        .flat_map(|d| Topic::ALL.map(|t| (d, t)))
    {
        let mut need = Need::from(duty);
        need.topics.insert(topic);
        for (a, b, c) in states
            .into_iter()
            .flat_map(|a| states.map(|b| (a, b)))
            .flat_map(|(a, b)| states.map(|c| (a, b, c)))
        {
            let budgets = [(Claude, a), (Codex, b), (Agy, c)];
            let Some(found) = place(&need, &models(), &budgets) else {
                continue;
            };
            assert!(
                !banned(topic).iter().any(|b| found.contains(b)),
                "{duty:?} {topic:?} {budgets:?} {found}"
            );
        }
    }
    // 쓸 수 있는 모델이 없으면 제외한 모델로 바꾸지 않고 비운다.
    let mut need = Need::from(Duty::T2Judge);
    need.topics.insert(Topic::Security);
    let claude: Vec<Choice> = models()
        .into_iter()
        .filter(|m| m.provider == Claude)
        .collect();
    assert_eq!(place(&need, &claude, &[]), None);
}

#[test]
fn work_is_guessed_from_its_words() {
    use Duty::*;
    let rules = rules();
    for (task, duty) in [
        ("서버에 배포해줘", T2Boundary),
        ("재배포 해줘", T2Boundary),
        ("보안 취약점 점검", T2Judge),
        ("사전학습 코드 수정", T2Code),
        ("새 화면 만들기", T2Design),
        ("목록 화면에 정렬 추가", T2Mockup),
        ("모듈 설계 검토", T2Judge),
        ("앱이 꺼지는 원인 알아봐", T2Code),
        ("README 고쳐줘", T2Writing),
        ("쓰지 않는 함수 찾아줘", T0Machine),
        ("정렬 기능 추가", T1Code),
        ("build the parser", T1Code),
        ("계산기 프로그램 만들어줘", T1Code),
        ("블로그 만들어줘", T1Code),
        ("구글 지도 붙여줘", T1Code),
        ("글로벌 상태 정리", T1Code),
    ] {
        assert_eq!(rules.guess(task).duty, duty, "{task}");
    }
    let topics = |task| rules.guess(task).topics.into_iter().collect::<Vec<_>>();
    assert_eq!(topics("암호화 점검"), [Topic::Security]);
    assert_eq!(topics("사전학습 코드 수정"), [Topic::Pretraining]);
}

#[test]
fn plan_that_will_not_last_until_reset_is_avoided() {
    assert_eq!(pick("정렬 기능 추가", &[(Codex, Low)]), "sonnet low");
    let budgets = [(Codex, Exhausted), (Claude, Low)];
    assert_eq!(pick("정렬 기능 추가", &budgets), "gemini-helium medium");
    let judged = pick("모듈 설계 검토", &[(Claude, Low)]);
    assert_eq!(judged, "gpt-6.3-astra high");
    let none = [(Claude, Exhausted), (Codex, Exhausted), (Agy, Exhausted)];
    assert_eq!(place(&Duty::T1Code.into(), &models(), &none), None);
}

#[test]
fn spare_quota_is_used_only_for_easily_checked_work() {
    let budgets = [(Codex, Normal), (Claude, Ample)];
    assert_eq!(pick("정렬 기능 추가", &budgets), "sonnet low");
    let budgets = [(Claude, Normal), (Codex, Ample)];
    assert_eq!(pick("모듈 설계 검토", &budgets), "opus high");
}

#[test]
fn a_plan_we_could_not_read_is_not_taken_for_a_spare_one() {
    // Codex가 표의 앞이지만 사용량을 모르면 넉넉하다고 확인된 쪽에 먼저 맡긴다.
    assert_eq!(pick("정렬 기능 추가", &[(Claude, Ample)]), "sonnet low");
    let judged = pick("모듈 설계 검토", &[(Codex, Ample)]);
    assert_eq!(judged, "opus high", "어려운 일은 품질을 먼저 본다");
}

#[test]
fn review_goes_to_another_provider_when_possible() {
    let mut need = Need::from(Duty::T1Judge);
    need.avoid.insert(Codex);
    assert_eq!(place(&need, &models(), &[]).unwrap(), "sonnet medium");
    let codex: Vec<Choice> = models()
        .into_iter()
        .filter(|m| m.provider == Codex)
        .collect();
    assert_eq!(place(&need, &codex, &[]).unwrap(), "gpt-6.2-sol medium");
}

#[test]
fn broken_rules_are_rejected() {
    let text = include_str!("../routing.toml");
    assert!(Rules::parse(text).is_ok());
    for (from, to) in [
        ("duty = \"t3-research\"", "duty = \"t3-code\""),
        ("\"luna low\"", "\"lunar low\""),
        ("\"luna low\"", "\"luna lowest\""),
        ("light = true", "lite = true"),
        ("topic = \"boundary\"", "topic = \"security\""),
    ] {
        assert!(text.contains(from));
        assert!(Rules::parse(&text.replacen(from, to, 1)).is_err(), "{to}");
    }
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

#[test]
fn fallback_never_takes_a_forbidden_model() {
    let free = HashMap::new();
    let spent = HashMap::from([(Claude, Exhausted)]);
    let plain = Need::from(Duty::T2Design);
    let mut security = plain.clone();
    security.topics.insert(Topic::Security);
    let allows =
        |need: &Need, model: &str, budgets| rules().allows(need, &choice(Claude, model), budgets);
    assert!(allows(&plain, "opus", &free) && allows(&security, "haiku", &free));
    assert!(!allows(&plain, "opus", &spent), "한도를 다 썼다");
    assert!(
        !allows(&security, "claude-opus-5-6", &free),
        "제외한 주제다"
    );
    let boundary = Need::from(Duty::T2Boundary);
    assert!(!allows(&boundary, "haiku", &free), "배치표의 모델만 쓴다");
}

#[test]
fn busy_provider_and_high_pressure_dynamically_route_light_work() {
    let models = models();
    let budgets = HashMap::new();

    // codex 활성 세션이 3개 이상이면 t1-code(light)는 claude로 분산된다.
    let busy_codex = ResourceContext {
        pressure: ResourcePressure::Normal,
        active_by_provider: HashMap::from([(Codex, 3), (Claude, 0), (Agy, 0)]),
    };
    let route = rules()
        .route_with_resources(&Need::from(Duty::T1Code), &models, &budgets, &busy_codex)
        .unwrap();
    assert_eq!(models[route.model].provider, Claude);
    assert!(route.reason.contains("분산"), "{}", route.reason);

    // PC 자원 압박이 High일 때는 light 작업의 effort를 한 단계 낮춘다.
    let high_pressure = ResourceContext {
        pressure: ResourcePressure::High,
        active_by_provider: HashMap::new(),
    };
    let light_route = rules()
        .route_with_resources(&Need::from(Duty::T1Code), &models, &budgets, &high_pressure)
        .unwrap();
    assert_eq!(models[light_route.model].provider, Codex);
    assert_eq!(models[light_route.model].efforts[light_route.effort], "low");
    assert!(
        light_route.reason.contains("절약"),
        "{}",
        light_route.reason
    );

    // 중요한 설계·경계 작업은 High 압박에서도 effort를 낮추지 않는다.
    let judge_route = rules()
        .route_with_resources(
            &Need::from(Duty::T2Judge),
            &models,
            &budgets,
            &high_pressure,
        )
        .unwrap();
    assert_eq!(models[judge_route.model].model, "opus");
    assert_eq!(
        models[judge_route.model].efforts[judge_route.effort],
        "high"
    );
}

#[test]
fn run_rebalance_waiting_reassigns_only_waiting_steps() {
    let models = models();
    let mut plan = Plan::new(
        "동적 재배치 테스트",
        vec![Piece {
            title: "테스트 작성".into(),
            task: "단위 테스트를 추가한다".into(),
            duty: Some(Duty::T1Code),
            ..Piece::default()
        }],
    )
    .unwrap();
    plan.assign(rules(), &models, &HashMap::new());
    let mut run = Run::new("r1".into(), plan, "/tmp".into(), None);
    assert_eq!(run.plan.steps[0].assigned.as_ref().unwrap().provider, Codex);

    let budgets = HashMap::from([(Codex, Low), (Claude, Ample)]);
    let changed = run.rebalance_waiting(rules(), &models, &budgets, &ResourceContext::default());
    assert_eq!(changed.len(), 1);
    assert_eq!(
        run.plan.steps[0].assigned.as_ref().unwrap().provider,
        Claude
    );
}
