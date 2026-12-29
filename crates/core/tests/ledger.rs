use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use jihwi_core::{
    ledger::{
        HandoffSpec, LedgerSummary, PACKET_THRESHOLD_CHARS, WorkEvent, build_handoff,
        collect_git_facts, default_rules, now_secs, relay_or_packet, write_ledger_markdown,
    },
    run::Journal,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("jihwi-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn relay_keeps_short_messages_inline_and_packetizes_long_ones() {
    let root = TempDir::new("ledger-packet");

    let (short_msg, short_packet) =
        relay_or_packet(Some(&root.0), "세션A", "세션B", "목표1", "짧은 결과");
    assert!(short_packet.is_none());
    assert!(short_msg.contains("짧은 결과"));

    let long_body = "긴 분석 내용 ".repeat((PACKET_THRESHOLD_CHARS / 6) + 20);
    let (pointer, packet) = relay_or_packet(Some(&root.0), "세션A", "세션B", "목표2", &long_body);
    let packet = packet.expect("긴 메시지는 파일 패킷으로 저장되어야 한다");
    assert!(pointer.contains("[작업 패킷 "));
    assert!(pointer.contains(&packet.file_path.display().to_string()));
    assert!(pointer.chars().count() < long_body.chars().count());

    let saved = fs::read_to_string(&packet.file_path).unwrap();
    assert!(saved.contains("목표2"));
    assert!(saved.contains(&long_body));
}

#[test]
fn build_handoff_preserves_immutable_goal_and_collects_git_facts() {
    let root = TempDir::new("ledger-handoff");
    let repo_dir = root.0.join("repo");
    fs::create_dir_all(&repo_dir).unwrap();
    git(&repo_dir, &["init", "-b", "main"]);
    fs::write(repo_dir.join("app.rs"), "fn main() {}\n").unwrap();
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "init"]);
    fs::write(repo_dir.join("app.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();

    let git_facts = collect_git_facts(&repo_dir);
    assert_eq!(git_facts.branch.as_deref(), Some("main"));
    assert!(git_facts.head.is_some());
    assert!(git_facts.status_short.iter().any(|l| l.contains("app.rs")));

    let spec = HandoffSpec {
        from_session: "claude:old".into(),
        next_model: Some("codex gpt-6.3-astra".into()),
        immutable_goal: "원본 요구사항: 모든 결제 API에 멱등성 키를 강제한다".into(),
        constraints: vec!["테스트를 약화하지 않는다".into()],
        cwd: repo_dir,
        git: git_facts,
        run_summary: Some("작업 1/3 진행 중".into()),
        latest_check: Some("cargo test 성공".into()),
        soft_memo: Some("결제 컨트롤러까지 수정했고 다음은 웹훅".into()),
        next_message: "계속 진행해줘".into(),
    };

    let (prompt, record) = build_handoff(Some(&root.0), &spec);
    let record = record.expect("체크포인트 파일이 생성되어야 한다");
    assert!(prompt.starts_with("계속 진행해줘"));
    assert!(prompt.contains("불변 목표(원문)"));
    assert!(prompt.contains("모든 결제 API에 멱등성 키를 강제한다"));
    assert!(prompt.contains(&record.file_path.display().to_string()));
    assert!(prompt.contains("결제 컨트롤러까지 수정했고 다음은 웹훅"));

    let saved = fs::read_to_string(&record.file_path).unwrap();
    assert!(saved.contains("1. 불변 목표"));
    assert!(saved.contains("2. 객관적 현재 상태"));
    assert!(saved.contains("3. 이전 세션 맥락 메모"));
    assert!(saved.contains("app.rs"));
}

#[test]
fn journal_stores_rules_packets_handoffs_events_and_writes_ledger() {
    let root = TempDir::new("ledger-db");
    let journal = Journal::open(&root.0.join("runs.sqlite")).unwrap();

    let now = now_secs();
    let rules = default_rules(now);
    assert!(rules.len() >= 6);
    journal.sync_rules(&rules).unwrap();
    let stored_rules = journal.active_rules().unwrap();
    assert_eq!(stored_rules.len(), rules.len());

    let long_body = "상세 로그 ".repeat(300);
    let (_, packet) = relay_or_packet(Some(&root.0), "a", "b", "리팩토링", &long_body);
    let packet = packet.unwrap();
    journal.record_packet(&packet).unwrap();
    let recent_packets = journal.recent_packets(5).unwrap();
    assert_eq!(recent_packets.len(), 1);
    assert_eq!(recent_packets[0].id, packet.id);

    let spec = HandoffSpec {
        from_session: "claude:1".into(),
        next_model: None,
        immutable_goal: "목표 유지".into(),
        constraints: Vec::new(),
        cwd: root.0.clone(),
        git: Default::default(),
        run_summary: None,
        latest_check: None,
        soft_memo: None,
        next_message: "이어서".into(),
    };
    let (_, mut handoff) = build_handoff(Some(&root.0), &spec);
    let handoff = handoff.take().unwrap();
    let mut handoff = handoff;
    handoff.to_session = "codex:2".into();
    journal.record_handoff(&handoff).unwrap();
    let recent_handoffs = journal.recent_handoffs(5).unwrap();
    assert_eq!(recent_handoffs.len(), 1);
    assert_eq!(recent_handoffs[0].to_session, "codex:2");

    let event = WorkEvent {
        at: now,
        kind: "relay".into(),
        actor: "a".into(),
        target: "b".into(),
        summary: "패킷 전달".into(),
        detail: packet.id.clone(),
    };
    journal.record_event(&event).unwrap();
    let events = journal.recent_events(5).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].summary, "패킷 전달");

    let summary = LedgerSummary {
        ledger_file: Some(root.0.join("ledger.md")),
        rules: stored_rules.iter().map(|r| r.title.clone()).collect(),
        runs: vec!["작업 1/2 진행 중".into()],
        proofs: vec!["[통과] cargo test".into()],
        packets: vec![packet.id],
        handoffs: vec![handoff.id],
    };
    let ledger_path = write_ledger_markdown(&root.0, &summary, &events).unwrap();
    let content = fs::read_to_string(ledger_path).unwrap();
    assert!(content.contains("적용 중인 규칙"));
    assert!(content.contains("[통과] cargo test"));
    assert!(content.contains("패킷 전달"));
}
