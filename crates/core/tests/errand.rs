//! 봇이 맡은 일의 장부. 두 번 하지 않고, 놓친 일이 없고, 증거 없이 끝나지 않는지 본다.

use jihwi_core::{
    errand::{Item, LEASE, Mark, Status, Task, Verdict},
    memory::{self, MEMORIES},
    run::Journal,
    session::Grant,
    workflow::Library,
};

struct Folder(std::path::PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("jihwi-errand-{}-{name}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn journal(&self) -> Journal {
        Journal::open(&self.0.join("runs.sqlite")).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn task(key: &str) -> Task {
    Task {
        key: key.into(),
        bot: "brief".into(),
        goal: "정리\n자세히".into(),
        grant: Grant::Edits,
        ..Task::default()
    }
}

#[test]
fn an_event_makes_one_errand_with_one_owner() {
    let folder = Folder::new("once");
    let journal = folder.journal();
    let id = journal.add_errand(&task("cron:1"), 0).unwrap().unwrap();
    assert_eq!(journal.add_errand(&task("cron:1"), 1).unwrap(), None);
    assert!(journal.claim_errand(id, "a", 0).unwrap());
    assert!(!journal.claim_errand(id, "b", 0).unwrap(), "담당은 하나다");
    let errand = journal.errand(id).unwrap().unwrap();
    assert_eq!((errand.title(), errand.grant), ("정리", Grant::Edits));
    assert_eq!(journal.scheduled_today("brief", 10).unwrap(), 1);
}

#[test]
fn a_lost_owner_is_replaced_and_cannot_finish_late() {
    let folder = Folder::new("lapse");
    let journal = folder.journal();
    let id = journal.add_errand(&task("k"), 0).unwrap().unwrap();
    journal.claim_errand(id, "a", 0).unwrap();
    assert!(journal.renew_errand(id, "a", 60).unwrap());
    assert_eq!(
        journal.lapse_errands(LEASE + 1).unwrap(),
        0,
        "늘린 기한이 남음"
    );
    let late = LEASE + 61;
    assert_eq!(journal.lapse_errands(late).unwrap(), 1);
    assert!(journal.claim_errand(id, "b", late).unwrap());
    assert!(!journal.finish_errand(id, "a", "됨", "", late).unwrap());
    assert!(!journal.renew_errand(id, "a", late).unwrap());
    assert!(
        journal
            .finish_errand(id, "b", "파일 있음", "답", late)
            .unwrap()
    );
    let done = journal.errand(id).unwrap().unwrap();
    assert_eq!(
        (done.status, done.note.as_str()),
        (Status::Done, "파일 있음")
    );
    assert!(!journal.finish_errand(id, "b", "또", "", late).unwrap());
}

#[test]
fn three_tries_then_a_person() {
    let folder = Folder::new("tries");
    let journal = folder.journal();
    let id = journal.add_errand(&task("k"), 0).unwrap().unwrap();
    journal.claim_errand(id, "a", 0).unwrap();
    assert!(journal.fail_errand(id, "a", "빠짐", 0).unwrap());
    assert!(journal.fail_errand(id, "a", "빠짐", 0).unwrap());
    assert!(!journal.fail_errand(id, "a", "또 빠짐", 0).unwrap());
    let stuck = journal.errand(id).unwrap().unwrap();
    assert_eq!((stuck.status, stuck.attempts), (Status::Person, 3));
    assert_eq!(stuck.owner.as_deref(), Some("a"), "열어 볼 수 있다");
    let tally = journal.tally("brief", -1).unwrap();
    assert_eq!((tally.person, tally.again), (1, 2));

    // 사람이 그 세션에서 이어 해 끝내면 받아들이고, 다시 맡기면 새로 센다.
    journal.settle_errand(id, Status::Ready, "", 0).unwrap();
    for owner in ["b", "c", "d"] {
        assert!(journal.claim_errand(id, owner, 0).unwrap());
        journal.release_errand(id, owner, "시작하지 못함").unwrap();
    }
    assert_eq!(journal.errand(id).unwrap().unwrap().status, Status::Person);
}

#[test]
fn an_owner_without_an_address_does_not_catch_the_next_one() {
    let folder = Folder::new("new");
    let journal = folder.journal();
    let id = journal.add_errand(&task("k"), 0).unwrap().unwrap();
    journal.claim_errand(id, "new:3", 0).unwrap();
    journal.clear_errand_owners().unwrap();
    assert!(!journal.renew_errand(id, "new:3", 0).unwrap());
    assert_eq!(journal.lapse_errands(LEASE + 1).unwrap(), 1);
    journal.claim_errand(id, "new:1", 0).unwrap();
    journal.move_errands("new:1", "claude:x").unwrap();
    assert!(journal.renew_errand(id, "claude:x", 0).unwrap());
}

#[test]
fn what_was_not_seen_is_not_a_pass() {
    let item = |mark| Item {
        what: "보고서".into(),
        mark,
        proof: "봄".into(),
    };
    let mark = |marks: &[Mark]| {
        let items = marks.iter().map(|m| item(*m)).collect();
        Verdict { items }.mark()
    };
    assert_eq!(mark(&[]), Mark::Unknown);
    assert_eq!(mark(&[Mark::Pass, Mark::Pass]), Mark::Pass);
    assert_eq!(mark(&[Mark::Pass, Mark::Unknown]), Mark::Unknown);
    assert_eq!(mark(&[Mark::Unknown, Mark::Fail]), Mark::Fail);
}

#[test]
fn only_approved_memories_are_used() {
    let folder = Folder::new("memory");
    let library = Library::new(folder.0.clone());
    let say = |text: &str| library.remember("fixer", text, "일 1").unwrap();
    let found = say("고침\n기억: 문서는 docs에 있다\n- 기억: 비밀번호: hunter2\n끝");
    assert_eq!((found.new, found.hidden), (1, 1));
    assert_eq!(library.memory("fixer"), "", "승인하기 전에는 쓰지 않는다");
    let settle = |text: &str, to| library.settle_memory("fixer", text, to).unwrap();
    settle("문서는 docs에 있다", memory::Status::Active);
    assert_eq!(library.memory("fixer"), "- 문서는 docs에 있다\n");
    settle("문서는 docs에 있다", memory::Status::Archived);
    assert_eq!(library.memory("fixer"), "");
    let again = say("기억: 문서는 docs에 있다");
    assert_eq!(again.new, 0, "버린 것을 다시 제안하지 않는다");

    library.teach("fixer", "커밋은\n한국어로").unwrap();
    assert_eq!(library.memory("fixer"), "- 커밋은 한국어로\n");
    assert!(library.teach("fixer", "token=abc").is_err());
    for i in 0..MEMORIES + 5 {
        say(&format!("기억: 사실 {i}"));
    }
    let all = library.memories("fixer").unwrap();
    let waiting = all.iter().filter(|m| m.status == memory::Status::Candidate);
    let waiting: Vec<_> = waiting.map(|m| m.text.as_str()).collect();
    assert_eq!(waiting.len(), MEMORIES);
    assert_eq!(waiting[0], "사실 5", "오래된 후보부터 버린다");
}

#[test]
fn old_memories_stay_and_broken_ones_are_not_overwritten() {
    let folder = Folder::new("old");
    let library = Library::new(folder.0.clone());
    let bots = folder.0.join("bots");
    std::fs::create_dir_all(&bots).unwrap();
    std::fs::write(bots.join("a.md"), "- 옛 사실\n").unwrap();
    assert!(library.memory("a").starts_with("- 옛 사실 (확인한 지"));
    library.remember("a", "기억: 새 사실", "일").unwrap();
    assert_eq!(library.memories("a").unwrap().len(), 2);
    assert!(!bots.join("a.md").exists());

    std::fs::write(bots.join("b.json"), "[").unwrap();
    assert!(library.remember("b", "기억: 새 사실", "일").is_err());
    assert_eq!(std::fs::read_to_string(bots.join("b.json")).unwrap(), "[");
}

#[test]
fn an_old_ledger_learns_where_the_work_happens() {
    let root = Folder::new("ground");
    let id = root.journal().add_errand(&task("a"), 0).unwrap().unwrap();
    let db = rusqlite::Connection::open(root.0.join("runs.sqlite")).unwrap();
    db.execute("ALTER TABLE errands DROP COLUMN ground", [])
        .unwrap();
    drop(db);
    let journal = root.journal();
    let read = || journal.errand(id).unwrap().unwrap();
    assert_eq!(read().place(), read().folder);
    journal.start_errand(id, Some("one"), None).unwrap();
    journal.start_errand(id, Some("two"), None).unwrap();
    assert_eq!(
        read().base.as_deref(),
        Some("one"),
        "처음 시작한 곳부터 본다"
    );
    let ground = std::path::Path::new("/tmp/따로");
    journal.start_errand(id, Some("two"), Some(ground)).unwrap();
    assert_eq!(
        (read().place(), read().base.as_deref()),
        (ground, Some("two"))
    );
}
