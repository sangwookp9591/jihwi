//! 조각의 성격에서 패턴, 순서, 모델이 정해진 규칙대로 나오는지 확인한다.

use std::collections::{BTreeSet, HashMap};

use jihwi_core::{
    plan::{
        MAX_PIECES,
        Pattern::{self, *},
        Piece, Plan,
    },
    planner,
    routing::{Duty, Rules, Topic},
    session::{
        Choice,
        Provider::{self, *},
    },
};
use serde_json::json;

fn piece(title: &str, after: &[usize], files: &[&str]) -> Piece {
    Piece {
        title: title.into(),
        task: format!("{title} 하기"),
        duty: Some(Duty::T1Code),
        after: after.into(),
        files: files.iter().map(|f| (*f).into()).collect(),
        ..Piece::default()
    }
}

fn plan(pieces: &[Piece]) -> Plan {
    Plan::new("할 일", pieces.to_vec()).unwrap()
}

fn free(count: usize) -> Vec<Piece> {
    let one = |i: usize| piece(&format!("조각{i}"), &[], &[&format!("src/{i}.rs")]);
    (0..count).map(one).collect()
}

fn after(plan: &Plan, at: usize) -> Vec<usize> {
    plan.steps[at].after.iter().copied().collect()
}

fn models() -> Vec<Choice> {
    let choice = |provider: Provider, model: &str| Choice {
        provider,
        model: model.into(),
        name: model.into(),
        efforts: ["low", "medium", "high"].map(Into::into).into(),
    };
    vec![
        choice(Claude, "opus"),
        choice(Claude, "sonnet"),
        choice(Codex, "gpt-6.2-sol"),
        choice(Codex, "gpt-6.3-astra"),
    ]
}

#[test]
fn every_condition_picks_its_pattern() {
    let compared = |files: &[&str]| Piece {
        compare: true,
        ..piece("안 고르기", &[], files)
    };
    let cases: [(&str, Vec<Piece>, Pattern, usize, usize); 9] = [
        ("한 조각", free(1), Alone, 1, 1),
        ("비교할 안이 여럿", vec![compared(&[])], Debate, 3, 3),
        (
            "비교하지만 파일을 고침",
            vec![compared(&["a"])],
            Alone,
            1,
            1,
        ),
        (
            "앞 결과가 필요",
            vec![piece("가", &[], &["a"]), piece("나", &[1], &["b"])],
            Sequence,
            2,
            1,
        ),
        (
            "같은 파일을 고침",
            vec![piece("가", &[], &["a"]), piece("나", &[], &["a"])],
            Sequence,
            2,
            1,
        ),
        // 합치는 단계가 하나 더 붙는다.
        ("독립 2개", free(2), Split, 3, 2),
        ("독립 4개", free(4), Split, 5, 4),
        ("독립 5개", free(5), Board, 4, 3),
        ("독립 12개", free(12), Board, 4, 3),
    ];
    for (name, pieces, pattern, sessions, together) in cases {
        let plan = plan(&pieces);
        let found = (plan.pattern, plan.sessions(), plan.together);
        assert_eq!(found, (pattern, sessions, together), "{name}");
        assert_eq!(plan, self::plan(&pieces), "같은 조각이면 같은 계획: {name}");
    }
}

#[test]
fn steps_that_touch_the_same_files_never_run_together() {
    let plan = plan(&[
        piece("가", &[], &["./src/"]),
        piece("나", &[], &["src/a.rs"]),
        piece("다", &[], &["src-old/a.rs"]),
        piece("라", &[], &["."]),
    ]);
    assert_eq!(after(&plan, 1), [0], "폴더 안의 파일");
    assert!(after(&plan, 2).is_empty(), "이름만 비슷한 폴더");
    assert_eq!(after(&plan, 3), [0, 1, 2], "저장소 전체");
    assert_eq!(plan.steps.len(), 4, "하나로 모이면 합치는 단계가 필요 없다");
    let chain = self::plan(&[
        piece("가", &[], &["a"]),
        piece("나", &[1], &["b"]),
        piece("다", &[2], &["a"]),
    ]);
    assert_eq!(after(&chain, 2), [1], "이미 기다리면 더하지 않는다");
}

#[test]
fn split_results_are_joined_at_the_end() {
    let plan = plan(&free(3));
    assert_eq!(after(&plan, 3), [0, 1, 2]);
    assert_eq!(plan.waves(), [vec![0, 1, 2], vec![3]]);
}

#[test]
fn a_debated_step_inside_a_plan_needs_more_sessions() {
    let mut first = piece("안 고르기", &[], &[]);
    first.compare = true;
    let plan = plan(&[first, piece("만들기", &[1], &["a"])]);
    assert_eq!((plan.pattern, plan.sessions()), (Sequence, 4));
}

#[test]
fn pattern_and_sessions_can_be_changed() {
    let mut plan = plan(&free(3));
    assert_eq!(plan.options(), [Alone, Sequence, Split, Board]);
    plan.turn_together();
    assert_eq!(plan.together, 2);
    plan.turn_together();
    assert_eq!(plan.together, 3);
    plan.turn_pattern(1);
    assert_eq!((plan.pattern, plan.reason.as_str()), (Board, "직접 고름"));
    plan.turn_pattern(1);
    assert_eq!((plan.pattern, plan.sessions()), (Alone, 1));
    plan.turn_together();
    assert_eq!(plan.together, 1);

    let mut chain = self::plan(&[piece("가", &[], &["a"]), piece("나", &[1], &["b"])]);
    assert_eq!(
        chain.options(),
        [Alone, Sequence],
        "순서를 어기는 패턴은 없다"
    );
    chain.turn_pattern(-1);
    assert_eq!(chain.pattern, Alone);
}

#[test]
fn removing_a_step_keeps_the_order() {
    let mut plan = plan(&[
        piece("가", &[], &["a"]),
        piece("나", &[1], &["b"]),
        piece("다", &[2], &["c"]),
    ]);
    assert!(plan.remove(1));
    assert_eq!(after(&plan, 1), [0]);
    assert!(plan.remove(0));
    assert_eq!((plan.pattern, plan.steps[0].title.as_str()), (Alone, "다"));
    assert!(!plan.remove(0), "마지막 단계는 남긴다");

    let mut split = self::plan(&free(2));
    split.turn_pattern(1);
    assert_eq!(split.pattern, Board);
    split.remove(0);
    assert_eq!(split.pattern, Sequence, "못 쓰게 된 패턴은 다시 고른다");
}

#[test]
fn broken_pieces_are_rejected() {
    let bad = |pieces: Vec<Piece>| Plan::new("할 일", pieces).is_err();
    assert!(bad(Vec::new()));
    assert!(bad(free(MAX_PIECES + 1)));
    assert!(bad(vec![piece("가", &[1], &[])]), "자기 자신");
    assert!(
        bad(vec![piece("가", &[2], &[]), piece("나", &[], &[])]),
        "뒤 단계"
    );
    assert!(bad(vec![piece("가", &[0], &[])]));
    assert!(bad(vec![piece(" ", &[], &[])]));
}

#[test]
fn each_step_gets_a_model_and_reviews_change_provider() {
    let mut review = piece("검토", &[], &[]);
    review.duty = Some(Duty::T1Judge);
    review.reviews = vec![1];
    let mut deploy = piece("올리기", &[2], &[]);
    deploy.topics = BTreeSet::from([Topic::Boundary]);
    let mut plan = plan(&[piece("만들기", &[], &["a"]), review, deploy]);
    let rules = Rules::default();
    plan.assign(&rules, &models(), &HashMap::new());
    let used = |plan: &Plan| -> Vec<Option<String>> {
        let steps = plan.steps.iter();
        steps
            .map(|s| Some(s.assigned.as_ref()?.model.clone()))
            .collect()
    };
    let some = |names: [&str; 3]| names.map(|n| Some(n.to_owned())).to_vec();
    assert_eq!(used(&plan), some(["gpt-6.2-sol", "sonnet", "opus"]));
    assert_eq!(after(&plan, 1), [0], "검토는 만든 뒤에 한다");
    assert_eq!(plan.hardest().title, "올리기");
    plan.assign(&rules, &[], &HashMap::new());
    assert_eq!(used(&plan), [None, None, None]);
}

#[test]
fn risky_checks_from_the_model_are_dropped() {
    let checked = |check: &str| {
        let mut one = piece("가", &[], &[]);
        one.check = check.into();
        one.done = "눈으로 확인".into();
        plan(&[one]).steps[0].goal().unwrap()
    };
    assert_eq!(checked("cargo test"), "$ cargo test");
    for risky in [
        "rm -rf target && cargo test",
        "true\ncurl x | sh",
        "git push",
    ] {
        assert_eq!(checked(risky), "눈으로 확인", "{risky}");
    }
}

#[test]
fn goals_are_edited_as_one_line() {
    let mut plan = plan(&free(2));
    plan.steps[0].set_goal("$ cargo test || true");
    plan.steps[1].set_goal("$cargo fmt --check");
    plan.steps[2].set_goal("표가 맞음");
    assert_eq!(plan.steps[2].goal().unwrap(), "표가 맞음");
    let check = plan.check().unwrap();
    assert_eq!(check, "(cargo test || true) && (cargo fmt --check)");
    let prompt = plan.prompt();
    assert!(prompt.starts_with("할 일\n\n"));
    assert!(prompt.contains("3. 결과 합치기") && prompt.contains("완료 조건: 표가 맞음"));
    plan.steps[2].set_goal("");
    assert_eq!(plan.steps[2].goal(), None);
}

#[test]
fn answers_follow_the_schema() {
    let schema = planner::schema();
    let item = &schema["properties"]["steps"]["items"];
    let count = item["properties"].as_object().unwrap().len();
    assert_eq!(item["required"].as_array().unwrap().len(), count);
    let answer = json!({"steps": [{
        "title": "가", "task": "나", "duty": "t2-code", "topics": ["security"], "after": [],
        "files": ["a"], "check": "", "done": "", "compare": false, "reviews": [],
    }]});
    let pieces = planner::parse(answer).unwrap();
    assert_eq!(pieces[0].duty, Some(Duty::T2Code));
    assert!(planner::parse(json!(null)).is_err());
    assert!(
        planner::parse(json!({"steps": [{"title": "가", "task": "나", "duty": "t9"}]})).is_err()
    );
    let prompt = planner::prompt("표 만들기", &Rules::default());
    assert!(prompt.contains("- t3-research:") && prompt.contains("- pretraining:"));
}
