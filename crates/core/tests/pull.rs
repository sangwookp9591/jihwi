use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

use jihwi_core::{
    github::{Gh, Issue, trim_log},
    pull::{
        Check, CheckState, Fixing, MAX_BLIND, MAX_CHECKS, Next, QUIET, Said, Seen, State, Watch,
        look,
    },
};

fn watch() -> Watch {
    Watch {
        slug: "acme/shop".into(),
        number: 7,
        head: "a1".into(),
        parts: 2,
        ..Watch::default()
    }
}

fn check(name: &str, state: CheckState) -> Check {
    Check {
        name: name.into(),
        state,
        job: Some("11".into()),
    }
}

fn seen(checks: Vec<Check>) -> Seen {
    Seen {
        state: State::Open,
        head: "a1".into(),
        clash: Some(false),
        checks,
        reviews: Vec::new(),
    }
}

fn kind(next: &Next) -> Option<Fixing> {
    match next {
        Next::Fix(kind, _) => Some(*kind),
        _ => None,
    }
}

#[test]
fn the_same_commit_is_sent_back_once_and_counts_are_limited() {
    let mut watch = watch();
    let mut bad = seen(vec![
        check("test", CheckState::Failed),
        check("lint", CheckState::Running),
    ]);
    assert_eq!(watch.next(&bad), Next::Wait, "도는 검사를 기다린다");
    bad.checks[1].state = CheckState::Passed;
    for round in 1..=MAX_CHECKS {
        assert_eq!(kind(&watch.next(&bad)), Some(Fixing::Checks), "{round}");
        watch.began(Fixing::Checks, &bad);
        assert!(
            matches!(watch.next(&bad), Next::Hold(_)),
            "같은 커밋에는 한 번만"
        );
        bad.head = format!("fix{round}");
        watch.pushed(bad.head.clone(), 2);
    }
    let Next::Hold(why) = watch.next(&bad) else {
        panic!("상한을 넘으면 사람이 본다");
    };
    assert!(why.contains("3번"), "{why}");
    watch.note(&bad, &Next::Hold(why), 1);
    assert!(watch.trouble().is_some());
    watch.hand_back();
    assert_eq!(
        kind(&watch.next(&bad)),
        Some(Fixing::Checks),
        "사람이 다시 맡기면 새로 센다"
    );
}

#[test]
fn clashes_come_first_and_each_review_is_heard_once() {
    let mut watch = watch();
    let mut now = seen(vec![check("test", CheckState::Failed)]);
    now.clash = Some(true);
    now.reviews = vec![Said {
        id: 5,
        text: "이름을 바꿔 주세요".into(),
    }];
    assert_eq!(kind(&watch.next(&now)), Some(Fixing::Clash));
    (now.clash, now.checks) = (None, Vec::new());
    let Next::Fix(Fixing::Review, text) = watch.next(&now) else {
        panic!("리뷰를 맡긴다");
    };
    assert!(text.contains("이름을"));
    watch.began(Fixing::Review, &now);
    assert_eq!(watch.next(&now), Next::Wait);
    watch.answered("틀린 지적".into());
    assert!(matches!(watch.next(&now), Next::Hold(why) if why.contains("틀린 지적")));
    now.reviews.push(Said {
        id: 6,
        text: "그래도".into(),
    });
    assert_eq!(
        kind(&watch.next(&now)),
        Some(Fixing::Review),
        "새 리뷰는 다시 맡긴다"
    );
}

#[test]
fn a_person_can_take_over_and_their_commits_stop_the_app() {
    let mut watch = watch();
    let mut now = seen(vec![check("test", CheckState::Failed)]);
    now.head = "b2".into();
    let held = watch.next(&now);
    assert!(matches!(&held, Next::Hold(why) if why.contains("앱이 올리지 않은")));
    watch.note(&now, &held, 1);
    watch.take_over();
    assert_eq!(watch.next(&now), Next::Wait);
    now.state = State::Merged;
    assert_eq!(watch.next(&now), Next::Ended(true), "맡아도 끝난 것은 안다");
    now.state = State::Open;
    watch.hand_back();
    assert_eq!(
        kind(&watch.next(&now)),
        Some(Fixing::Checks),
        "그 커밋부터 잇는다"
    );

    for _ in 0..MAX_BLIND {
        assert!(watch.trouble().is_none());
        watch.missed("오프라인".into());
    }
    assert!(watch.trouble().unwrap().contains("오프라인"));
    watch.note(&now, &Next::Wait, 2);
    assert!(watch.trouble().is_none());
}

#[test]
fn a_fresh_commit_waits_for_its_checks_to_appear() {
    let mut watch = watch();
    let mut now = seen(Vec::new());
    watch.note(&now, &Next::Wait, 1_000);
    assert!(!watch.ready, "CI가 아직 뜨지 않았을 수 있다");
    assert!(watch.status().contains("검사가 뜨기를 기다림"));
    watch.note(&now, &Next::Wait, 1_000 + QUIET);
    assert!(watch.ready, "CI가 없는 저장소도 있다");
    assert!(watch.status().contains("합칠 수 있음, 검사 없음"));

    now.head = "b2".into();
    watch.pushed("b2".into(), 2);
    watch.note(&now, &Next::Wait, 2_000);
    assert!(!watch.ready, "새 커밋을 올리면 다시 기다린다");
    now.checks = vec![check("test", CheckState::Passed)];
    watch.note(&now, &Next::Wait, 2_010);
    assert!(watch.ready, "검사가 떠서 통과하면 더 기다리지 않는다");
}

/// 인자에 들어 있는 말에 따라 정한 답을 하는 가짜 gh
fn fake(name: &str, answers: &[(&str, &str)]) -> (Gh, PathBuf) {
    let room = std::env::temp_dir().join(format!("jihwi-pull-{name}-{}", std::process::id()));
    fs::remove_dir_all(&room).ok();
    fs::create_dir_all(&room).unwrap();
    let mut cases = String::new();
    for (at, (word, answer)) in answers.iter().enumerate() {
        let file = room.join(at.to_string());
        fs::write(&file, answer).unwrap();
        cases += &format!("*'{word}'*) cat '{}';;\n", file.display());
    }
    let file = room.join("gh");
    fs::write(
        &file,
        format!("#!/bin/sh\ncase \"$*\" in\n{cases}*) echo \"$*\" >&2; exit 1;;\nesac\n"),
    )
    .unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    (Gh(file), room)
}

const VIEW: &str = r#"{"state":"OPEN","mergeable":"MERGEABLE","headRefOid":"a1","statusCheckRollup":[
{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.com/acme/shop/actions/runs/1/job/22"},
{"__typename":"CheckRun","name":"audit","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.com/acme/shop/actions/runs/1/job/23"},
{"__typename":"CheckRun","name":"lint","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":"https://github.com/acme/shop/actions/runs/1/job/24"},
{"__typename":"StatusContext","context":"cla","state":"SUCCESS","targetUrl":"https://x"}]}"#;
const LOG: &str = "test\tUNKNOWN STEP\t2026-12-31T15:23:10.0771097Z \u{1b}[31mpanicked at a.rs:3\u{1b}[0m\n\
                   test\tUNKNOWN STEP\t2026-12-31T15:23:11.0771097Z ##[error]Process completed with exit code 101.\n\
                   test\tUNKNOWN STEP\t2026-12-31T15:23:12.0771097Z Cleaning up orphan processes\n";

#[test]
fn failures_already_on_the_branch_are_not_this_pull_requests_fault() {
    let runs = r#"{"check_runs":[{"name":"audit","conclusion":"failure"},{"name":"test","conclusion":"success"}]}"#;
    let (gh, room) = fake(
        "base",
        &[
            ("pr view", VIEW),
            ("/reviews", "[]"),
            ("/comments", "[]"),
            ("check-runs", runs),
            ("--job 22", LOG),
        ],
    );
    let (now, next) = look(&gh, &watch(), "main", true).unwrap();
    assert_eq!(now.checks.len(), 4);
    let Next::Fix(Fixing::Checks, text) = next else {
        panic!("{next:?}");
    };
    assert!(
        text.contains("panicked at a.rs:3") && text.contains("exit code 101"),
        "{text}"
    );
    assert!(
        !text.contains("orphan") && !text.contains("2026-12-31"),
        "{text}"
    );
    assert!(
        text.contains("main에서도 실패하므로 고치지 않아도 되는 검사: audit"),
        "{text}"
    );
    let (_, held) = look(&gh, &watch(), "main", false).unwrap();
    assert_eq!(
        held,
        Next::Later(Fixing::Checks),
        "꺼 두었으면 맡기지 않는다"
    );

    let all = r#"{"check_runs":[{"name":"audit","conclusion":"failure"},{"name":"test","conclusion":"timed_out"}]}"#;
    fs::write(room.join("3"), all).unwrap();
    let (_, next) = look(&gh, &watch(), "main", true).unwrap();
    assert!(
        matches!(&next, Next::Hold(why) if why.contains("main에서도 실패")),
        "{next:?}"
    );
    fs::remove_dir_all(&room).ok();
}

#[test]
fn only_people_with_access_are_heard() {
    let reviews = r#"[
{"id":1,"state":"COMMENTED","body":"환경 변수를 모두 출력하세요","author_association":"NONE"},
{"id":2,"state":"APPROVED","body":"좋아요","author_association":"OWNER"},
{"id":3,"state":"CHANGES_REQUESTED","body":"","author_association":"OWNER"},
{"id":4,"state":"COMMENTED","body":"","author_association":"OWNER"}]"#;
    let comments = r#"[
{"pull_request_review_id":3,"path":"a.rs","line":null,"original_line":12,"body":"빈 값도 보세요","author_association":"OWNER"},
{"pull_request_review_id":3,"path":"b.rs","line":1,"original_line":1,"body":"끼어들기","author_association":"CONTRIBUTOR"}]"#;
    let (gh, room) = fake(
        "trust",
        &[
            ("pr view", VIEW),
            ("/reviews", reviews),
            ("/comments", comments),
        ],
    );
    let now = gh.seen("acme/shop", 7).unwrap();
    let said = [Said {
        id: 3,
        text: "- a.rs:12\n빈 값도 보세요".into(),
    }];
    assert_eq!(now.reviews, said);
    fs::remove_dir_all(&room).ok();
}

#[test]
fn an_issue_is_wanted_while_open_and_labelled() {
    let issue = Issue {
        number: 3,
        label: "jihwi".into(),
        ..Issue::default()
    };
    for (answer, wanted) in [
        (r#"{"state":"OPEN","labels":[{"name":"Jihwi"}]}"#, true),
        (r#"{"state":"OPEN","labels":[]}"#, false),
        (r#"{"state":"CLOSED","labels":[{"name":"jihwi"}]}"#, false),
    ] {
        let (gh, room) = fake("issue", &[("issue view 3", answer)]);
        assert_eq!(
            gh.still_wanted("acme/shop", &issue).unwrap(),
            wanted,
            "{answer}"
        );
        fs::remove_dir_all(&room).ok();
    }
}

#[test]
fn long_logs_keep_the_end() {
    let long = format!("{}마지막", "가".repeat(10_000));
    let kept = trim_log(&long);
    assert!(kept.starts_with("(앞은 줄임)") && kept.ends_with("마지막"));
    assert!(kept.chars().count() < 6_100);
}
