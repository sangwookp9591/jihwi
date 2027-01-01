use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

use jihwi_core::{
    github::{Gh, check_label, slug},
    run::Journal,
    workflow::{Trigger, issue_example},
};

fn room(name: &str) -> PathBuf {
    let room = std::env::temp_dir().join(format!("jihwi-gh-{name}-{}", std::process::id()));
    fs::remove_dir_all(&room).ok();
    fs::create_dir_all(&room).unwrap();
    room
}

/// 받은 인자를 `log`에 적고 정한 답을 하는 가짜 gh
fn fake(room: &std::path::Path, script: &str) -> Gh {
    let file = room.join("gh");
    let log = room.join("log").display().to_string();
    let text = format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\n{script}\n");
    fs::write(&file, text).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    Gh(file)
}

#[test]
fn remote_addresses_name_the_repository() {
    for url in [
        "https://github.com/acme/shop.git",
        "https://user@github.com/acme/shop/",
        "git@github.com:acme/shop.git",
        "ssh://git@github.com:22/acme/shop.git",
        "ssh://git@ssh.github.com:443/acme/shop.git",
    ] {
        assert_eq!(slug(url).as_deref(), Some("acme/shop"), "{url}");
    }
    let own = slug("git@git.acme.com:team/shop.git");
    assert_eq!(own.as_deref(), Some("git.acme.com/team/shop"));
    for url in [
        "/tmp/shop.git",
        "../shop",
        "https://github.com/acme",
        "file:///tmp/a/b",
        "",
    ] {
        assert_eq!(slug(url), None, "{url}");
    }
}

#[test]
fn issues_are_read_in_order_and_errors_are_told() {
    let room = room("issues");
    let gh = fake(
        &room,
        r#"echo '[{"number":9,"title":"나중","url":"u9","body":"","author":null},{"number":3,"title":"먼저","url":"u3","body":"본문","author":{"login":"kim"}}]'"#,
    );
    let (found, whole) = gh.issues("acme/shop", "jihwi").unwrap();
    assert!(whole);
    let numbers: Vec<_> = found.iter().map(|f| f.issue.number).collect();
    assert_eq!(numbers, [3, 9]);
    assert!(found[0].text.contains("작성자: kim") && found[0].text.ends_with("본문"));
    let log = fs::read_to_string(room.join("log")).unwrap();
    assert!(
        log.contains("--repo=acme/shop") && log.contains("--label=jihwi"),
        "{log}"
    );

    let out = fake(
        &room,
        "echo 'To get started, please run:  gh auth login' >&2; exit 4",
    );
    let why = out.issues("acme/shop", "jihwi").unwrap_err().to_string();
    assert!(why.contains("로그인하지 않음"), "{why}");
    let none = Gh(room.join("없는 파일"));
    let why = none.issues("acme/shop", "jihwi").unwrap_err().to_string();
    assert!(why.contains("설치했는지"), "{why}");
    assert!(check_label(" ").is_err() && check_label("a,b").is_err());
    fs::remove_dir_all(&room).ok();
}

#[test]
fn a_pull_request_is_not_made_twice() {
    let room = room("pull");
    let gh = fake(
        &room,
        "[ \"$2\" = create ] && echo 'https://github.com/acme/shop/pull/5'; exit 0",
    );
    let make = |gh: &Gh| {
        gh.pull(
            "acme/shop",
            "jihwi/issue-3-1",
            "main",
            "제목",
            "본문\n둘째 줄",
        )
    };
    assert_eq!(make(&gh).unwrap(), "https://github.com/acme/shop/pull/5");
    let gh = fake(
        &room,
        "[ \"$2\" = list ] && echo 'https://github.com/acme/shop/pull/4'; exit 0",
    );
    assert_eq!(make(&gh).unwrap(), "https://github.com/acme/shop/pull/4");
    let log = fs::read_to_string(room.join("log")).unwrap();
    assert_eq!(log.matches("pr create").count(), 1, "{log}");
    fs::remove_dir_all(&room).ok();
}

#[test]
fn an_issue_trigger_survives_saving_and_drafting() {
    let made = issue_example("/tmp".into(), "make test").flow;
    made.check().unwrap();
    let text = toml::to_string_pretty(&made).unwrap();
    let back = jihwi_core::workflow::Workflow::parse(&made.id, &text).unwrap();
    assert_eq!(
        back.triggers,
        [Trigger::Issue {
            label: "jihwi".into(),
            on: true
        }]
    );
    assert_eq!(made.sheet()["triggers"][0]["key"], "jihwi");
    assert_eq!(
        Trigger::from_words("이슈 bug"),
        Some(Trigger::Issue {
            label: "bug".into(),
            on: true
        })
    );
}

#[test]
fn a_relabelled_issue_can_start_again() {
    let room = room("marks");
    let journal = Journal::open(&room.join("runs.sqlite")).unwrap();
    for key in ["issue:fix:3", "issue:fix:4", "issue:other:4"] {
        journal.set_mark(key, 1).unwrap();
    }
    // 오래된 표시를 지울 때도 맡은 이슈는 남는다.
    journal.set_mark("hook:x", 100 * 24 * 60 * 60).unwrap();
    journal.forget_issues("fix", &[3]).unwrap();
    let has = |key: &str| journal.mark(key).unwrap().is_some();
    assert!(has("issue:fix:3") && !has("issue:fix:4") && has("issue:other:4"));
    fs::remove_dir_all(&room).ok();
}
