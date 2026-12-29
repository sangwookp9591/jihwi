use jihwi_core::{
    metrics::HostMetrics,
    supervisor::{
        BotRole, BotTurn, MentionState, SessionBrief, build_tags, parse_mention,
        replace_mention_prefix, supervisor_prompt,
    },
};

#[test]
fn build_tags_prefers_folder_and_disambiguates_duplicates() {
    let items = vec![
        (
            "claude:1".into(),
            "first task".into(),
            Some("/Users/dev/work/api-server".into()),
        ),
        (
            "codex:2".into(),
            "second task".into(),
            Some("/Users/dev/other/api-server".into()),
        ),
        ("agy:3".into(), "review design notes".into(), None),
    ];

    let tags = build_tags(&items);
    assert_eq!(tags.get("claude:1").map(String::as_str), Some("api-server"));
    assert_eq!(
        tags.get("codex:2").map(String::as_str),
        Some("api-server-2")
    );
    assert_eq!(tags.get("agy:3").map(String::as_str), Some("review"));
}

#[test]
fn parse_mention_handles_none_picking_target_and_optional_end() {
    assert_eq!(parse_mention("지금 뭐가 막혔어?"), MentionState::None);
    assert_eq!(
        parse_mention("@"),
        MentionState::Picking {
            query: String::new()
        }
    );
    assert_eq!(
        parse_mention("@rev"),
        MentionState::Picking {
            query: "rev".into()
        }
    );
    assert_eq!(
        parse_mention("@review-main 테스트 다시 돌려줘"),
        MentionState::Target {
            tag: "review-main".into(),
            message: "테스트 다시 돌려줘".into(),
        }
    );
    assert_eq!(
        parse_mention("@review-main 빌드 멈춰줘 @end"),
        MentionState::Target {
            tag: "review-main".into(),
            message: "빌드 멈춰줘".into(),
        }
    );
    assert_eq!(
        parse_mention("@review-main @end"),
        MentionState::Target {
            tag: "review-main".into(),
            message: String::new(),
        }
    );
}

#[test]
fn replace_mention_prefix_preserves_existing_message() {
    assert_eq!(replace_mention_prefix("", "api"), "@api ");
    assert_eq!(replace_mention_prefix("@ap", "api"), "@api ");
    assert_eq!(
        replace_mention_prefix("@old 테스트 돌려줘", "api"),
        "@api 테스트 돌려줘"
    );
    assert_eq!(
        replace_mention_prefix("테스트 돌려줘", "api"),
        "@api 테스트 돌려줘"
    );
}

#[test]
fn supervisor_prompt_includes_host_sessions_and_recent_history() {
    const GIB: u64 = 1024 * 1024 * 1024;
    let host = HostMetrics {
        cpu_percent: 91.0,
        used_memory: 18 * GIB,
        total_memory: 24 * GIB,
        process_count: 800,
    };
    let sessions = vec![SessionBrief {
        address: "codex:1".into(),
        tag: "review-main".into(),
        label: "main review".into(),
        agent: "codex".into(),
        model: Some("gpt-6.3-astra".into()),
        state: "작업 중".into(),
        cwd: Some("/work/review-main".into()),
        cpu_percent: Some(120.0),
        memory_bytes: Some(GIB),
        since: Some("14:00부터 (1시간째)".into()),
        context_percent: Some(55),
        trouble: None,
    }];
    let history = vec![BotTurn {
        role: BotRole::User,
        text: "상태 알려줘".into(),
        at: 1,
    }];

    let prompt = supervisor_prompt(host, &sessions, &history, "누가 CPU 많이 써?");
    assert!(prompt.contains("CPU 91%"));
    assert!(prompt.contains("@review-main"));
    assert!(prompt.contains("14:00부터 (1시간째)"));
    assert!(prompt.contains("상태 알려줘"));
    assert!(prompt.contains("누가 CPU 많이 써?"));
}
