//! 세션 만들기, 지시, 승인, 연결, 끝내기를 가짜 CLI로 시험한다. 실제 프로세스는 뜨지 않는다.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use jihwi_app::{
    command,
    progress::Progress,
    stay::Stay,
    view::Jihwi,
    work::{Purpose, Sink},
};
use jihwi_core::{
    builds::Build,
    control::Job,
    errand::{self, Errand, Item, Mark, Status, Task},
    github::Gh,
    hook::Delivery,
    host::{Found, Kept},
    keeper::{self, Order},
    memory,
    model::{Certainty, Fact, LinkKind},
    plan::{Kind, Pattern, Piece, Plan},
    qa::Tool,
    ran::{End, Ran, Runs},
    review::Verdict,
    routing::Duty,
    run::{Journal, Phase, Run},
    session::{Agent, Ask, Choice, Grant, Line, Provider, Record, Spec, State, Update, Wants},
    transcript::{Usage, Vital},
    verify::Outcome,
    workflow::{Bot, Library, Trigger, Workflow, example},
};

#[derive(Default)]
struct Log {
    specs: Vec<Spec>,
    sinks: Vec<Sink>,
    calls: Vec<String>,
    jobs: Vec<Job>,
    fail: bool,
    checks: Vec<String>,
    /// 나누기를 맡은 모델과 할 일
    splits: Vec<String>,
    pieces: Vec<Piece>,
    code: i32,
    output: String,
    /// 명령을 실행하는 순간에 저장돼 있던 작업을 보려는 DB
    db: Option<std::path::PathBuf>,
    /// 그때 저장돼 있던 단계의 상태
    kept: Vec<Vec<Phase>>,
}

type Shared = Arc<Mutex<Log>>;

struct Mock(usize, Shared);

impl Mock {
    fn log(&self, call: String) {
        self.1
            .lock()
            .unwrap()
            .calls
            .push(format!("{} {call}", self.0));
    }
}

impl Agent for Mock {
    fn send(&self, prompt: &str) {
        self.log(format!("send {prompt}"));
    }
    fn answer(&self, ask: &str, allow: bool) {
        self.log(format!("answer {ask} {allow}"));
    }
    fn reply(&self, ask: &str, answers: &[Vec<String>]) {
        self.log(format!("reply {ask} {answers:?}"));
    }
    fn interrupt(&self) {
        self.log("interrupt".into());
    }
    fn close(&self) {
        self.log("close".into());
    }
    fn closed(&self) -> bool {
        true
    }
}

struct App {
    view: Entity<Jihwi>,
    cx: VisualTestContext,
    log: Shared,
    /// 처음 설정을 고칠 때 만든다.
    home: Option<Home>,
}

/// 테스트가 끝나면 지우는 설정 폴더
struct Home(std::path::PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn external(address: &str, pid: u32) -> Fact {
    Fact::Node {
        address: address.into(),
        agent: address.split(':').next().unwrap().into(),
        label: format!("밖 {address}"),
        state: "busy".into(),
        // 새 작업의 폴더와 겹치지 않는 곳
        cwd: Some(
            std::env::temp_dir()
                .join("jihwi-outside")
                .display()
                .to_string(),
        ),
        pid: Some(pid),
        model: None,
    }
}

/// 이 폴더에 밖에서 띄워 둔 세션
fn outside(folder: &std::path::Path, now: &str) -> Fact {
    let mut fact = external("codex:ext", 77);
    if let Fact::Node { cwd, state, .. } = &mut fact {
        *cwd = Some(folder.display().to_string());
        *state = now.into();
    }
    fact
}

impl App {
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(command::bind);
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |window, cx| {
                    gpui::AppContext::new(cx, |cx| Jihwi::new(window, cx))
                })
            })
            .await
            .unwrap();
        let view = window.root(cx).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let log = Shared::default();
        let (starts, jobs, checks) = (log.clone(), log.clone(), log.clone());
        let splits = log.clone();
        view.update(&mut cx, |view, cx| {
            view.replace_backend(
                Box::new(move |spec, sink| {
                    let mut log = starts.lock().unwrap();
                    log.specs.push(spec.clone());
                    log.sinks.push(sink);
                    Ok(Box::new(Mock(log.sinks.len() - 1, starts.clone())))
                }),
                Arc::new(move |job| {
                    let mut log = jobs.lock().unwrap();
                    log.jobs.push(job.clone());
                    anyhow::ensure!(!log.fail, "실패함");
                    Ok(())
                }),
                Arc::new(|address| {
                    Ok(vec![
                        Line::You(format!("{address}의 지난 질문")),
                        Line::Agent("지난 답".into()),
                    ])
                }),
                Arc::new(move |command, _, _| {
                    let mut log = checks.lock().unwrap();
                    log.checks.push(command.into());
                    if let Some(db) = log.db.clone() {
                        let runs = Journal::open(&db)?.open_runs()?.0;
                        let phases = runs.iter().map(|r| r.parts.iter());
                        let phases = phases.flat_map(|p| p.map(|p| p.phase.clone()));
                        log.kept.push(phases.collect());
                    }
                    let times = log.checks.len();
                    Ok(Outcome {
                        code: Some(log.code),
                        output: log.output.replace("{n}", &times.to_string()),
                    })
                }),
            );
            // 실제 모델을 부르면 구독을 쓰고 결과도 그때마다 다르다.
            view.replace_review(Arc::new(|_, _, _, _| Ok(Verdict::default())));
            view.replace_split(Arc::new(move |request, _, _| {
                let mut log = splits.lock().unwrap();
                log.splits
                    .push(format!("{} {}", request.model, request.task));
                anyhow::ensure!(!log.fail, "답이 없음");
                Ok(log.pieces.clone())
            }));
            view.set_facts(
                vec![external("codex:ext", 77), external("codex:twin", 77)],
                cx,
            );
        });
        cx.run_until_parked();
        let home = None;
        let mut app = Self {
            view,
            cx,
            log,
            home,
        };
        let folder = std::env::temp_dir().display().to_string();
        app.edit_settings(|s| s.recent_folders = vec![folder]);
        app
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    /// 화면에 그려진 자리를 찾아 누른다.
    fn click(&mut self, name: &'static str) {
        let bounds = self.cx.debug_bounds(name).expect(name);
        self.cx
            .simulate_click(bounds.center(), Modifiers::default());
        self.cx.run_until_parked();
    }

    fn text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    fn event(&mut self, session: usize, update: Update) {
        self.log.lock().unwrap().sinks[session](update);
        self.cx.run_until_parked();
    }

    /// 새 작업을 시작하고 CLI가 준비됐다고 알린다.
    fn begin(&mut self, task: &str, address: &str) -> usize {
        self.keys("cmd-n");
        self.text(task);
        self.keys("enter");
        self.keys("enter");
        // 밖의 세션이 같은 폴더에서 일하는 중이면 묻는다.
        if self.purpose() == Purpose::Folder {
            self.keys("down enter");
        }
        let session = self.log.lock().unwrap().sinks.len() - 1;
        self.event(
            session,
            Update::Started {
                address: address.into(),
                model: None,
            },
        );
        self.event(session, Update::Working);
        session
    }

    fn ask(&mut self, session: usize, id: &str, risk: Option<&str>) {
        self.event(
            session,
            Update::Ask(Ask {
                id: id.into(),
                title: "Bash".into(),
                detail: "명령".into(),
                risk: risk.map(Into::into),
                wants: Wants::Other,
            }),
        );
    }

    fn wait(&mut self, millis: u64) {
        self.cx
            .executor()
            .advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.log.lock().unwrap().calls)
    }

    fn jobs(&self) -> Vec<Job> {
        self.log.lock().unwrap().jobs.clone()
    }

    fn selected(&self) -> String {
        self.view
            .read_with(&self.cx, |v, _| v.selected().unwrap_or_default().to_owned())
    }

    fn progress(&self, address: &str) -> Progress {
        self.view
            .read_with(&self.cx, |v, _| v.progress_of(address).unwrap())
    }

    fn chat(&self) -> Vec<Line> {
        self.view.read_with(&self.cx, |v, _| v.chat().to_vec())
    }

    fn purpose(&self) -> Purpose {
        self.view.read_with(&self.cx, |v, _| v.purpose())
    }

    fn warning(&self) -> String {
        self.view
            .read_with(&self.cx, |v, _| v.warning().unwrap_or_default().to_owned())
    }
}

#[gpui::test]
async fn unmatched_text_becomes_new_work(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.text("Fix 로그인");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Folder);
    app.keys("right tab enter");
    {
        let log = app.log.lock().unwrap();
        let spec = &log.specs[0];
        assert_eq!(spec.prompt, "Fix 로그인", "대소문자를 바꾸지 않는다");
        assert_eq!(spec.model.as_deref(), Some("sonnet"));
        assert_eq!(spec.effort.as_deref(), Some("high"));
    }
    app.event(
        0,
        Update::Started {
            address: "claude:new".into(),
            model: None,
        },
    );
    assert_eq!(app.selected(), "claude:new");
}

#[gpui::test]
async fn new_work_takes_a_grant_and_the_app_answers_within_it(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.keys("cmd-n");
    app.text("가");
    // 권한 목록에서 두 칸 아래는 "명령까지 허용"이다.
    app.keys("enter cmd-shift-p down down enter enter");
    let spec = app.log.lock().unwrap().specs[0].clone();
    assert_eq!(spec.grant, Grant::Commands);
    let ask = |id: &str, wants, risk: Option<&str>| {
        Update::Ask(Ask {
            id: id.into(),
            title: "Bash".into(),
            detail: "cargo test".into(),
            risk: risk.map(Into::into),
            wants,
        })
    };
    app.event(0, ask("run", Wants::Command, None));
    app.event(0, ask("push", Wants::Command, Some("push")));
    let outside = Wants::Edit(vec!["/etc/hosts".into()]);
    app.event(0, ask("outside", outside, None));
    assert_eq!(app.calls(), ["0 answer run true"]);
}

#[gpui::test]
async fn settings_decide_how_new_work_starts(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    // 모델, effort, 처리 방식, 권한 순서다. 권한은 왼쪽으로 한 번이면 "모두 허용"이다.
    app.keys("cmd-, down down down left down left escape");
    let chosen = app
        .view
        .read_with(&app.cx, |v, _| (v.settings().method, v.settings().grant));
    assert_eq!(chosen, (Some(Pattern::Debate), Grant::Full));
    app.keys("cmd-n");
    app.text("어느 쪽이 나을까");
    app.keys("enter enter");
    assert_eq!(app.purpose(), Purpose::Plan);
    assert_eq!(app.plan().pattern, Pattern::Debate);
    assert!(
        app.log.lock().unwrap().splits.is_empty(),
        "토론은 나누지 않는다"
    );
    app.keys("escape cmd-shift-m up up up up up enter enter");
    let spec = app.log.lock().unwrap().specs[0].clone();
    assert_eq!(spec.grant, Grant::Full);
}

#[gpui::test]
async fn matching_text_only_searches(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.text("twin");
    app.keys("enter");
    assert_eq!(app.selected(), "codex:twin");
    assert!(app.log.lock().unwrap().specs.is_empty());
}

#[gpui::test]
async fn instruct_and_interrupt(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.text("테스트도 돌려줘");
    app.keys("enter cmd-.");
    assert_eq!(app.calls(), ["0 send 테스트도 돌려줘", "0 interrupt"]);
}

#[gpui::test]
async fn instruction_before_ready_is_not_lost(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.keys("cmd-n");
    app.text("가");
    app.keys("enter enter");
    app.text("나");
    app.keys("enter");
    app.event(0, Update::Working);
    assert_eq!(app.calls(), ["0 send 나"]);
}

#[gpui::test]
async fn approval_needs_time_to_read(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.ask(0, "r1", None);
    app.keys("cmd-y");
    assert!(app.calls().is_empty(), "뜨자마자 눌린 키는 무시한다");
    app.wait(500);
    app.keys("enter");
    assert!(app.calls().is_empty(), "Enter로는 허용되지 않는다");
    app.keys("cmd-y");
    app.ask(0, "r2", None);
    app.wait(500);
    app.keys("cmd-shift-y");
    assert_eq!(app.calls(), ["0 answer r1 true", "0 answer r2 false"]);
}

#[gpui::test]
async fn risky_approval_needs_the_word(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.ask(0, "r", Some("rm"));
    app.wait(500);
    app.keys("cmd-y");
    assert!(app.calls().is_empty());
    app.text("rm");
    app.keys("cmd-y");
    assert_eq!(app.calls(), ["0 answer r true"]);
}

#[gpui::test]
async fn link_passes_results_until_disconnected(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("받는일", "claude:b");
    app.begin("주는일", "claude:a");
    let link = |app: &mut App| {
        app.keys("cmd-l");
        app.text("받는일");
        app.keys("enter");
    };
    link(&mut app);
    app.event(1, Update::Text("결과 42".into()));
    app.event(1, Update::Idle);
    let calls = app.calls();
    assert!(calls.len() == 1 && calls[0].starts_with("0 send") && calls[0].contains("결과 42"));

    // 되돌아오는 연결은 만들지 않는다. 지금은 받는 세션이 선택돼 있다.
    app.keys("cmd-l");
    app.text("주는일");
    app.keys("enter");
    assert!(app.warning().contains("되돌아오는"), "{}", app.warning());
    app.keys("escape escape");

    app.text("주는일");
    app.keys("escape escape escape");
    app.text("주는일");
    app.keys("escape");
    assert_eq!(app.selected(), "claude:a");
    link(&mut app);
    app.event(1, Update::Text("결과 43".into()));
    app.event(1, Update::Idle);
    assert!(app.calls().is_empty(), "해제한 뒤에는 넘기지 않는다");
}

#[gpui::test]
async fn interrupted_work_is_not_passed_on(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("받는일", "claude:b");
    app.begin("주는일", "claude:a");
    app.keys("cmd-l");
    app.text("받는일");
    app.keys("enter escape escape escape");
    app.text("주는일");
    app.keys("escape cmd-.");
    app.event(1, Update::Text("하다 만 답".into()));
    app.event(1, Update::Idle);
    assert_eq!(app.calls(), ["1 interrupt"]);
}

#[gpui::test]
async fn external_session_ends_only_after_confirmation(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    assert_eq!(app.selected(), "codex:ext");
    app.keys("cmd-e");
    assert_eq!(app.purpose(), Purpose::Confirm);
    app.keys("escape");
    assert!(app.jobs().is_empty());
    app.keys("cmd-e enter");
    let end = Job::End {
        address: "codex:ext".into(),
        pid: Some(77),
    };
    assert_eq!(app.jobs(), [end]);
}

#[gpui::test]
async fn delete_needs_the_word(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.keys("cmd-backspace enter");
    assert!(app.jobs().is_empty() && app.calls().is_empty());
    app.text("삭제");
    app.keys("enter");
    assert_eq!(app.calls(), ["0 close"]);
    let delete = Job::Delete {
        address: "claude:a".into(),
    };
    assert_eq!(app.jobs(), [delete]);
}

#[gpui::test]
async fn external_session_is_taken_over(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.keys("enter");
    app.text("이어서 해줘");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Confirm);
    assert!(app.log.lock().unwrap().specs.is_empty());
    app.keys("enter");
    assert!(matches!(
        app.jobs()[..],
        [Job::CheckResume { .. }, Job::End { .. }]
    ));
    let spec = app.log.lock().unwrap().specs[0].clone();
    assert_eq!(spec.resume.as_deref(), Some("ext"));
    assert_eq!(spec.prompt, "이어서 해줘");
}

#[gpui::test]
async fn failed_end_does_not_start_a_second_copy(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.log.lock().unwrap().fail = true;
    app.keys("enter");
    app.text("이어서");
    app.keys("enter enter");
    assert!(app.log.lock().unwrap().specs.is_empty());
    assert!(app.warning().contains("실패함"));
}

#[gpui::test]
async fn quitting_warns_about_running_work(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    let quit = |app: &mut App| app.view.update(&mut app.cx, |v, cx| v.may_quit(cx));
    assert!(!quit(&mut app));
    assert!(quit(&mut app));
    app.event(0, Update::Idle);
    app.keys("escape");
    assert!(quit(&mut app), "쉬는 세션만 있으면 묻지 않는다");
}

#[gpui::test]
async fn mouse_reaches_every_command(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    // 첫 노드 위를 오른쪽 클릭하면 그 세션의 명령 목록이 뜬다.
    let node = gpui::point(gpui::px(316.0), gpui::px(90.0));
    app.cx
        .simulate_mouse_down(node, MouseButton::Right, Modifiers::default());
    app.cx.run_until_parked();
    assert_eq!(app.purpose(), Purpose::Menu);
    app.click("menu-모든 명령");
    assert_eq!(app.purpose(), Purpose::Command);
    app.text("세션 끝내기");
    app.click("command-cmd-e");
    assert_eq!(app.purpose(), Purpose::Confirm);
}

#[gpui::test]
async fn finished_answer_is_not_completion(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let session = app.begin("작업", "claude:a");
    assert_eq!(app.progress("claude:a"), Progress::Working);
    app.event(session, Update::Text("모두 완료했습니다".into()));
    app.event(session, Update::Idle);
    assert_eq!(app.progress("claude:a"), Progress::Answered);
    assert!(app.log.lock().unwrap().checks.is_empty());
}

#[gpui::test]
async fn completion_is_decided_by_the_command_and_repeated(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let session = app.begin("작업", "claude:a");
    app.event(session, Update::Idle);
    app.log.lock().unwrap().code = 1;
    app.keys("cmd-t");
    assert_eq!(app.purpose(), Purpose::Check);
    app.text("make check");
    app.keys("enter");
    assert_eq!(app.log.lock().unwrap().checks, ["make check"]);
    assert_eq!(app.progress("claude:a"), Progress::Failed);

    app.log.lock().unwrap().code = 0;
    app.text("고쳐줘");
    app.keys("enter");
    app.event(session, Update::Working);
    assert_eq!(app.progress("claude:a"), Progress::Working);
    app.event(session, Update::Idle);
    assert_eq!(
        app.log.lock().unwrap().checks.len(),
        2,
        "끝날 때마다 다시 확인"
    );
    assert_eq!(app.progress("claude:a"), Progress::Passed);
}

#[gpui::test]
async fn stopped_answer_is_not_checked(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let session = app.begin("작업", "claude:a");
    app.keys("cmd-.");
    app.event(session, Update::Idle);
    assert_eq!(app.progress("claude:a"), Progress::Other);
}

#[gpui::test]
async fn external_session_shows_its_past_and_keeps_it(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.view.update(&mut app.cx, |view, cx| {
        view.set_facts(vec![external("claude:solo", 5)], cx)
    });
    app.keys("down enter");
    assert_eq!(app.selected(), "claude:solo");
    let past = [
        Line::You("claude:solo의 지난 질문".into()),
        Line::Agent("지난 답".into()),
    ];
    assert_eq!(app.chat(), past);
    app.text("이어서");
    app.keys("enter");
    if app.purpose() == Purpose::Confirm {
        app.keys("enter");
    }
    assert_eq!(app.chat()[..2], past);
    assert_eq!(app.chat()[2..], [Line::You("이어서".into())]);
}

#[gpui::test]
async fn context_usage_reaches_the_screen(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let session = app.begin("작업", "claude:a");
    let usage = Usage {
        used: 300,
        size: Some(400),
        assumed: false,
    };
    app.event(session, Update::Usage(usage));
    let shown = app.view.read_with(&app.cx, |v, _| {
        let node = v.node("claude:a").unwrap();
        v.vital(node).usage.unwrap().percent()
    });
    assert_eq!(shown, Some(75));
}

fn idle(address: &str, pid: u32) -> Fact {
    let mut fact = external(address, pid);
    if let Fact::Node { state, .. } = &mut fact {
        *state = "idle".into();
    }
    fact
}

#[gpui::test]
async fn cleanup_ends_only_sessions_nobody_needs(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let link = |from: &str, to: &str| Fact::Link {
        id: format!("{from}{to}"),
        from: from.into(),
        to: to.into(),
        kind: LinkKind::Spawned,
        certainty: Certainty::Confirmed,
        evidence: String::new(),
        at: None,
    };
    let facts = vec![
        idle("claude:done", 1),
        idle("claude:lead", 2),
        external("codex:worker", 3),
        link("claude:lead", "codex:worker"),
        idle("codex:half", 4),
        external("codex:busyhalf", 4),
        idle("agy:later", 5),
    ];
    app.view
        .update(&mut app.cx, |view, cx| view.set_facts(facts.clone(), cx));
    app.keys("cmd-shift-e");
    assert_eq!(app.purpose(), Purpose::Confirm);
    assert!(app.jobs().is_empty(), "확인 전에는 끝내지 않는다");
    app.keys("enter");
    assert_eq!(
        app.purpose(),
        Purpose::Confirm,
        "완료 확인된 세션이 없으면 Enter로 쉬는 세션을 끝내지 않는다"
    );
    assert!(app.jobs().is_empty());
    assert!(app.warning().contains("tab"), "{}", app.warning());
    app.keys("tab");
    // 목록을 읽는 사이 다시 일을 시작했다.
    let mut facts = facts;
    facts[6] = external("agy:later", 5);
    app.view
        .update(&mut app.cx, |view, cx| view.set_facts(facts, cx));
    app.keys("enter");
    let end = Job::End {
        address: "claude:done".into(),
        pid: Some(1),
    };
    assert_eq!(app.jobs(), [end]);
}

#[gpui::test]
async fn cleanup_starts_with_verified_sessions(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.view.update(&mut app.cx, |view, cx| {
        view.set_facts(vec![idle("claude:rest", 1)], cx)
    });
    let session = app.begin("작업", "claude:a");
    app.event(session, Update::Idle);
    app.keys("cmd-t");
    app.text("make check");
    app.keys("enter");
    app.keys("cmd-shift-e enter");
    assert!(app.jobs().is_empty(), "쉬는 세션은 건드리지 않는다");
    assert!(app.calls().iter().any(|c| c.ends_with("close")));

    let session = app.begin("작업", "claude:b");
    app.event(session, Update::Idle);
    app.keys("cmd-t");
    app.text("make check");
    app.keys("enter");
    app.keys("cmd-shift-e tab enter");
    assert_eq!(app.jobs().len(), 1, "tab으로 쉬는 세션까지 넓힌다");
}

fn usage(used: u64) -> Update {
    Update::Usage(Usage {
        used,
        size: Some(100),
        assumed: false,
    })
}

#[gpui::test]
async fn full_session_hands_over_to_a_new_one(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let old = app.begin("작업", "claude:old");
    app.event(old, usage(85));
    app.event(old, Update::Idle);
    app.calls();
    app.text("다음 일");
    app.keys("enter");
    let calls = app.calls();
    assert!(calls[0].contains("인계 메모"), "메모부터 받는다");
    assert_eq!(app.log.lock().unwrap().specs.len(), 1);

    app.event(old, Update::Text("남은 일은 둘".into()));
    app.event(old, Update::Idle);
    {
        let log = app.log.lock().unwrap();
        let spec = &log.specs[1];
        assert!(spec.prompt.starts_with("다음 일") && spec.prompt.contains("남은 일은 둘"));
        assert_eq!(spec.resume, None);
    }
    assert!(
        app.calls().iter().any(|c| c == "0 close"),
        "옛 세션을 끝낸다"
    );
    app.event(
        1,
        Update::Started {
            address: "claude:new".into(),
            model: None,
        },
    );
    assert_eq!(app.selected(), "claude:new");
    assert!(
        app.chat().contains(&Line::You("작업".into())),
        "지난 대화를 이어 보여준다"
    );
}

#[gpui::test]
async fn missing_memo_keeps_the_old_session(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let old = app.begin("작업", "claude:old");
    app.event(old, usage(85));
    app.event(old, Update::Idle);
    app.text("다음 일");
    app.keys("enter");
    app.calls();
    app.event(old, Update::Error("한도 초과".into()));
    app.event(old, Update::Idle);
    assert_eq!(app.calls(), ["0 send 다음 일"]);
    assert_eq!(app.log.lock().unwrap().specs.len(), 1);
}

#[gpui::test]
async fn settings_can_keep_the_full_session(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.keys("cmd-,");
    assert_eq!(app.purpose(), Purpose::Settings);
    app.keys("down down down down down down down right escape");
    let old = app.begin("작업", "claude:old");
    app.event(old, usage(95));
    app.event(old, Update::Idle);
    app.calls();
    app.text("다음 일");
    app.keys("enter");
    assert_eq!(app.calls(), ["0 send 다음 일"]);
}

#[gpui::test]
async fn default_model_and_disconnect_apply_to_new_work(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    // 자동 다음은 opus, 그다음은 sonnet이다.
    app.keys("cmd-, right right down right escape");
    app.begin("작업", "claude:a");
    {
        let log = app.log.lock().unwrap();
        assert_eq!(log.specs[0].model.as_deref(), Some("sonnet"));
        assert_eq!(log.specs[0].effort.as_deref(), Some("high"));
    }
    app.view.read_with(&app.cx, |v, _| {
        assert!(v.node("codex:ext").is_some());
    });
    app.keys(
        "escape escape cmd-, down down down down down down down down down down down down right",
    );
    app.view.read_with(&app.cx, |v, _| {
        assert!(v.node("codex:ext").is_none(), "해제한 구독의 세션은 숨긴다");
    });
    app.keys("up right escape cmd-n");
    app.text("다른 일");
    app.keys("enter");
    assert!(app.warning().contains("연결된 구독이 없음"));
}

#[gpui::test]
async fn stopping_the_memo_keeps_the_session_and_says_so(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let old = app.begin("작업", "claude:old");
    app.event(old, usage(85));
    app.event(old, Update::Idle);
    app.text("다음 일");
    app.keys("enter cmd-.");
    app.event(old, Update::Text("쓰다 만 메모".into()));
    app.event(old, Update::Idle);
    assert!(app.warning().contains("보내지 않음"));
    assert_eq!(app.log.lock().unwrap().specs.len(), 1);
    assert_eq!(app.selected(), "claude:old");
}

fn piece(title: &str, after: &[usize], file: &str) -> Piece {
    Piece {
        title: title.into(),
        task: format!("{title} 하기"),
        duty: Some(Duty::T1Code),
        after: after.into(),
        files: vec![file.into()],
        ..Piece::default()
    }
}

impl App {
    /// 새 작업 화면에서 단계로 나눈다.
    fn split(&mut self, pieces: Vec<Piece>) {
        self.log.lock().unwrap().pieces = pieces;
        self.keys("cmd-n");
        self.text("표 만들기");
        self.keys("enter cmd-p");
    }

    fn plan(&self) -> Plan {
        let plan = self.view.read_with(&self.cx, |v, _| v.plan().cloned());
        plan.expect("계획 화면이 아님")
    }

    fn models(&self) -> Vec<String> {
        let assigned = |s: &jihwi_core::plan::Step| {
            let a = s.assigned.clone().unwrap();
            format!("{} {}", a.model, a.effort.unwrap())
        };
        self.plan().steps.iter().map(assigned).collect()
    }
}

#[gpui::test]
async fn everything_in_a_plan_can_be_changed_before_it_runs(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.split(vec![piece("가", &[], "a"), piece("나", &[], "b")]);
    assert_eq!(app.log.lock().unwrap().splits, ["sonnet 표 만들기"]);
    assert_eq!(app.purpose(), Purpose::Plan);
    assert_eq!(app.plan().pattern, Pattern::Split);
    assert_eq!(app.models(), ["sonnet low", "sonnet low", "sonnet medium"]);

    app.keys("down right tab");
    assert_eq!(app.models()[0], "haiku high");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::EditStep);
    app.keys("cmd-a");
    app.text("다른 일");
    app.keys("enter cmd-t");
    app.text("$ make test");
    app.keys("enter");
    let step = app.plan().steps[0].clone();
    assert_eq!(
        (step.task.as_str(), step.check.as_deref()),
        ("다른 일", Some("make test"))
    );

    app.keys("enter");
    app.text(" 취소할 글");
    app.keys("escape");
    assert_eq!(
        app.plan().steps[0].task,
        "다른 일",
        "esc는 고치던 글만 버린다"
    );

    app.keys("down cmd-backspace");
    assert_eq!(app.plan().steps.len(), 2);
    assert_eq!(app.plan().pattern, Pattern::Sequence);
    app.keys("cmd-k");
    assert_eq!(app.purpose(), Purpose::Plan, "계획을 잃지 않는다");
    assert!(app.log.lock().unwrap().specs.is_empty(), "시작 전이다");
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Folder);
}

#[gpui::test]
async fn a_plan_for_one_session_starts_and_is_checked(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let mut first = piece("가", &[], "a");
    first.check = "make test".into();
    let mut second = piece("나", &[1], "b");
    second.duty = Some(Duty::T3Code);
    app.split(vec![first, second]);
    app.keys("left enter");
    {
        let log = app.log.lock().unwrap();
        let spec = &log.specs[0];
        assert_eq!(spec.model.as_deref(), Some("opus"), "어려운 단계에 맞춘다");
        assert_eq!(spec.effort.as_deref(), Some("high"));
        assert!(spec.prompt.contains("표 만들기") && spec.prompt.contains("2. 나: 나 하기"));
    }
    let address = "claude:a".to_owned();
    app.event(
        0,
        Update::Started {
            address,
            model: None,
        },
    );
    app.event(0, Update::Working);
    app.event(0, Update::Idle);
    assert_eq!(app.log.lock().unwrap().checks, ["make test"]);
    assert_eq!(app.progress("claude:a"), Progress::Passed);
}

#[gpui::test]
async fn failed_or_broken_split_returns_to_the_draft(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.split(vec![piece("가", &[3], "a")]);
    assert_eq!(app.purpose(), Purpose::Folder);
    assert!(app.warning().contains("3단계"), "{}", app.warning());
    app.log.lock().unwrap().fail = true;
    app.keys("cmd-p");
    assert_eq!(app.purpose(), Purpose::Folder);
    assert!(app.warning().contains("답이 없음"));
    app.keys("enter");
    assert_eq!(app.log.lock().unwrap().specs[0].prompt, "표 만들기");
}

#[gpui::test]
async fn handover_keeps_the_difficulty_of_the_first_task(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let old = app.begin("아키텍처 설계 검토해줘", "claude:old");
    let first = app.log.lock().unwrap().specs[0].clone();
    app.event(old, usage(85));
    app.event(old, Update::Idle);
    app.text("계속해줘");
    app.keys("enter");
    app.event(old, Update::Text("메모".into()));
    app.event(old, Update::Idle);
    let next = app.log.lock().unwrap().specs[1].clone();
    assert_eq!((next.model, next.effort), (first.model, first.effort));
}

/// 데스크톱 앱 안의 세션은 자기 프로세스가 없다.
fn in_app(address: &str, state: &str) -> Fact {
    let mut fact = external(address, 1);
    if let Fact::Node { pid, state: s, .. } = &mut fact {
        *pid = None;
        *s = state.into();
    }
    fact
}

impl App {
    fn see(&mut self, facts: Vec<Fact>) {
        self.view
            .update(&mut self.cx, |view, cx| view.set_facts(facts, cx));
        self.cx.run_until_parked();
    }

    fn hidden(&self) -> Vec<String> {
        self.view
            .read_with(&self.cx, |v, _| v.settings().hidden.clone())
    }
}

#[gpui::test]
async fn session_inside_another_app_is_hidden_not_killed(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.see(vec![in_app("codex:desk", "idle"), idle("claude:other", 9)]);
    app.keys("down");
    assert_eq!(app.selected(), "codex:desk");
    app.keys("cmd-backspace");
    assert_eq!(app.purpose(), Purpose::Find, "지우기 확인창을 열지 않는다");
    app.keys("cmd-e");
    assert!(app.warning().contains("화면에서만"), "{}", app.warning());
    assert_eq!(app.selected(), "claude:other", "카드가 사라진다");
    app.see(vec![in_app("codex:desk", "idle"), idle("claude:other", 9)]);
    assert_eq!(app.hidden(), ["codex:desk"], "다시 읽어도 숨어 있다");
    app.see(vec![in_app("codex:desk", "busy"), idle("claude:other", 9)]);
    assert!(app.hidden().is_empty(), "다시 일하면 나타난다");
    app.keys("down cmd-e");
    assert!(app.warning().contains("그 앱에서"));
    assert!(app.hidden().is_empty());
    assert!(app.jobs().is_empty(), "프로세스는 건드리지 않는다");
}

#[gpui::test]
async fn cleanup_hides_sessions_inside_another_app(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.see(vec![
        in_app("codex:desk", "idle"),
        in_app("codex:work", "busy"),
        idle("claude:rest", 1),
    ]);
    app.keys("cmd-shift-e enter");
    assert!(app.hidden().is_empty());
    assert!(app.jobs().is_empty());
    app.keys("tab enter");
    assert_eq!(app.hidden(), ["codex:desk"]);
    let end = Job::End {
        address: "claude:rest".into(),
        pid: Some(1),
    };
    assert_eq!(app.jobs(), [end]);
    // 설정에서 다시 보이게 한다.
    app.keys("cmd-,");
    app.keys(&"down ".repeat(20));
    app.keys("right");
    assert!(app.hidden().is_empty());
}

/// 사용자의 파일 하나를 커밋해 둔 저장소. 끝나면 지운다.
struct Repo(std::path::PathBuf);

impl Repo {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap();
        let root = root.join(format!("jihwi-app-{}-{name}", std::process::id()));
        let repo = Self(root);
        std::fs::create_dir_all(repo.top()).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "test"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        std::fs::write(repo.top().join("mine.txt"), "내 것").unwrap();
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-qm", "처음"]);
        repo
    }

    fn top(&self) -> std::path::PathBuf {
        self.0.join("repo")
    }

    fn git(&self, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(self.top())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

impl App {
    /// 저장소에서 여러 세션의 작업을 시작한다.
    fn run_in(&mut self, repo: &Repo, pieces: Vec<Piece>) {
        self.load_runs(repo);
        self.see(vec![outside(&repo.top(), "idle")]);
        self.split(pieces);
        self.keys("enter");
    }

    fn load_runs(&mut self, repo: &Repo) {
        let (file, grounds) = (repo.0.join("runs.sqlite"), repo.0.join("grounds"));
        self.view
            .update(&mut self.cx, |view, _| view.load_runs(&file, grounds));
    }

    fn phases(&self) -> Vec<Phase> {
        self.view.read_with(&self.cx, |v, _| {
            let run = v.run_now().expect("작업이 없음");
            run.parts.iter().map(|p| p.phase.clone()).collect()
        })
    }

    /// 세션이 파일을 하나 만들고 끝났다고 답한다.
    fn work_and_answer(&mut self, session: usize, file: &str) {
        let cwd = self.log.lock().unwrap().specs[session].cwd.clone();
        std::fs::write(cwd.join(file), file).unwrap();
        self.answer(session);
    }

    fn answer(&mut self, session: usize) {
        let address = format!("claude:{session}");
        self.event(
            session,
            Update::Started {
                address,
                model: None,
            },
        );
        self.event(session, Update::Working);
        self.event(session, Update::Text("모두 완료했습니다".into()));
        self.event(session, Update::Idle);
    }

    fn started(&self) -> usize {
        self.log.lock().unwrap().specs.len()
    }
}

#[gpui::test]
async fn a_split_run_is_merged_only_after_a_person_agrees(cx: &mut TestAppContext) {
    let repo = Repo::new("merge");
    let mut app = App::open(cx).await;
    let mut first = piece("가", &[], "a");
    first.check = "make test".into();
    app.run_in(&repo, vec![first, piece("나", &[], "b")]);
    assert_eq!(app.purpose(), Purpose::Run);
    assert_eq!(app.started(), 2, "독립인 단계는 함께 시작한다");
    app.work_and_answer(0, "a.txt");
    app.work_and_answer(1, "b.txt");
    assert_eq!(
        app.log.lock().unwrap().checks,
        ["make test"],
        "한 번만 확인"
    );
    assert_eq!(app.phases()[..2], [Phase::Passed, Phase::Unchecked]);
    assert_eq!(app.started(), 3, "합치는 단계가 뒤따른다");
    app.answer(2);
    assert!(app.phases().iter().all(Phase::done));
    assert!(!repo.top().join("a.txt").exists(), "아직 합치지 않았다");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Confirm);
    app.keys("escape");
    assert!(!repo.top().join("a.txt").exists(), "취소하면 그대로다");
    app.keys("cmd-p enter");
    app.keys("enter");
    app.wait(200);
    assert!(repo.top().join("a.txt").exists() && repo.top().join("b.txt").exists());
    assert_eq!(app.warning(), "작업을 끝맺음");
    assert!(app.view.read_with(&app.cx, |v, _| v.run_now().is_none()));
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 1);
    let closed = app.calls().iter().filter(|c| c.ends_with("close")).count();
    assert_eq!(closed, 3);
}

#[gpui::test]
async fn false_completion_goes_back_and_a_person_can_retry(cx: &mut TestAppContext) {
    let repo = Repo::new("retry");
    let mut app = App::open(cx).await;
    app.log.lock().unwrap().code = 1;
    app.log.lock().unwrap().output = "{n}번째 오류".into();
    let mut first = piece("가", &[], "a");
    first.check = "make test".into();
    app.run_in(&repo, vec![first, piece("나", &[1], "b")]);
    for _ in 0..3 {
        let last = app.started() - 1;
        app.answer(last);
    }
    assert!(matches!(app.phases()[0], Phase::Failed(_)));
    assert_eq!(app.phases()[1], Phase::Waiting);
    assert_eq!(app.log.lock().unwrap().checks.len(), 3);
    assert!(app.calls().iter().any(|c| c.contains("종료 코드 1")));

    app.log.lock().unwrap().code = 0;
    app.keys("down tab");
    let last = app.started() - 1;
    app.answer(last);
    assert_eq!(app.phases()[0], Phase::Passed);
    assert_eq!(app.phases()[1], Phase::Running);
}

#[gpui::test]
async fn throwing_a_run_away_needs_the_word(cx: &mut TestAppContext) {
    let repo = Repo::new("discard");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[], "b")]);
    app.keys("cmd-backspace enter");
    assert_eq!(app.purpose(), Purpose::Confirm);
    app.text("삭제");
    app.keys("enter");
    app.wait(200);
    assert_eq!(app.warning(), "작업을 버림");
    assert!(!repo.0.join("grounds").join("0").exists());
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

#[gpui::test]
async fn a_run_waits_for_a_person_after_a_restart(cx: &mut TestAppContext) {
    let repo = Repo::new("restart");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[1], "b")]);
    app.work_and_answer(0, "a.txt");
    assert_eq!(app.started(), 2);
    // 갑자기 꺼졌다 켜진 것처럼 저장된 것만으로 다시 연다.
    app.view.update(&mut app.cx, |v, _| v.close_all());
    app.load_runs(&repo);
    assert_eq!(app.phases(), [Phase::Unchecked, Phase::Stopped]);
    assert!(app.warning().contains("⌘P"));
    app.keys("escape cmd-p");
    assert_eq!(
        app.started(),
        2,
        "이어 하기를 고르기 전에는 시작하지 않는다"
    );
    app.keys("enter");
    assert_eq!(app.started(), 3);
    let spec = app.log.lock().unwrap().specs[2].clone();
    assert!(spec.prompt.starts_with("나") && spec.prompt.contains("모두 완료했습니다"));
}

#[gpui::test]
async fn halting_a_run_ends_its_sessions(cx: &mut TestAppContext) {
    let repo = Repo::new("halt");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[], "b")]);
    app.keys("cmd-.");
    assert_eq!(app.calls(), ["0 close", "1 close"]);
    assert_eq!(app.phases()[..2], [Phase::Stopped, Phase::Stopped]);
    app.keys("enter");
    assert_eq!(app.started(), 4);
}

#[gpui::test]
async fn ending_one_session_by_hand_does_not_restart_it(cx: &mut TestAppContext) {
    let repo = Repo::new("byhand");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[], "b")]);
    app.keys("down enter cmd-e enter");
    assert!(matches!(&app.phases()[0], Phase::Failed(e) if e.contains("사람이")));
    assert_eq!(app.phases()[1], Phase::Running);
    assert_eq!(app.started(), 2);
}

#[gpui::test]
async fn a_debate_only_reads(cx: &mut TestAppContext) {
    let repo = Repo::new("debate");
    let mut app = App::open(cx).await;
    let mut compare = piece("고르기", &[], "a");
    compare.files.clear();
    compare.compare = true;
    app.run_in(&repo, vec![compare]);
    assert_eq!(app.started(), 3);
    app.ask(1, "r1", None);
    assert_eq!(app.calls(), ["1 answer r1 false"]);
    for session in 0..3 {
        app.answer(session);
    }
    let sent = app.calls();
    assert_eq!(sent.len(), 3, "서로의 의견을 보낸다: {sent:?}");
}

#[gpui::test]
async fn requests_are_answered_one_session_after_another(cx: &mut TestAppContext) {
    let repo = Repo::new("inbox");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[], "b")]);
    app.ask(0, "r0", None);
    app.ask(1, "r1", Some("rm"));
    app.keys("cmd-i");
    assert_eq!(app.purpose(), Purpose::Inbox);
    assert!(app.sees("ask-0") && app.sees("ask-1"), "한 목록에 모인다");
    app.keys("cmd-y");
    assert!(app.calls().is_empty(), "읽기 전에 눌린 키는 무시한다");
    app.wait(500);
    app.keys("cmd-y");
    assert_eq!(app.calls(), ["0 answer r0 true"]);
    assert!(!app.sees("ask-1"), "답한 것은 사라진다");
    app.wait(500);
    app.keys("cmd-y");
    assert!(app.calls().is_empty(), "위험한 명령은 낱말이 필요하다");
    app.text("rm");
    app.keys("cmd-y");
    assert_eq!(app.calls(), ["1 answer r1 true"]);
    assert_eq!(app.purpose(), Purpose::Inbox);
    assert!(!app.sees("ask-0"));

    // 비어 있던 화면에 새로 온 것도 읽을 만큼 보였으면 한 번에 답한다.
    app.ask(0, "r2", None);
    app.keys("cmd-y");
    assert!(app.calls().is_empty(), "막 나타난 것에는 답하지 않는다");
    app.wait(500);
    app.ask(1, "r3", None);
    app.wait(500);
    app.keys("down cmd-y");
    assert!(app.calls().is_empty(), "옮겨 간 것도 읽을 틈을 둔다");
    app.wait(500);
    app.keys("cmd-y");
    assert_eq!(app.calls(), ["1 answer r3 true"]);
    app.wait(500);
    app.keys("cmd-y");
    assert_eq!(app.calls(), ["0 answer r2 true"]);
    app.ask(0, "r4", None);
    app.wait(500);
    app.keys("cmd-y");
    assert_eq!(app.calls(), ["0 answer r4 true"], "한 번만 눌러도 된다");
}

#[gpui::test]
async fn a_full_session_is_replaced_before_it_tries_again(cx: &mut TestAppContext) {
    let repo = Repo::new("full");
    let mut app = App::open(cx).await;
    app.log.lock().unwrap().code = 1;
    let mut first = piece("가", &[], "a");
    first.check = "make test".into();
    app.run_in(&repo, vec![first, piece("나", &[1], "b")]);
    app.event(0, usage(90));
    app.answer(0);
    assert_eq!(app.started(), 2);
    let spec = app.log.lock().unwrap().specs[1].clone();
    assert!(spec.prompt.contains("가 하기") && spec.prompt.contains("종료 코드 1"));
    assert!(app.calls().contains(&"0 close".to_owned()));
}

#[gpui::test]
async fn a_weakened_test_waits_for_a_person(cx: &mut TestAppContext) {
    let repo = Repo::new("doubt");
    std::fs::create_dir_all(repo.top().join("tests")).unwrap();
    std::fs::write(repo.top().join("tests/a.rs"), "#[test]\n").unwrap();
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-qm", "테스트"]);
    let mut app = App::open(cx).await;
    let mut first = piece("가", &[], "a");
    first.check = "make test".into();
    app.run_in(&repo, vec![first, piece("나", &[1], "b")]);
    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    std::fs::remove_file(cwd.join("tests/a.rs")).unwrap();
    app.answer(0);
    assert_eq!(app.phases()[0], Phase::Running, "한 번은 돌려보낸다");
    app.answer(0);
    assert!(matches!(app.phases()[0], Phase::Doubtful(_)));
    assert_eq!(app.phases()[1], Phase::Waiting);
    assert_eq!(
        app.progress("claude:0"),
        Progress::Doubtful,
        "그래프에서도 완료로 보이지 않는다"
    );
    app.keys("cmd-y");
    assert!(
        matches!(app.phases()[0], Phase::Doubtful(_)),
        "그 단계를 고르기 전에는 받아들이지 않는다"
    );
    app.keys("down cmd-y");
    assert_eq!(app.phases()[..2], [Phase::Accepted, Phase::Running]);
    assert_ne!(app.progress("claude:0"), Progress::Passed);
}

#[gpui::test]
async fn hard_work_is_reviewed_by_another_subscription(cx: &mut TestAppContext) {
    let repo = Repo::new("review");
    let mut app = App::open(cx).await;
    let asked: Arc<Mutex<Vec<(Provider, String)>>> = Arc::default();
    let log = asked.clone();
    let choice = |provider: Provider, model: &str| Choice {
        provider,
        model: model.into(),
        name: model.into(),
        efforts: vec!["medium".into(), "high".into()],
    };
    app.view.update(&mut app.cx, |view, cx| {
        view.set_models(
            vec![
                choice(Provider::Claude, "opus"),
                choice(Provider::Codex, "gpt-6.2-sol"),
                choice(Provider::Codex, "gpt-6.3-astra"),
            ],
            cx,
        );
        view.replace_review(Arc::new(move |by, _, prompt, _| {
            log.lock().unwrap().push((by.provider, prompt.into()));
            Ok(Verdict::default())
        }));
    });
    let mut first = piece("가", &[], "a");
    first.duty = Some(Duty::T2Judge);
    app.run_in(&repo, vec![first, piece("나", &[1], "b")]);
    let maker = app.log.lock().unwrap().specs[0].provider;
    app.work_and_answer(0, "a.txt");
    assert_eq!(
        app.phases()[0],
        Phase::Unchecked,
        "명령이 없으면 통과가 아니다"
    );
    let asked = asked.lock().unwrap();
    let review = app
        .view
        .read_with(&app.cx, |v, _| v.run_now().unwrap().parts[0].review.clone());
    assert_eq!(asked.len(), 1, "{review:?}");
    assert_ne!(asked[0].0, maker, "만든 쪽과 다른 구독이다");
    assert!(asked[0].1.contains("a.txt") && !asked[0].1.contains("모두 완료했습니다"));
}

#[gpui::test]
async fn proofs_are_listed_and_erased_from_the_app(cx: &mut TestAppContext) {
    let repo = Repo::new("proofs");
    let mut app = App::open(cx).await;
    app.keys("cmd-j");
    assert!(app.warning().contains("기록이 없음"));
    app.load_runs(&repo);
    let session = app.begin("고치기", "claude:a");
    app.event(session, Update::Idle);
    app.log.lock().unwrap().code = 2;
    app.keys("cmd-t");
    app.text("make test");
    app.keys("enter");
    app.keys("cmd-j");
    assert_eq!(app.purpose(), Purpose::Proofs);
    let proofs = app.view.read_with(&app.cx, |v, _| v.proofs().to_vec());
    assert_eq!(proofs.len(), 1);
    assert!(!proofs[0].ok && proofs[0].detail.contains("종료 코드 2"));
    app.keys("cmd-backspace");
    app.keys("enter");
    assert!(app.warning().contains("삭제"), "낱말을 적어야 지운다");
    app.text("삭제");
    app.keys("enter");
    app.keys("cmd-j");
    assert!(app.warning().contains("기록이 없음"));
}

#[gpui::test]
async fn a_quiet_session_is_pointed_out(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    // 불빛이 밝기를 바꿀 때마다 깨면 한 시간을 돌리는 데 오래 걸린다.
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    let session = app.begin("오래 걸리는 일", "claude:a");
    let label = |app: &mut App| {
        app.see(Vec::new());
        app.view.read_with(&app.cx, |v, _| {
            v.progress_label(v.node("claude:a").unwrap())
        })
    };
    app.wait(14 * 60 * 1000);
    assert_eq!(label(&mut app), "작업 중");
    app.wait(2 * 60 * 1000);
    assert_eq!(label(&mut app), "16분째 조용함");
    app.event(session, Update::Tool("cargo test".into()));
    assert_eq!(label(&mut app), "작업 중");
    app.event(session, Update::Idle);
    app.wait(60 * 60 * 1000);
    app.keys("escape");
    app.event(session, Update::Working);
    assert_eq!(label(&mut app), "작업 중", "새 일을 받은 때부터 센다");
}

#[gpui::test]
async fn another_model_answering_is_noticed(cx: &mut TestAppContext) {
    let repo = Repo::new("model");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[1], "b")]);
    app.event(0, Update::Model("claude-old-1".into()));
    let other = app.view.read_with(&app.cx, |v, _| {
        v.run_now().unwrap().parts[0].answered_by.clone()
    });
    assert_eq!(other.as_deref(), Some("claude-old-1"));
}

#[gpui::test]
async fn broken_settings_file_is_kept(cx: &mut TestAppContext) {
    let folder = std::env::temp_dir().join(format!("jihwi-settings-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("settings.json");
    let mut app = App::open(cx).await;
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap();
    for (broken, kept) in [
        ("{ 처음", "settings.broken.json"),
        ("{ 다음", "settings.broken-2.json"),
    ] {
        std::fs::write(&file, broken).unwrap();
        app.view
            .update(&mut app.cx, |v, _| v.load_settings(file.clone()));
        assert!(app.warning().contains("기본값"));
        assert_eq!(read("settings.json"), broken, "바꾸기 전에는 그대로다");
        app.keys("cmd-, down down down down down down down right");
        assert_eq!(read(kept), broken);
        assert!(app.warning().contains(kept), "{}", app.warning());
        assert!(read("settings.json").contains("full_percent"));
        app.keys("right escape");
    }
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[gpui::test]
async fn message_waiting_for_a_memo_is_not_lost_silently(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let old = app.begin("작업", "claude:old");
    app.event(old, usage(85));
    app.event(old, Update::Idle);
    app.text("다음 일");
    app.keys("enter");
    app.event(old, Update::Exited(None));
    assert!(app.warning().contains("넘기지 못함"), "{}", app.warning());
    let chat = app.chat();
    assert!(chat.contains(&Line::You("다음 일".into())));
    assert!(matches!(chat.last(), Some(Line::Error(e)) if e.contains("넘기지 못함")));
}

#[gpui::test]
async fn text_of_new_work_survives_the_folder_screen(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.keys("cmd-n");
    app.text("긴 할 일");
    app.keys("enter cmd-k");
    assert_eq!(app.purpose(), Purpose::Folder, "⌘K로 잃지 않는다");
    app.text("없는폴더");
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Folder, "찾던 글만 지운다");
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Compose);
    app.text(" 더");
    app.keys("enter enter");
    assert_eq!(app.log.lock().unwrap().specs[0].prompt, "긴 할 일 더");
}

#[gpui::test]
async fn forbidden_model_is_only_chosen_by_a_person(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.view.update(&mut app.cx, |view, cx| {
        let models = ["opus", "sonnet"].map(|model| Choice {
            provider: Provider::Claude,
            model: model.into(),
            name: model.into(),
            efforts: vec!["medium".into()],
        });
        view.set_models(models.into(), cx);
    });
    app.keys("cmd-n");
    app.text("보안 취약점 찾기");
    app.keys("enter enter");
    assert!(app.log.lock().unwrap().specs.is_empty(), "제외한 모델이다");
    assert!(app.warning().contains("직접 고르세요"), "{}", app.warning());
    app.keys("right enter");
    assert_eq!(app.log.lock().unwrap().specs.len(), 1);
}

#[gpui::test]
async fn short_turn_between_two_looks_is_checked_again(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let look = |app: &mut App, answer: &str| {
        let vital = Vital {
            answer: Some(answer.into()),
            ..Vital::default()
        };
        app.view.update(&mut app.cx, |v, _| {
            v.vitals = [("claude:out".to_owned(), vital)].into();
        });
        app.see(vec![idle("claude:out", 5)]);
    };
    look(&mut app, "u1");
    app.keys("cmd-t");
    app.text("make check");
    app.keys("enter");
    look(&mut app, "u1");
    assert_eq!(app.progress("claude:out"), Progress::Passed);
    assert_eq!(
        app.log.lock().unwrap().checks.len(),
        1,
        "그대로면 다시 안 한다"
    );
    app.log.lock().unwrap().code = 1;
    look(&mut app, "u2");
    assert_eq!(app.log.lock().unwrap().checks.len(), 2);
    assert_eq!(app.progress("claude:out"), Progress::Failed);
}

impl App {
    /// 앞의 작업을 그대로 두고 하나 더 시작한다.
    fn run_another(&mut self, pieces: Vec<Piece>) {
        self.keys("escape escape");
        assert_eq!(self.purpose(), Purpose::Find);
        self.split(pieces);
        self.keys("enter");
    }

    /// 보고 있는 작업을 합친다. 바뀐 양을 읽은 뒤에 확인창이 뜨므로 키를 나눠 누른다.
    fn merge(&mut self) {
        self.keys("enter");
        assert_eq!(self.purpose(), Purpose::Confirm);
        self.keys("enter");
        self.wait(200);
    }

    /// 작업마다 단계의 상태. 먼저 시작한 작업부터
    fn all_phases(&self) -> Vec<Vec<Phase>> {
        self.view.read_with(&self.cx, |v, _| {
            v.all_runs()
                .map(|r| r.parts.iter().map(|p| p.phase.clone()).collect())
                .collect()
        })
    }

    /// 설정 화면에서 동시 세션 상한을 바꾼다.
    fn turn_sessions(&mut self, keys: &str) {
        self.keys("cmd-, down down down down down down down down down down");
        self.keys(keys);
        self.keys("escape");
    }
}

#[gpui::test]
async fn runs_in_one_repo_do_not_touch_each_other(cx: &mut TestAppContext) {
    let repo = Repo::new("two");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[1], "b")]);
    app.run_another(vec![piece("다", &[], "c"), piece("라", &[1], "d")]);
    assert!(app.warning().contains("같은 저장소"), "{}", app.warning());
    assert_eq!(app.started(), 2);
    app.calls();

    // 자리 번호는 같지만 답은 자기 작업에만 간다.
    app.work_and_answer(1, "c.txt");
    assert_eq!(app.all_phases()[0], [Phase::Running, Phase::Waiting]);
    assert_eq!(app.all_phases()[1], [Phase::Unchecked, Phase::Running]);

    // 지금 보는 두 번째 작업만 멈춘다.
    app.keys("cmd-.");
    assert_eq!(app.calls(), ["1 close", "2 close"]);
    assert_eq!(app.all_phases()[0][0], Phase::Running);
    assert_eq!(app.all_phases()[1][1], Phase::Stopped);
    app.keys("enter");
    app.work_and_answer(3, "d.txt");
    app.work_and_answer(0, "a.txt");
    app.work_and_answer(4, "b.txt");
    assert!(app.all_phases().iter().flatten().all(Phase::done));

    // 목록에서 하나씩 골라 차례로 합친다.
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Runs, "여럿이면 목록으로 돌아간다");
    app.keys("up enter");
    app.merge();
    assert!(repo.top().join("a.txt").exists() && !repo.top().join("c.txt").exists());
    assert_eq!(app.all_phases().len(), 1);
    app.keys("cmd-p");
    assert_eq!(app.purpose(), Purpose::Run, "하나면 바로 연다");
    app.merge();
    for file in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        assert!(repo.top().join(file).exists(), "{file}");
    }
    assert!(app.all_phases().is_empty());
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 1);
}

#[gpui::test]
async fn a_conflicting_run_waits_without_touching_the_folder(cx: &mut TestAppContext) {
    let repo = Repo::new("clash");
    let mut app = App::open(cx).await;
    let write = |app: &mut App, session: usize, text: &str| {
        let cwd = app.log.lock().unwrap().specs[session].cwd.clone();
        std::fs::write(cwd.join("mine.txt"), text).unwrap();
        app.answer(session);
    };
    let two = || vec![piece("가", &[], "mine.txt"), piece("나", &[1], "mine.txt")];
    app.run_in(&repo, two());
    app.run_another(two());
    write(&mut app, 0, "첫째");
    app.answer(2);
    write(&mut app, 1, "둘째");
    app.answer(3);
    app.keys("escape up enter");
    app.merge();
    app.keys("cmd-p");
    app.merge();
    assert!(app.warning().contains("충돌"), "{}", app.warning());
    let text = std::fs::read_to_string(repo.top().join("mine.txt")).unwrap();
    assert_eq!(text, "첫째");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    assert_eq!(app.all_phases().len(), 1, "버리거나 고칠 수 있게 남는다");

    // 앱을 껐다 켜도 충돌한 상태에서 이어 한다.
    app.view.update(&mut app.cx, |v, _| v.close_all());
    app.load_runs(&repo);
    app.keys("escape escape cmd-p");
    let before = app.started();
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Confirm);
    assert_eq!(app.started(), before, "묻기 전에는 시작하지 않는다");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Run);
    assert_eq!(app.started(), before + 1);
    let spec = app.log.lock().unwrap().specs[before].clone();
    assert!(spec.prompt.contains("git merge") && spec.prompt.contains("mine.txt"));
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p.join("mine.txt")).unwrap();
    assert_eq!(
        read(spec.cwd.clone()),
        "첫째",
        "사용자의 최신 커밋에서 시작한다"
    );
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command
            .arg("-C")
            .arg(&spec.cwd)
            .args(args)
            .output()
            .unwrap()
    };
    let commit = spec.prompt.split("커밋하세요: ").nth(1).unwrap();
    let commit = commit.lines().next().unwrap();
    assert!(!git(&["merge", commit]).status.success());
    std::fs::write(spec.cwd.join("mine.txt"), "첫째와 둘째").unwrap();
    git(&["add", "-A"]);
    app.answer(before);
    assert!(app.all_phases()[0].iter().all(Phase::done));
    assert_eq!(read(repo.top()), "첫째", "다시 묻기 전에는 합치지 않는다");
    app.keys("up up up up");
    app.merge();
    assert_eq!(read(repo.top()), "첫째와 둘째");
    assert!(app.all_phases().is_empty());
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 1);
}

#[gpui::test]
async fn a_conflict_the_person_undid_is_merged_without_a_session(cx: &mut TestAppContext) {
    let repo = Repo::new("undone");
    let mut app = App::open(cx).await;
    let two = vec![piece("가", &[], "mine.txt"), piece("나", &[1], "mine.txt")];
    app.run_in(&repo, two);
    app.work_and_answer(0, "mine.txt");
    app.answer(1);
    std::fs::write(repo.top().join("mine.txt"), "사람").unwrap();
    repo.git(&["commit", "-qam", "사람"]);
    app.merge();
    assert!(app.warning().contains("충돌"), "{}", app.warning());
    repo.git(&["revert", "--no-edit", "HEAD"]);
    app.merge();
    assert_eq!(app.warning(), "작업을 끝맺음");
    assert_eq!(app.started(), 2, "새 세션을 쓰지 않는다");
}

#[gpui::test]
async fn sessions_are_limited_across_runs(cx: &mut TestAppContext) {
    let repo = Repo::new("limit");
    let mut app = App::open(cx).await;
    app.turn_sessions("left left left");
    let limit = app.view.read_with(&app.cx, |v, _| v.settings().sessions);
    assert_eq!(limit, 3);
    let two = || vec![piece("가", &[], "a"), piece("나", &[], "b")];
    app.run_in(&repo, two());
    app.run_another(two());
    assert_eq!(app.started(), 3);
    assert_eq!(app.all_phases()[1][..2], [Phase::Running, Phase::Waiting]);

    app.answer(0);
    assert_eq!(app.started(), 4, "자리가 나면 기다리던 작업이 이어 간다");
    app.answer(1);
    assert_eq!(
        app.all_phases()[0][2],
        Phase::Running,
        "먼저 시작한 작업이 먼저"
    );
    assert_eq!(app.started(), 5);

    app.run_another(two());
    assert_eq!(app.started(), 5);
    app.keys("escape escape");
    app.turn_sessions("right");
    assert_eq!(app.started(), 6, "상한을 늘리면 바로 시작한다");
    app.keys("cmd-p up up up enter cmd-.");
    assert_eq!(app.started(), 7, "멈춘 작업의 자리를 다른 작업이 쓴다");
}

#[gpui::test]
async fn every_run_waits_for_a_person_after_a_restart(cx: &mut TestAppContext) {
    let repo = Repo::new("restarts");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[1], "b")]);
    app.run_another(vec![piece("다", &[], "c"), piece("라", &[1], "d")]);
    app.view.update(&mut app.cx, |v, _| v.close_all());
    app.load_runs(&repo);
    assert!(app.warning().contains("2개"), "{}", app.warning());
    assert!(app.all_phases().iter().all(|r| r[0] == Phase::Stopped));
    app.keys("escape escape cmd-p");
    assert_eq!(app.purpose(), Purpose::Runs);
    app.keys("down enter enter");
    assert_eq!(app.started(), 3, "고른 작업만 이어 한다");
    assert_eq!(app.all_phases()[0][0], Phase::Stopped);
}

#[gpui::test]
async fn a_folder_without_git_takes_one_run_at_a_time(cx: &mut TestAppContext) {
    let folder = std::env::temp_dir().join(format!("jihwi-plain-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("안쪽")).unwrap();
    let place = |cwd: std::path::PathBuf| vec![outside(&cwd, "idle")];
    let mut app = App::open(cx).await;
    app.see(place(folder.clone()));
    app.split(vec![piece("가", &[], "a"), piece("나", &[1], "b")]);
    app.keys("enter");
    assert_eq!(app.all_phases().len(), 1);
    app.see(place(folder.join("안쪽")));
    app.run_another(vec![piece("다", &[], "c"), piece("라", &[1], "d")]);
    assert!(app.warning().contains("한 작업씩만"), "{}", app.warning());
    assert_eq!(app.all_phases().len(), 1);
    assert_eq!(app.purpose(), Purpose::Plan, "계획을 잃지 않는다");
    std::fs::remove_dir_all(&folder).unwrap();
}

#[gpui::test]
async fn cleanup_protects_sessions_in_an_open_run(cx: &mut TestAppContext) {
    let repo = Repo::new("clean-run");
    let mut app = App::open(cx).await;
    let mut first = piece("가", &[], "a");
    first.check = "true".into();
    app.run_in(&repo, vec![first, piece("나", &[1], "b")]);
    app.work_and_answer(0, "a.txt");
    assert_eq!(app.phases()[0], Phase::Passed);
    assert_eq!(app.phases()[1], Phase::Running);
    // 외부 쉬는 세션이 있어도 끝맺지 않은 작업의 Passed 세션은 정리하지 않는다.
    app.see(vec![idle("claude:rest", 1)]);
    app.keys("escape cmd-shift-e");
    app.keys("enter");
    assert!(app.jobs().is_empty());
    assert!(
        !app.calls().iter().any(|c| c.starts_with("0 close")),
        "열린 작업의 Passed 세션을 끝내면 안 된다"
    );
    app.keys("tab enter");
    assert_eq!(app.jobs().len(), 1);
    assert_eq!(
        app.jobs()[0],
        Job::End {
            address: "claude:rest".into(),
            pid: Some(1)
        }
    );
    assert!(
        !app.calls().iter().any(|c| c.starts_with("0 close")),
        "쉬는 세션 범위로 넓혀도 열린 작업 소속 세션은 지킨다"
    );
}

#[gpui::test]
async fn cleanup_protects_relays_asks_active_states_and_failed_parents(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let link = |from: &str, to: &str, kind: LinkKind| Fact::Link {
        id: format!("{from}->{to}"),
        from: from.into(),
        to: to.into(),
        kind,
        certainty: Certainty::Confirmed,
        evidence: String::new(),
        at: None,
    };
    let with_state = |address: &str, pid: u32, state: &str| {
        let mut fact = external(address, pid);
        if let Fact::Node { state: s, .. } = &mut fact {
            *s = state.into();
        }
        fact
    };
    let facts = vec![
        idle("claude:done", 1),
        external("codex:up", 2),
        idle("claude:down", 3),
        link("codex:up", "claude:down", LinkKind::Relays),
        idle("claude:asker", 4),
        idle("codex:helper", 5),
        link("claude:asker", "codex:helper", LinkKind::Asks),
        idle("claude:active_parent", 6),
        with_state("codex:active_child", 7, "running"),
        link(
            "claude:active_parent",
            "codex:active_child",
            LinkKind::Spawned,
        ),
        idle("claude:cancel_parent", 8),
        with_state("agy:canceling_child", 9, "canceling"),
        link(
            "claude:cancel_parent",
            "agy:canceling_child",
            LinkKind::Spawned,
        ),
        idle("claude:failed_parent", 10),
    ];
    app.see(facts.clone());
    // 완료 확인에 실패한 자식 세션을 부모에 연결한다.
    let child = app.begin("실패 자식", "claude:failed_child");
    app.event(child, Update::Idle);
    app.log.lock().unwrap().code = 1;
    app.keys("cmd-t");
    app.text("false");
    app.keys("enter");
    assert_eq!(app.progress("claude:failed_child"), Progress::Failed);
    let mut facts = facts;
    facts.push(link(
        "claude:failed_parent",
        "claude:failed_child",
        LinkKind::Spawned,
    ));
    app.see(facts);
    app.keys("escape cmd-shift-e tab enter");
    assert_eq!(
        app.jobs(),
        [Job::End {
            address: "claude:done".into(),
            pid: Some(1)
        }]
    );
}

#[gpui::test]
async fn cleanup_does_not_hide_in_app_session_that_became_idle_during_confirm(
    cx: &mut TestAppContext,
) {
    let mut app = App::open(cx).await;
    app.see(vec![
        in_app("codex:desk", "idle"),
        in_app("codex:late", "busy"),
    ]);
    app.keys("cmd-shift-e tab");
    assert_eq!(app.purpose(), Purpose::Confirm);
    // 확인창이 열린 사이 새로 idle이 된 다른 앱 세션은 숨기지 않는다.
    app.see(vec![
        in_app("codex:desk", "idle"),
        in_app("codex:late", "idle"),
    ]);
    app.keys("enter");
    assert_eq!(app.hidden(), ["codex:desk"]);
}

#[gpui::test]
async fn cmd_k_keeps_text_being_typed(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    // 새 작업 입력 중
    app.keys("cmd-n");
    app.text("중요한 작업");
    app.keys("cmd-k");
    assert_eq!(app.purpose(), Purpose::Compose);
    assert!(!app.view.read_with(&app.cx, |v, _| v.palette_open()));
    app.keys("enter enter");
    assert_eq!(app.log.lock().unwrap().specs[0].prompt, "중요한 작업");

    // 찾기 입력줄에 새 작업 글을 적는 중
    app.keys("escape escape");
    app.text("매칭없는새작업");
    app.keys("cmd-k");
    assert_eq!(app.purpose(), Purpose::Find);
    assert!(!app.view.read_with(&app.cx, |v, _| v.palette_open()));
    app.keys("escape");

    // 세션 상세에서 메시지 입력 중
    let session = app.begin("대화", "claude:chat");
    app.event(session, Update::Idle);
    app.text("이어 할 지시");
    app.keys("cmd-k");
    assert_eq!(app.purpose(), Purpose::Instruct);
    app.keys("enter");
    assert!(app.calls().iter().any(|c| c.contains("send 이어 할 지시")));

    // 완료 명령 입력 중
    app.keys("cmd-t");
    app.text("cargo test");
    app.keys("cmd-k");
    assert_eq!(app.purpose(), Purpose::Check);
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Instruct);

    // 입력줄이 비어 있으면 상세 화면에서도 ⌘K가 열린다.
    app.keys("cmd-k");
    assert!(app.view.read_with(&app.cx, |v, _| v.palette_open()));
}

#[gpui::test]
async fn messages_queued_before_ready_stay_in_order(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.keys("cmd-n");
    app.text("가");
    app.keys("enter enter");
    app.text("첫째");
    app.keys("enter");
    app.text("둘째");
    app.keys("enter");
    assert!(app.calls().is_empty(), "준비 전에는 보내지 않는다");
    app.event(0, Update::Working);
    assert_eq!(app.calls(), ["0 send 첫째", "0 send 둘째"]);
}

#[gpui::test]
async fn queued_messages_warn_when_session_fails_to_start(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.keys("cmd-n");
    app.text("가");
    app.keys("enter enter");
    app.text("첫째");
    app.keys("enter");
    app.event(0, Update::Broken("시작 실패".into()));
    assert!(app.calls().is_empty(), "끝난 프로세스에 보내지 않는다");
    assert!(app.warning().contains("전달하지 못함"), "{}", app.warning());
    let chat = app.chat();
    assert!(chat.contains(&Line::You("첫째".into())));
    assert!(
        chat.iter()
            .any(|l| matches!(l, Line::Error(e) if e.contains("전달하지 못함")))
    );
}

#[gpui::test]
async fn conflict_resolution_answer_is_shown_before_merging(cx: &mut TestAppContext) {
    let repo = Repo::new("clash-note");
    let mut app = App::open(cx).await;
    let write = |app: &mut App, session: usize, text: &str| {
        let cwd = app.log.lock().unwrap().specs[session].cwd.clone();
        std::fs::write(cwd.join("mine.txt"), text).unwrap();
        app.answer(session);
    };
    let two = || vec![piece("가", &[], "mine.txt"), piece("나", &[1], "mine.txt")];
    app.run_in(&repo, two());
    app.run_another(two());
    write(&mut app, 0, "첫째");
    app.answer(2);
    write(&mut app, 1, "둘째");
    app.answer(3);
    app.keys("escape up enter");
    app.merge();
    app.keys("cmd-p");
    app.merge();
    let before = app.started();
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Confirm);
    app.keys("enter");
    let spec = app.log.lock().unwrap().specs[before].clone();
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command
            .arg("-C")
            .arg(&spec.cwd)
            .args(args)
            .output()
            .unwrap()
    };
    let commit = spec.prompt.split("커밋하세요: ").nth(1).unwrap();
    let commit = commit.lines().next().unwrap();
    assert!(!git(&["merge", commit]).status.success());
    std::fs::write(spec.cwd.join("mine.txt"), "첫째와 둘째").unwrap();
    git(&["add", "-A"]);
    app.event(
        before,
        Update::Started {
            address: format!("claude:{before}"),
            model: None,
        },
    );
    app.event(before, Update::Working);
    app.event(
        before,
        Update::Text("양쪽을 살리고 중복 줄만 정리했습니다.".into()),
    );
    app.event(before, Update::Idle);
    assert!(app.all_phases()[0].iter().all(Phase::done));
    app.keys("up up up up");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Confirm);
    let note = app
        .view
        .read_with(&app.cx, |v, _| v.confirm_note().map(str::to_owned))
        .unwrap_or_default();
    assert!(
        note.contains("양쪽을 살리고 중복 줄만 정리했습니다."),
        "{note}"
    );
    assert!(
        note.contains("변경 파일:") && note.contains("mine.txt"),
        "{note}"
    );
    app.keys("enter");
    app.wait(200);
    assert_eq!(app.warning(), "작업을 끝맺음");
}

#[gpui::test]
async fn check_command_can_be_edited_by_a_person_during_a_run(cx: &mut TestAppContext) {
    let repo = Repo::new("edit-check");
    let mut app = App::open(cx).await;
    app.log.lock().unwrap().code = 1;
    let mut first = piece("가", &[], "a");
    first.check = "old-check".into();
    app.run_in(&repo, vec![first, piece("나", &[1], "b")]);

    // 진행 중(Running) 단계의 완료 명령은 바꿀 수 없다.
    app.keys("down cmd-t");
    assert_eq!(app.purpose(), Purpose::Run);
    assert!(app.warning().contains("바꿀 수 없음"), "{}", app.warning());

    // 세 번 실패한 뒤 사람이 완료 명령을 고친다.
    for _ in 0..3 {
        let last = app.started() - 1;
        app.answer(last);
    }
    assert!(matches!(app.phases()[0], Phase::Failed(_)));

    // 편집 중 ⌘K가 글을 지우지 않고, Esc 한 번으로 취소된다.
    app.keys("cmd-t");
    assert_eq!(app.purpose(), Purpose::EditCheck);
    app.text(" 임시");
    app.keys("cmd-k");
    assert_eq!(app.purpose(), Purpose::EditCheck);
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Run);
    let check = app.view.read_with(&app.cx, |v, _| {
        v.run_now().unwrap().plan.steps[0].check.clone()
    });
    assert_eq!(check.as_deref(), Some("old-check"));

    // 새 명령으로 고치고 다시 맡겨 통과시킨다.
    app.keys("cmd-t cmd-a backspace");
    app.text("new-check");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Run);
    let check = app.view.read_with(&app.cx, |v, _| {
        v.run_now().unwrap().plan.steps[0].check.clone()
    });
    assert_eq!(check.as_deref(), Some("new-check"));
    app.log.lock().unwrap().code = 0;
    app.keys("tab");
    let last = app.started() - 1;
    app.answer(last);
    assert_eq!(app.phases()[0], Phase::Passed);
    assert_eq!(
        app.log.lock().unwrap().checks.last().map(String::as_str),
        Some("new-check")
    );

    // 완료(Passed) 단계의 완료 명령은 바꿀 수 없다.
    app.keys("cmd-t");
    assert_eq!(app.purpose(), Purpose::Run);
    assert!(app.warning().contains("바꿀 수 없음"), "{}", app.warning());

    // 확인 기록에 변경 사실이 남는다.
    app.keys("cmd-j");
    assert_eq!(app.purpose(), Purpose::Proofs);
    let proofs = app.view.read_with(&app.cx, |v, _| v.proofs().to_vec());
    assert!(proofs.iter().any(|p| p.kind == "완료 명령 변경"));
}

#[gpui::test]
async fn system_and_session_metrics_update_cleanly(cx: &mut TestAppContext) {
    use jihwi_core::metrics::{HostMetrics, ProcMetrics, SystemSnapshot};
    use std::collections::HashMap;

    let mut app = App::open(cx).await;
    app.see(vec![external("claude:metric", 42)]);
    let pids = app.view.read_with(&app.cx, |v, _| v.known_pids());
    assert_eq!(pids.get(&42).map(String::as_str), Some("claude:metric"));

    let snapshot = SystemSnapshot {
        host: HostMetrics {
            cpu_percent: 37.2,
            used_memory: 16 * 1024 * 1024 * 1024,
            total_memory: 32 * 1024 * 1024 * 1024,
            process_count: 321,
        },
        sessions: HashMap::from([(
            "claude:metric".to_owned(),
            ProcMetrics {
                cpu_percent: 18.4,
                memory_bytes: 512 * 1024 * 1024,
                process_count: 2,
                start_time: 1_798_550_000,
                run_time: 180,
            },
        )]),
        processes: Vec::new(),
    };
    app.view.update(&mut app.cx, |v, cx| {
        v.set_metrics(snapshot.clone(), cx);
    });
    app.cx.run_until_parked();
    let stored = app.view.read_with(&app.cx, |v, _| v.metrics.clone());
    assert_eq!(stored, snapshot);
}

#[gpui::test]
async fn process_list_opens_sorts_filters_and_jumps_to_session(cx: &mut TestAppContext) {
    use jihwi_core::metrics::{HostMetrics, ProcessEntry, SystemSnapshot};
    use std::collections::HashMap;

    let mut app = App::open(cx).await;
    app.see(vec![
        external("claude:first", 10),
        external("codex:second", 20),
    ]);
    let snapshot = SystemSnapshot {
        host: HostMetrics {
            cpu_percent: 45.0,
            used_memory: 16 * 1024 * 1024 * 1024,
            total_memory: 32 * 1024 * 1024 * 1024,
            process_count: 3,
        },
        sessions: HashMap::new(),
        processes: vec![
            ProcessEntry {
                pid: 100,
                name: "WindowServer".into(),
                cpu_percent: 90.0,
                memory_bytes: 200 * 1024 * 1024,
                start_time: 1_798_500_000,
                run_time: 5000,
                session: None,
            },
            ProcessEntry {
                pid: 20,
                name: "codex".into(),
                cpu_percent: 15.0,
                memory_bytes: 1200 * 1024 * 1024,
                start_time: 1_798_550_000,
                run_time: 600,
                session: Some("codex:second".into()),
            },
            ProcessEntry {
                pid: 10,
                name: "claude".into(),
                cpu_percent: 5.0,
                memory_bytes: 400 * 1024 * 1024,
                start_time: 1_798_552_000,
                run_time: 300,
                session: Some("claude:first".into()),
            },
        ],
    };
    app.view.update(&mut app.cx, |v, cx| {
        v.set_metrics(snapshot.clone(), cx);
    });
    app.cx.run_until_parked();

    app.keys("cmd-u");
    assert_eq!(app.purpose(), Purpose::Processes);

    // tab으로 메모리 순 정렬로 바꾸면 가장 메모리가 큰 codex 세션이 첫 줄로 온다.
    app.keys("tab");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Find);
    assert_eq!(
        app.view
            .read_with(&app.cx, |v, _| v.selected().map(str::to_owned)),
        Some("codex:second".into())
    );
    assert!(
        app.view
            .read_with(&app.cx, |v, _| v.metrics.processes.is_empty()),
        "jump-to-session should release the process list"
    );

    // 다시 열고 이름으로 필터링한 뒤 esc로 닫으면 메모리도 비워진다.
    app.view.update(&mut app.cx, |v, cx| {
        v.set_metrics(snapshot, cx);
    });
    app.cx.run_until_parked();
    app.keys("cmd-u");
    assert_eq!(app.purpose(), Purpose::Processes);
    app.text("claude");
    app.keys("enter");
    assert_eq!(
        app.view
            .read_with(&app.cx, |v, _| v.selected().map(str::to_owned)),
        Some("claude:first".into())
    );

    app.keys("cmd-u");
    assert!(app.view.read_with(&app.cx, |v, _| v.processes_open()));
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Find);
    assert!(
        app.view
            .read_with(&app.cx, |v, _| v.metrics.processes.is_empty())
    );
}

#[gpui::test]
async fn supervisor_bot_mentions_and_routes_to_session(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let id = app.begin("테스트 세션", "claude:target");
    app.event(id, Update::Idle);

    app.keys("cmd-b");
    assert_eq!(app.purpose(), Purpose::Bot);

    app.text("@");
    app.keys("tab");
    let inserted = app.view.read_with(&app.cx, |v, cx| v.input_text(cx));
    assert!(
        inserted.starts_with('@') && inserted.ends_with(' '),
        "{inserted}"
    );

    app.text("hello");
    app.keys("enter");
    assert_eq!(app.calls(), ["0 send hello"]);

    // 선택적으로 붙인 @end도 제거하고 전달한다.
    let tag = inserted.trim().to_owned();
    app.text(&format!("{tag} second @end"));
    app.keys("enter");
    assert_eq!(app.calls(), ["0 send second"]);

    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Find);
}

#[gpui::test]
async fn folder_check_command_is_remembered(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let first = app.begin("첫 세션", "claude:check1");
    app.event(first, Update::Idle);
    app.keys("cmd-t");
    app.text("pnpm test");
    app.keys("enter");

    let saved = app.view.read_with(&app.cx, |v, _| {
        v.settings()
            .folder_checks
            .values()
            .cloned()
            .collect::<Vec<_>>()
    });
    assert_eq!(saved, vec!["pnpm test".to_owned()]);

    // 같은 폴더의 새 세션에서 ⌘T를 열면 기억해 둔 명령이 미리 채워진다.
    let second = app.begin("둘째 세션", "claude:check2");
    app.event(second, Update::Idle);
    app.keys("cmd-t");
    let prefilled = app.view.read_with(&app.cx, |v, cx| v.input_text(cx));
    assert_eq!(prefilled, "pnpm test");
}

#[gpui::test]
async fn dismissed_plan_is_restored_with_cmd_p(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.split(vec![piece("가", &[], "a")]);
    assert_eq!(app.purpose(), Purpose::Plan);

    // esc로 닫아도 계획 초안이 남고 ⌘P로 다시 열린다 (새로 나누기 호출 없음).
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Folder);
    app.keys("cmd-p");
    assert_eq!(app.purpose(), Purpose::Plan);
    assert!(app.view.read_with(&app.cx, |v, _| v.plan().is_some()));
}

#[gpui::test]
async fn draft_model_search_filters_and_selects_model(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.keys("cmd-n");
    app.text("로그인 화면 개선");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Folder);

    app.keys("cmd-m");
    assert_eq!(app.purpose(), Purpose::Folder);
    app.text("haiku");
    app.keys("enter enter");

    let spec = &app.log.lock().unwrap().specs[0];
    assert_eq!(spec.prompt, "로그인 화면 개선");
    assert_eq!(spec.model.as_deref(), Some("haiku"));
}

#[gpui::test]
async fn draft_creates_new_folder_from_typed_path(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let base = std::env::temp_dir().join(format!("jihwi-new-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let target = base.join("fresh-project");

    app.keys("cmd-n");
    app.text("새 프로젝트 초기화");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Folder);

    app.text(&target.display().to_string());
    // 첫 번째 Enter는 없는 경로를 새로 생성하고 Draft 목록에 등록한다.
    app.keys("enter");
    assert!(target.is_dir(), "입력한 경로에 새 폴더가 생성되어야 한다");
    assert_eq!(app.purpose(), Purpose::Folder);
    let recent = app
        .view
        .read_with(&app.cx, |v, _| v.settings().recent_folders.clone());
    assert_eq!(recent.first(), Some(&target.display().to_string()));

    // 두 번째 Enter로 방금 만든 폴더에서 작업을 시작한다.
    app.keys("enter");
    assert_eq!(app.log.lock().unwrap().specs[0].cwd, target);
    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
async fn draft_remote_branch_creates_session_worktree(cx: &mut TestAppContext) {
    let base = std::env::temp_dir().join(format!("jihwi-draft-wt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let bare = base.join("origin.git");
    let repo_dir = base.join("repo");
    let other_dir = base.join("other");
    let grounds = base.join("grounds");
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::create_dir_all(&repo_dir).unwrap();

    let git = |dir: &std::path::Path, args: &[&str]| {
        let status = std::process::Command::new("git")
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
    };
    git(&bare, &["init", "--bare", "-b", "main"]);
    git(&repo_dir, &["init", "-b", "main"]);
    std::fs::write(repo_dir.join("README.md"), "base\n").unwrap();
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "init"]);
    git(
        &repo_dir,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    git(&repo_dir, &["push", "-u", "origin", "main"]);

    git(
        &base,
        &["clone", bare.to_str().unwrap(), other_dir.to_str().unwrap()],
    );
    git(&other_dir, &["checkout", "-b", "feature/login"]);
    std::fs::write(other_dir.join("login.txt"), "remote branch\n").unwrap();
    git(&other_dir, &["add", "login.txt"]);
    git(&other_dir, &["commit", "-m", "login"]);
    git(&other_dir, &["push", "-u", "origin", "feature/login"]);
    git(&repo_dir, &["fetch", "--all"]);

    let mut app = App::open(cx).await;
    app.view.update(&mut app.cx, |view, cx| {
        view.load_runs(&base.join("runs.sqlite"), grounds.clone());
        view.set_facts(
            vec![Fact::Node {
                address: "codex:repo".into(),
                agent: "codex".into(),
                label: "저장소 세션".into(),
                state: "idle".into(),
                cwd: Some(repo_dir.display().to_string()),
                pid: Some(99),
                model: None,
            }],
            cx,
        );
    });
    app.cx.run_until_parked();

    app.keys("cmd-n");
    app.text("원격 브랜치 기반 로그인 작업");
    app.keys("enter");
    app.cx.run_until_parked();

    app.keys("cmd-g");
    app.text("origin/feature/login");
    app.keys("enter enter");
    app.cx.run_until_parked();

    let launched = app.log.lock().unwrap().specs[0].cwd.clone();
    assert!(
        launched.starts_with(grounds.join("sessions")),
        "세션 워크트리에서 시작해야 한다: {launched:?}"
    );
    assert_eq!(
        std::fs::read_to_string(launched.join("login.txt")).unwrap(),
        "remote branch\n"
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
async fn long_relay_uses_file_packet_and_records_in_ledger(cx: &mut TestAppContext) {
    let base = std::env::temp_dir().join(format!("jihwi-relay-pkt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut app = App::open(cx).await;
    app.view.update(&mut app.cx, |view, _| {
        view.load_runs(&base.join("runs.sqlite"), base.join("worktrees"));
    });

    app.begin("받는일", "claude:b");
    app.begin("주는일", "claude:a");
    app.keys("cmd-l");
    app.text("받는일");
    app.keys("enter");

    let long_result = "세부 분석 결과 ".repeat(200);
    app.event(1, Update::Text(long_result.clone()));
    app.event(1, Update::Idle);

    let calls = app.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("[작업 패킷 relay-"), "{}", calls[0]);
    assert!(calls[0].contains("packets/relay-"), "{}", calls[0]);
    assert!(calls[0].len() < long_result.len());

    let ledger_md = std::fs::read_to_string(base.join("ledger.md")).unwrap();
    assert!(ledger_md.contains("적용 중인 규칙"));
    assert!(ledger_md.contains("relay-"));
    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
async fn manual_switch_session_hands_over_with_three_tier_checkpoint(cx: &mut TestAppContext) {
    let base = std::env::temp_dir().join(format!("jihwi-switch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut app = App::open(cx).await;
    app.view.update(&mut app.cx, |view, _| {
        view.load_runs(&base.join("runs.sqlite"), base.join("worktrees"));
    });

    let old = app.begin("결제 API 멱등성 적용", "claude:old");
    app.event(old, Update::Text("컨트롤러 수정 완료".into()));
    app.event(old, Update::Idle);
    app.calls();

    app.keys("cmd-shift-h");
    let calls = app.calls();
    assert!(
        calls.iter().any(|c| c == "0 close"),
        "이전 세션을 닫고 새 세션으로 교체해야 한다: {calls:?}"
    );
    let spec = &app.log.lock().unwrap().specs[1];
    assert!(spec.prompt.contains("3계층 체크포인트 인계"));
    assert!(spec.prompt.contains("결제 API 멱등성 적용"));
    assert!(spec.prompt.contains("handoffs/handoff-"));
    assert!(spec.prompt.contains("컨트롤러 수정 완료"));

    let ledger_md = std::fs::read_to_string(base.join("ledger.md")).unwrap();
    assert!(ledger_md.contains("handoff-"));
    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
async fn bot_mention_long_message_is_packetized_and_logged(cx: &mut TestAppContext) {
    let base = std::env::temp_dir().join(format!("jihwi-bot-pkt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut app = App::open(cx).await;
    app.view.update(&mut app.cx, |view, _| {
        view.load_runs(&base.join("runs.sqlite"), base.join("worktrees"));
    });

    let work = app.begin("작업세션", "claude:worker");
    app.event(work, Update::Idle);
    app.calls();

    app.keys("cmd-b");
    app.text("@");
    app.keys("tab");
    let tag = app
        .view
        .read_with(&app.cx, |v, cx| v.input_text(cx))
        .trim()
        .to_owned();
    let long_instruction = "상세 작업 명세 ".repeat(200);
    app.text(&format!("{tag} {long_instruction}"));
    app.keys("enter");

    let calls = app.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("[작업 패킷 mention-"), "{}", calls[0]);
    assert!(calls[0].contains("packets/mention-"), "{}", calls[0]);

    let ledger_md = std::fs::read_to_string(base.join("ledger.md")).unwrap();
    assert!(ledger_md.contains("mention-"));
    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
async fn host_resource_pressure_throttles_and_resumes_run_sessions(cx: &mut TestAppContext) {
    use jihwi_core::metrics::{HostMetrics, SystemSnapshot};
    const GIB: u64 = 1024 * 1024 * 1024;

    let repo = Repo::new("pressure");
    let mut app = App::open(cx).await;
    // PC CPU/메모리가 포화(High) 상태이면 동시 실행 상한이 1개로 줄어든다.
    app.view.update(&mut app.cx, |v, cx| {
        v.set_metrics(
            SystemSnapshot {
                host: HostMetrics {
                    cpu_percent: 92.0,
                    used_memory: 28 * GIB,
                    total_memory: 32 * GIB,
                    process_count: 500,
                },
                ..SystemSnapshot::default()
            },
            cx,
        );
    });
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[], "b")]);
    assert_eq!(app.started(), 1, "자원 포화 시 한 세션만 시작한다");
    assert_eq!(app.all_phases()[0][..2], [Phase::Running, Phase::Waiting]);

    // 자원 압박이 Normal로 내려가면 대기 중이던 단계를 즉시 시작한다.
    app.view.update(&mut app.cx, |v, cx| {
        v.set_metrics(
            SystemSnapshot {
                host: HostMetrics {
                    cpu_percent: 25.0,
                    used_memory: 10 * GIB,
                    total_memory: 32 * GIB,
                    process_count: 300,
                },
                ..SystemSnapshot::default()
            },
            cx,
        );
    });
    app.cx.run_until_parked();
    assert_eq!(
        app.started(),
        2,
        "자원 여유 회복 후 대기 단계가 자동 재개된다"
    );
}

#[gpui::test]
async fn passed_idle_session_is_marked_as_done_card(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let first = app.begin("완료된 작업", "claude:done1");
    app.event(first, Update::Idle);
    assert!(
        !app.view
            .read_with(&app.cx, |v, _| v.is_done_card("claude:done1"))
    );

    // 완료 명령이 성공하면 완료 카드로 표시된다.
    app.keys("cmd-t");
    app.text("cargo test");
    app.keys("enter");
    app.wait(100);
    assert_eq!(app.progress("claude:done1"), Progress::Passed);
    assert!(
        app.view
            .read_with(&app.cx, |v, _| v.is_done_card("claude:done1"))
    );

    // 다시 일을 시작하면 완료 카드 표시가 해제된다.
    app.event(first, Update::Working);
    assert!(
        !app.view
            .read_with(&app.cx, |v, _| v.is_done_card("claude:done1"))
    );
}

#[gpui::test]
async fn picked_sessions_can_be_deleted_together(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let a = app.begin("첫째", "claude:pick-a");
    let b = app.begin("둘째", "claude:pick-b");
    let c = app.begin("셋째", "claude:pick-c");
    app.event(a, Update::Idle);
    app.event(b, Update::Idle);
    app.event(c, Update::Idle);

    // pick-c가 선택되어 있는 상태에서 ⌘D, pick-b로 이동해 ⌘D
    app.keys("cmd-d");
    app.keys("up");
    app.keys("cmd-d");
    let picked = app.view.read_with(&app.cx, |v, _| v.picked_count());
    assert_eq!(picked, 2);
    let selected_addr = app.selected();
    let other_picked = "claude:pick-c".to_owned();
    assert_eq!(selected_addr, "claude:pick-b");
    app.calls();

    // ⌘⌫로 선택 삭제 확인창을 열고 "삭제" 입력 후 확정
    app.keys("cmd-backspace");
    assert_eq!(app.purpose(), Purpose::Confirm);
    app.text("삭제");
    app.keys("enter");
    app.wait(200);

    let jobs = app.jobs();
    let deleted: Vec<String> = jobs
        .into_iter()
        .filter_map(|j| match j {
            Job::Delete { address } => Some(address),
            _ => None,
        })
        .collect();
    assert!(deleted.contains(&selected_addr), "{deleted:?}");
    assert!(deleted.contains(&other_picked), "{deleted:?}");
    assert!(
        !deleted.contains(&"claude:pick-a".to_owned()),
        "{deleted:?}"
    );
    assert_eq!(app.view.read_with(&app.cx, |v, _| v.picked_count()), 0);
}

#[gpui::test]
async fn chat_supports_multiline_drafts_history_and_wide_toggle(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let first = app.begin("첫 세션", "claude:chat-a");
    let second = app.begin("둘째 세션", "claude:chat-b");
    app.event(first, Update::Idle);
    app.event(second, Update::Idle);
    app.calls();

    // shift-enter 줄바꿈이 유지된 채 전송된다.
    app.text("첫째 줄");
    app.keys("shift-enter");
    app.cx.simulate_input("둘째 줄");
    app.keys("enter");
    assert_eq!(app.calls(), ["1 send 첫째 줄\n둘째 줄"]);

    // alt-up으로 방금 보낸 멀티라인 메시지를 다시 불러온다.
    app.keys("alt-up");
    let recalled = app.view.read_with(&app.cx, |v, cx| v.input_text(cx));
    assert_eq!(recalled, "첫째 줄\n둘째 줄");

    // 다른 세션으로 이동했다 돌아와도 작성 중이던 초안이 보존된다.
    app.keys("up");
    assert_eq!(app.selected(), "claude:chat-a");
    assert_eq!(app.view.read_with(&app.cx, |v, cx| v.input_text(cx)), "");
    app.keys("down");
    assert_eq!(app.selected(), "claude:chat-b");
    assert_eq!(
        app.view.read_with(&app.cx, |v, cx| v.input_text(cx)),
        "첫째 줄\n둘째 줄"
    );

    // cmd-shift-f로 채팅 넓게 보기를 토글한다.
    let before = app.view.read_with(&app.cx, |v, _| v.chat_wide());
    app.keys("cmd-shift-f");
    let after = app.view.read_with(&app.cx, |v, _| v.chat_wide());
    assert_eq!(after, !before);
}

#[gpui::test]
async fn chat_file_mention_completes_workspace_path(cx: &mut TestAppContext) {
    let base = std::env::temp_dir().join(format!("jihwi-file-mention-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("src")).unwrap();
    std::fs::write(base.join("src/auth.rs"), "pub fn login() {}\n").unwrap();

    let mut app = App::open(cx).await;
    app.keys("cmd-n");
    app.text("작업");
    app.keys("enter");
    app.text(&base.display().to_string());
    app.keys("enter");
    app.cx.run_until_parked();
    app.event(
        0,
        Update::Started {
            address: "claude:ws-live".into(),
            model: None,
        },
    );
    app.event(0, Update::Idle);

    app.text("확인해줘 @au");
    app.keys("tab");
    let completed = app.view.read_with(&app.cx, |v, cx| v.input_text(cx));
    assert_eq!(completed, "확인해줘 @src/auth.rs ");
    let _ = std::fs::remove_dir_all(&base);
}

impl App {
    /// 워크플로우를 `root`에 두고 모델 셋을 쓸 수 있게 한다.
    fn load_flows(&mut self, repo: &Repo, flows: &[(&str, &str)]) {
        self.load_runs(repo);
        let root = repo.0.join("jihwi");
        let library = Library::new(root.clone());
        for (id, text) in flows {
            let head = format!("folder = \"{}\"\nenabled = true\n", repo.top().display());
            let flow = Workflow::parse(id, &format!("{head}{text}")).unwrap();
            library.save(&flow).unwrap();
        }
        let choice = |provider, model: &str| Choice {
            provider,
            model: model.into(),
            name: model.into(),
            efforts: vec!["low".into(), "medium".into()],
        };
        let models = vec![
            choice(Provider::Claude, "opus"),
            choice(Provider::Codex, "gpt-6.2-sol"),
            choice(Provider::Agy, "gemini-4-neon"),
        ];
        self.view.update(&mut self.cx, |view, cx| {
            view.set_models(models, cx);
            view.load_flows(root, None, cx);
        });
    }

    fn library(&self, repo: &Repo) -> Library {
        Library::new(repo.0.join("jihwi"))
    }

    fn tick(&mut self, now: &str) {
        let now: jiff::Zoned = format!("{now}[Asia/Seoul]").parse().unwrap();
        self.view
            .update(&mut self.cx, |view, cx| view.flow_tick(&now, cx));
        self.cx.run_until_parked();
    }

    /// 돌고 있는 실행들의 단계 상태
    fn flow_phases(&self) -> Vec<Vec<Phase>> {
        self.view.read_with(&self.cx, |v, _| {
            let phases = |r: &Run| r.parts.iter().map(|p| p.phase.clone()).collect();
            v.all_runs().map(phases).collect()
        })
    }

    fn say(&mut self, session: usize, text: &str) {
        let address = format!("bot:{session}");
        self.event(
            session,
            Update::Started {
                address,
                model: None,
            },
        );
        self.event(session, Update::Working);
        self.event(session, Update::Text(text.into()));
        self.event(session, Update::Idle);
    }

    fn deliver(&mut self, id: &str, issue: u32) {
        let delivery = Delivery {
            workflow: "error-response".into(),
            id: Some(id.into()),
            event: "event_alert".into(),
            body: serde_json::json!({"data": {"event": {"title": "TypeError", "issue_id": issue}}}),
        };
        self.view
            .update(&mut self.cx, |view, cx| view.delivered(delivery, cx));
        self.cx.run_until_parked();
    }
}

const SOLO: &str = r#"
name = "정리"
[[steps]]
key = "a"
title = "정리하기"
task = "정리해"
"#;

#[gpui::test]
async fn an_alert_starts_three_bots_and_stops_when_nothing_needs_fixing(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-hook");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let mut made = example(repo.top().to_owned(), "true");
    made.flow.enabled = true;
    let library = app.library(&repo);
    made.bots.iter().for_each(|b| library.save_bot(b).unwrap());
    library.save(&made.flow).unwrap();
    app.tick("2026-12-30T09:00:00");
    app.deliver("1", 7);
    assert_eq!(app.started(), 3, "디버깅 봇 셋이 함께 시작한다");
    let first = app.log.lock().unwrap().specs[0].clone();
    assert!(first.cwd != repo.top(), "격리한 곳에서 일한다");
    app.keys("cmd-i cmd-p");
    assert_eq!(app.purpose(), Purpose::Run, "승인 화면에서도 작업을 연다");
    app.keys("escape");
    app.deliver("1", 8);
    app.deliver("2", 7);
    app.tick("2026-12-30T09:00:01");
    assert_eq!(
        app.flow_phases().len(),
        1,
        "같은 요청과 같은 이슈는 한 번만"
    );

    app.event(0, asking("수정", Wants::Edit(vec!["a.rs".into()])));
    let calls = app.calls();
    assert!(calls.iter().any(|c| c.contains("false")), "{calls:?}");
    for session in 0..3 {
        app.say(session, "a.rs:3에서 난다");
    }
    assert_eq!(app.started(), 4);
    app.say(3, "일시적인 네트워크 오류다\n\n선택: 보류");
    app.tick("2026-12-30T09:00:02");
    app.wait(200);
    assert!(
        app.flow_phases().is_empty(),
        "바꾼 것이 없으면 스스로 끝맺는다"
    );
    assert_eq!(app.started(), 4, "고치는 봇은 띄우지 않는다");
    let worker = made.flow.steps[0].bot.clone().unwrap();
    let deeds = app.view.read_with(&app.cx, |v, _| v.deed_lines(&worker));
    let deeds: Vec<_> = deeds.iter().map(|d| d.0).collect();
    assert_eq!(
        deeds[..2],
        ["일을 시작함", "일을 끝냄"],
        "단계를 맡은 봇의 활동"
    );

    app.keys("cmd-r tab");
    let shown = app.view.read_with(&app.cx, |v, _| {
        v.shown_flow_run().map(|r| r.parts[5].phase.clone())
    });
    assert_eq!(shown, Some(Phase::Skipped), "끝난 뒤에도 기록을 본다");
}

fn asking(title: &str, wants: Wants) -> Update {
    Update::Ask(Ask {
        id: "ask".into(),
        title: title.into(),
        detail: String::new(),
        risk: None,
        wants,
    })
}

#[gpui::test]
async fn a_schedule_runs_once_and_the_next_flow_follows(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-time");
    let mut app = App::open(cx).await;
    let first = "auto = \"edits\"\nmerge = true\n\
        triggers = [{ kind = \"schedule\", cron = \"0 9 * * *\" }]\n";
    let first =
        format!("{first}{SOLO}bot = \"tidy\"\ncheck = \"make test\"\nduty = \"t0-machine\"\n");
    let after = "triggers = [{ kind = \"after\", workflow = \"tidy\" }]\n";
    let after = format!("{after}{}", SOLO.replace("정리", "알림"));
    let bot = Bot {
        id: "tidy".into(),
        name: "정리 봇".into(),
        ..Bot::default()
    };
    app.library(&repo).save_bot(&bot).unwrap();
    app.load_flows(&repo, &[("tidy", &first), ("tell", &after)]);
    app.tick("2026-12-30T10:00:00");
    assert_eq!(app.started(), 0, "켜자마자 지난 일정을 돌리지 않는다");
    app.tick("2026-12-31T08:59:59");
    assert_eq!(app.started(), 0);
    app.tick("2026-12-31T09:00:00");
    app.tick("2026-12-31T09:00:01");
    assert_eq!(app.started(), 1, "한 번만 시작한다: {}", app.warning());

    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    app.event(0, asking("수정", Wants::Edit(vec!["a.txt".into()])));
    assert!(app.calls().iter().any(|c| c.contains("true")));
    app.event(0, asking("명령", Wants::Command));
    assert!(
        !app.calls().iter().any(|c| c.contains("true")),
        "명령은 묻는다"
    );
    app.event(0, Update::Settled("ask".into()));
    std::fs::write(cwd.join("a.txt"), "a").unwrap();
    app.say(0, "정리함\n기억: 문서는 docs에 있다");
    app.tick("2026-12-31T09:01:00");
    app.wait(200);
    assert!(
        repo.top().join("a.txt").exists(),
        "확인한 결과는 앱이 합친다"
    );
    assert_eq!(
        app.library(&repo).memory("tidy"),
        "",
        "승인 전에는 쓰지 않는다"
    );
    let found = app.library(&repo).memories("tidy").unwrap().remove(0);
    assert_eq!(found.text, "문서는 docs에 있다");
    assert!(found.source.contains('#'), "{}", found.source);
    assert_eq!(app.started(), 2, "끝나면 뒤 워크플로우가 시작한다");
    let next = app.log.lock().unwrap().specs[1].prompt.clone();
    assert!(next.contains("정리함"), "앞의 결과를 받는다: {next}");
}

#[gpui::test]
async fn the_field_says_what_the_words_are_for(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-badge");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    app.keys("cmd-r");
    assert!(app.cx.debug_bounds("mode-워크플로우 수정").is_some());
    app.keys("enter");
    assert!(app.cx.debug_bounds("mode-시작할 글").is_some());
    assert!(app.cx.debug_bounds("mode-워크플로우 수정").is_none());
}

#[gpui::test]
async fn unchecked_changes_wait_for_a_person(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-unchecked");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", &format!("merge = true\n{SOLO}"))]);
    app.keys("cmd-r enter enter");
    assert_eq!(app.started(), 1, "↩ 두 번이면 바로 시작한다");
    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    std::fs::write(cwd.join("a.txt"), "a").unwrap();
    app.say(0, "정리함");
    app.tick("2026-12-31T09:01:00");
    app.wait(200);
    assert_eq!(app.flow_phases(), [[Phase::Unchecked]]);
    assert!(
        !repo.top().join("a.txt").exists(),
        "확인하지 못한 것은 합치지 않는다"
    );
}

#[gpui::test]
async fn a_flow_is_made_changed_and_removed_in_the_app(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-edit");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let flows = |app: &App| app.view.read_with(&app.cx, |v, _| v.workflows().to_vec());
    app.keys("cmd-r");
    assert_eq!(app.purpose(), Purpose::Flows);
    app.keys("down down enter");
    assert!(flows(&app).is_empty(), "저장하기 전에는 제안이다");
    app.keys("enter");
    assert_eq!(flows(&app).len(), 1);
    assert!(!flows(&app)[0].enabled);
    app.keys("cmd-t");
    assert!(flows(&app)[0].enabled);
    app.text("+매주 월 9:00");
    app.keys("enter");
    let last = flows(&app)[0].triggers.last().unwrap().describe();
    assert_eq!(last, "매주 월요일 오전 9:00");
    app.text("+아무 때나");
    app.keys("enter");
    assert!(app.warning().contains("발동은"), "{}", app.warning());
    app.keys("escape");
    let count = flows(&app)[0].triggers.len();
    app.keys("cmd-backspace");
    assert_eq!(
        flows(&app)[0].triggers.len(),
        count - 1,
        "고른 발동만 지운다"
    );
    app.keys("escape");
    app.keys("cmd-backspace");
    assert_eq!(app.purpose(), Purpose::Confirm);
    app.keys("escape");
    assert_eq!((app.purpose(), flows(&app).len()), (Purpose::Flows, 1));
    app.keys("cmd-backspace");
    app.text("삭제");
    app.keys("enter");
    assert_eq!((app.purpose(), flows(&app).len()), (Purpose::Flows, 0));
    app.keys("escape");
    assert_ne!(app.purpose(), Purpose::Flows);
}

#[gpui::test]
async fn a_described_flow_is_drawn_and_kept_only_after_enter(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-draft");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let folder = repo.top().to_owned();
    app.view.update(&mut app.cx, |view, _| {
        view.replace_draft(Arc::new(move |request, now, _, _, _, _, _| {
            assert!(now.is_none());
            let mut made = example(folder.clone(), "");
            made.flow.name = request.task.clone();
            Ok(made)
        }));
    });
    app.keys("cmd-r cmd-n down");
    app.text("링크 고치기");
    app.keys("enter");
    app.keys("escape");
    assert!(app.view.read_with(&app.cx, |v, _| v.workflows().is_empty()));
    app.keys("cmd-n tab");
    app.text("링크 고치기");
    app.keys("enter");
    app.keys("enter");
    let name = app
        .view
        .read_with(&app.cx, |v, _| v.workflows()[0].name.clone());
    assert_eq!(name, "링크 고치기");
}

#[gpui::test]
async fn drawing_is_told_when_the_person_is_elsewhere(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_app_identity("test.jihwi", "Jihwi"));
    let repo = Repo::new("flow-told");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let folder = repo.top().to_owned();
    app.view.update(&mut app.cx, |view, _| {
        view.replace_draft(Arc::new(move |request, _, _, _, _, _, tell| {
            tell("생각하는 중".into());
            anyhow::ensure!(request.task != "실패", "한도를 다 씀");
            Ok(example(folder.clone(), ""))
        }));
    });
    app.cx.update(|window, _| window.activate_window());
    app.keys("cmd-r cmd-n down");
    app.text("링크 고치기");
    app.keys("enter");
    assert!(app.cx.shown_system_notifications().is_empty(), "보고 있음");
    app.keys("escape cmd-n down");
    app.text("실패");
    app.cx.deactivate_window();
    app.keys("enter");
    let told = app.cx.shown_system_notifications();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].title.as_ref(), "워크플로우를 그리지 못함");
    assert_eq!(told[0].body.as_ref(), "한도를 다 씀");
}

#[gpui::test]
async fn a_person_decides_inside_the_replay(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-ask");
    let mut app = App::open(cx).await;
    let text = r#"
name = "배포"
[[steps]]
key = "ask"
title = "배포할지"
kind = "approval"
task = "배포할까요?"
[[steps]]
key = "go"
title = "알리기"
task = "알려"
after = ["ask"]
"#;
    app.load_flows(&repo, &[("ship", text)]);
    app.cx
        .update(|_, cx| cx.set_app_identity("test.jihwi", "Jihwi"));
    app.tick("2027-01-05T09:00:00+09:00");
    app.keys("cmd-r enter enter");
    assert_eq!(app.started(), 0, "승인 단계는 세션을 띄우지 않는다");
    // 창을 보고 있지 않으면 한 번만 알린다.
    app.cx.deactivate_window();
    app.tick("2027-01-05T09:00:01+09:00");
    app.tick("2027-01-05T09:00:02+09:00");
    let told = app.cx.shown_system_notifications();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].body.as_ref(), "배포할지: 사람을 기다림");
    app.keys("right cmd-shift-y");
    assert!(matches!(app.flow_phases()[0][0], Phase::Failed(_)));
    assert_eq!(app.started(), 0);
}

#[gpui::test]
async fn a_flow_is_drawn_by_hand_without_a_model(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-hand");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let flow = |app: &App| app.view.read_with(&app.cx, |v, _| v.workflows()[0].clone());
    let none = |app: &App| app.view.read_with(&app.cx, |v, _| v.workflows().is_empty());
    // 빈 화면에서 이름만 적으면 조립을 시작한다.
    app.keys("cmd-r enter");
    assert!(app.warning().contains("이름"), "{}", app.warning());
    app.text("링크 점금");
    app.keys("enter escape");
    app.text("링크 점검");
    app.keys("enter");
    assert!(none(&app), "단계가 없으면 저장하지 않는다");
    app.text("깨진 링크를 찾아");
    app.keys("enter");
    assert_eq!(
        (flow(&app).name.as_str(), flow(&app).enabled),
        ("링크 점검", false)
    );
    app.keys("cmd-z");
    assert_eq!(flow(&app).steps.len(), 1, "첫 단계는 되돌리지 않는다");
    // 고른 단계 다음에 명령을 더한다. 글을 적은 뒤에도 종류를 바꿀 수 있다.
    app.keys("cmd-n");
    app.text("cargo test");
    app.keys("down enter");
    assert_eq!(flow(&app).steps[1].kind, Kind::Command);
    assert_eq!(flow(&app).steps[1].command, "cargo test");
    assert_eq!(flow(&app).steps[1].after, ["step-1"]);
    // 명령을 고친다. 칸은 제목, 종류, 명령 순서다.
    app.keys("enter down down enter");
    app.keys("cmd-a");
    app.text("cargo check");
    app.keys("enter");
    assert_eq!(
        flow(&app).steps[1].command,
        "cargo check",
        "{}",
        app.warning()
    );
    app.keys("cmd-z");
    assert_eq!(flow(&app).steps[1].command, "cargo test");
    let version = flow(&app).version;
    assert!(version > 1, "단계가 바뀔 때마다 버전이 오른다");
    // 첫 단계에서 둘째 단계로 가는 선을 끊었다 다시 잇는다.
    app.keys("up cmd-l down enter");
    assert!(flow(&app).steps[1].after.is_empty(), "{}", app.warning());
    app.keys("up cmd-l down enter");
    assert_eq!(flow(&app).steps[1].after, ["step-1"]);
    // 거꾸로 이으면 고리가 되므로 거절한다.
    app.keys("cmd-l up enter");
    assert!(app.warning().contains("서로를"), "{}", app.warning());
    app.keys("escape");
    assert_eq!(app.started(), 0);
}

#[gpui::test]
async fn an_example_can_be_opened_again_beside_the_first(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-examples");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    app.keys("cmd-r down down enter enter");
    app.keys("cmd-n down down enter enter");
    let ids: Vec<String> = app.view.read_with(&app.cx, |v, _| {
        v.workflows().iter().map(|f| f.id.clone()).collect()
    });
    assert_eq!(ids.len(), 2, "{}", app.warning());
    assert_ne!(ids[0], ids[1]);
    // 승인 단계를 고르고 앞 단계 없이 더한다.
    app.keys("cmd-n");
    app.text("새 일");
    app.keys("enter down down");
    app.text("시작할까요?");
    app.keys("enter");
    let kinds: Vec<Kind> = app.view.read_with(&app.cx, |v, _| {
        let made = v.workflows().iter().find(|f| f.name == "새 일").unwrap();
        made.steps.iter().map(|s| s.kind).collect()
    });
    assert_eq!(kinds, [Kind::Approval]);
}

#[gpui::test]
async fn a_proposal_from_outside_waits_for_a_person(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-offer");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    let name = |app: &App| {
        app.view
            .read_with(&app.cx, |v, _| v.workflows()[0].name.clone())
    };
    let library = app.library(&repo);
    let offer = || {
        let flow = &library.flows().0[0];
        let mut sheet = flow.sheet();
        sheet["name"] = "더 정리".into();
        library
            .propose(Some("tidy"), Some(flow.version), None, sheet)
            .unwrap();
    };
    offer();
    app.tick("2026-12-30T09:00:00");
    assert!(app.warning().contains("제안이 옴"), "{}", app.warning());
    app.keys("cmd-r up up cmd-t");
    assert_eq!(name(&app), "정리");
    assert!(
        library.flows().0[0].enabled,
        "제안을 고른 채로는 켜고 끄지 않는다"
    );
    app.keys("enter escape");
    assert_eq!(library.proposals().0.len(), 1, "닫아도 제안은 남는다");
    app.keys("enter enter");
    assert_eq!(name(&app), "더 정리", "{}", app.warning());
    assert!(library.proposals().0.is_empty());
    offer();
    app.tick("2026-12-30T09:00:01");
    app.keys("up up cmd-backspace");
    assert!(library.proposals().0.is_empty());
    assert_eq!(library.flows().0.len(), 1);
}

/// 앱이 꺼지기 전에 적어 둔 세션
fn kept(address: &str, host: Option<&str>, working: bool) -> Kept {
    let spec = Spec {
        provider: Provider::Claude,
        model: Some("sonnet".into()),
        effort: Some("medium".into()),
        cwd: std::env::temp_dir(),
        resume: None,
        prompt: "처음 할 일".into(),
        read_only: false,
        grant: Grant::Edits,
        wide: false,
    };
    Kept {
        host: host.map(Into::into),
        address: address.into(),
        task: spec.prompt.clone(),
        spec,
        model: None,
        auto: false,
        working,
        cut: false,
        interrupted: false,
        waiting: Vec::new(),
        handoff: None,
        seat: None,
        member: None,
        links: Vec::new(),
    }
}

type Saved = Arc<Mutex<Vec<Kept>>>;

impl App {
    fn restart_with(&mut self, kept: Vec<Kept>, found: impl Fn(&str) -> Found + 'static) -> Saved {
        let saved = Saved::default();
        let save = saved.clone();
        self.view.update(&mut self.cx, |view, cx| {
            view.use_stay(Stay::new(
                kept,
                Box::new(move |id, _| found(id)),
                Box::new(move |kept| {
                    *save.lock().unwrap() = kept.to_vec();
                    Ok(())
                }),
            ));
            view.load_sessions(cx);
        });
        self.cx.run_until_parked();
        saved
    }

    fn select(&mut self, text: &str) {
        self.text(text);
        self.keys("enter");
    }
}

#[gpui::test]
async fn a_cut_session_comes_back_and_goes_on(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let list = vec![kept("claude:a", None, true), kept("claude:b", None, false)];
    let saved = app.restart_with(list, |_| Found::Gone);
    assert!(app.warning().contains("1개"), "{}", app.warning());
    assert_eq!(saved.lock().unwrap().len(), 2, "한 번 더 꺼져도 남는다");
    app.select("처음");
    assert_eq!(app.selected(), "claude:a");
    assert_eq!(
        app.chat(),
        [
            Line::You("claude:a의 지난 질문".into()),
            Line::Agent("지난 답".into())
        ]
    );
    assert!(
        app.log.lock().unwrap().specs.is_empty(),
        "사람이 고르기 전에는 띄우지 않는다"
    );
    app.keys("enter");
    let spec = app.log.lock().unwrap().specs[0].clone();
    assert_eq!(spec.resume.as_deref(), Some("a"));
    assert_eq!(
        (spec.model.as_deref(), spec.grant),
        (Some("sonnet"), Grant::Edits)
    );
    assert!(spec.prompt.contains("멈춘 곳부터"));
    assert_eq!(app.progress("claude:a"), Progress::Working);
}

#[gpui::test]
async fn a_living_session_is_joined_without_asking(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let log = app.log.clone();
    let old = kept("claude:a", Some("h"), true);
    let spec = old.spec.clone();
    app.restart_with(vec![old], move |id| {
        assert_eq!(id, "h");
        let mut base = Record::new(spec.clone(), "claude:a".into());
        base.state = State::Working;
        let missed = [Update::Text("그사이 끝냄".into()), Update::Idle];
        let back = serde_json::json!({"base": base, "missed": missed});
        Found::Live(
            Box::new(Mock(0, log.clone())),
            serde_json::from_value(back).unwrap(),
        )
    });
    assert_eq!(app.progress("claude:a"), Progress::Answered);
    app.select("처음");
    assert!(app.chat().contains(&Line::Agent("그사이 끝냄".into())));
    app.text("다음");
    app.keys("enter");
    assert_eq!(app.calls(), ["0 send 다음"], "같은 프로세스에 이어 보낸다");
}

#[gpui::test]
async fn grant_and_model_change_in_an_open_session(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let session = app.begin("가", "claude:a");
    let ask = |id: &str| {
        Update::Ask(Ask {
            id: id.into(),
            title: "Bash".into(),
            detail: "cargo test".into(),
            risk: None,
            wants: Wants::Command,
        })
    };
    app.event(session, ask("one"));
    // 모두 묻기에서 두 칸 옆은 명령까지 허용이다. 기다리던 요청도 그 권한으로 답한다.
    app.keys("cmd-shift-p right right enter");
    assert_eq!(app.calls(), ["0 answer one true"]);
    app.event(session, ask("two"));
    assert_eq!(app.calls(), ["0 answer two true"]);

    // 일하는 동안 바꾼 모델은 차례가 끝나야 쓴다.
    app.keys("cmd-m right enter");
    assert!(app.calls().is_empty() && app.warning().contains("끝나면"));
    app.event(session, Update::Idle);
    assert_eq!(app.calls(), ["0 close"]);
    app.event(session, Update::Exited(None));
    assert_eq!(
        app.progress("claude:a"),
        Progress::Answered,
        "바꾸느라 끝낸 것은 실패가 아니다"
    );
    app.text("계속");
    app.keys("enter");
    let log = app.log.lock().unwrap();
    let (first, next) = (&log.specs[0], &log.specs[1]);
    assert_eq!(
        (next.resume.as_deref(), next.prompt.as_str()),
        (Some("a"), "계속")
    );
    assert_ne!(first.model, next.model);
    assert_eq!(next.grant, Grant::Commands);
}

#[gpui::test]
async fn a_run_goes_on_after_a_restart(cx: &mut TestAppContext) {
    let repo = Repo::new("survive");
    let mut app = App::open(cx).await;
    let saved = app.restart_with(Vec::new(), |_| Found::Gone);
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[1], "b")]);
    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    std::fs::write(cwd.join("a.txt"), "a").unwrap();
    let mut list = saved.lock().unwrap().clone();
    assert_eq!(list.len(), 0, "ID를 모르고 앱 밖에도 없으면 이을 수 없다");
    app.event(
        0,
        Update::Started {
            address: "claude:a".into(),
            model: None,
        },
    );
    app.event(0, Update::Working);
    app.view
        .update(&mut app.cx, |v, cx| v.set_facts(Vec::new(), cx));
    list.clone_from(&saved.lock().unwrap());
    list[0].host = Some("h".into());
    let log = app.log.clone();
    let spec = list[0].spec.clone();
    app.view.update(&mut app.cx, |v, _| v.leave_all());
    app.view.update(&mut app.cx, |v, _| {
        v.use_stay(Stay::new(
            Vec::new(),
            Box::new(|_, _| Found::Gone),
            Box::new(|_| Ok(())),
        ))
    });
    app.load_runs(&repo);
    app.restart_with(list, move |_| {
        let mut base = Record::new(spec.clone(), "claude:a".into());
        base.state = State::Working;
        let missed = [Update::Text("다 했음".into()), Update::Idle];
        let back = serde_json::json!({"base": base, "missed": missed});
        Found::Live(
            Box::new(Mock(0, log.clone())),
            serde_json::from_value(back).unwrap(),
        )
    });
    app.wait(200);
    assert_eq!(
        app.phases(),
        [Phase::Unchecked, Phase::Running],
        "사람을 기다리지 않는다"
    );
}

#[gpui::test]
async fn sidebar_opens_sessions_and_places(cx: &mut TestAppContext) {
    let repo = Repo::new("sidebar");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let open = |app: &App| app.view.read_with(&app.cx, |v, _| v.detail_open());
    app.click("session-codex:twin");
    assert_eq!(app.selected(), "codex:twin");
    assert!(open(&app), "목록에서는 한 번만 눌러도 열린다");
    app.click("세션 지도");
    assert!(!open(&app));
    app.click("워크플로우");
    assert_eq!(app.purpose(), Purpose::Flows);
    app.click("세션 지도");
    assert_ne!(app.purpose(), Purpose::Flows);
    app.click("새 작업");
    assert_eq!(app.purpose(), Purpose::Compose);
}

#[gpui::test]
async fn unsent_work_survives_looking_at_a_session(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.click("새 작업");
    app.text("적던 할 일");
    app.click("session-codex:twin");
    assert!(app.view.read_with(&app.cx, |v, _| v.detail_open()));
    app.click("새 작업");
    app.keys("enter enter");
    assert_eq!(app.log.lock().unwrap().specs[0].prompt, "적던 할 일");
}

#[gpui::test]
async fn settings_change_with_the_mouse(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let codex = |app: &App| {
        app.view
            .read_with(&app.cx, |v, _| v.settings().connected(Provider::Codex))
    };
    app.click("설정");
    app.click("구독");
    let before = codex(&app);
    app.click("setting-12");
    assert_ne!(codex(&app), before);
    app.click("setting-12");
    assert_eq!(codex(&app), before);
    app.click("설정 닫기");
    assert_eq!(app.purpose(), Purpose::Find);
}

#[gpui::test]
async fn typing_talks_to_the_session_picked_on_the_map(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    let open = |app: &App| app.view.read_with(&app.cx, |v, _| v.detail_open());
    app.keys("escape");
    assert!(!open(&app));
    // 지도에서 고른 채 글자를 치면 찾지 않고 채팅이 열린다.
    app.text("테스트도");
    assert!(open(&app));
    assert_eq!(app.purpose(), Purpose::Instruct);
    app.text(" 돌려줘");
    app.keys("enter");
    assert_eq!(app.calls(), ["0 send 테스트도 돌려줘"]);
    // 놓으면 다시 찾기다.
    app.keys("escape escape");
    app.text("twin");
    assert!(!open(&app));
    assert_eq!(app.purpose(), Purpose::Find);
    assert_eq!(app.selected(), "codex:twin");
}

#[gpui::test]
async fn clicking_a_node_then_typing_opens_its_chat(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let node = gpui::point(gpui::px(316.0), gpui::px(90.0));
    app.cx.simulate_click(node, Modifiers::default());
    app.cx.run_until_parked();
    let open = |app: &App| app.view.read_with(&app.cx, |v, _| v.detail_open());
    assert!(!open(&app), "한 번 누르면 고르기만 한다");
    let picked = app.selected();
    app.text("dd");
    assert!(open(&app));
    assert_eq!(app.selected(), picked);
    assert_eq!(app.purpose(), Purpose::Instruct);
}

#[gpui::test]
async fn command_window_also_finds_sessions(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.keys("cmd-k");
    app.text("twin");
    app.keys("enter");
    assert_eq!(app.selected(), "codex:twin");
    assert!(app.view.read_with(&app.cx, |v, _| v.detail_open()));
    assert_ne!(app.purpose(), Purpose::Command);
}

impl App {
    fn settings(&self) -> jihwi_core::settings::Settings {
        self.view.read_with(&self.cx, |v, _| v.settings().clone())
    }

    fn edit_settings(&mut self, edit: impl FnOnce(&mut jihwi_core::settings::Settings)) {
        let mut settings = self.settings();
        edit(&mut settings);
        let name = format!("jihwi-settings-{:?}", std::thread::current().id());
        let folder = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let file = folder.join("settings.json");
        self.home.get_or_insert_with(|| Home(folder));
        settings.save(&file).unwrap();
        self.view.update(&mut self.cx, |v, _| v.load_settings(file));
    }

    fn on_map(&self, address: &str) -> bool {
        self.view
            .read_with(&self.cx, |v, _| v.node(address).is_some())
    }

    /// 설정의 몇 번째 스위치를 켠다.
    fn turn_on(&mut self, at: usize) {
        self.keys("cmd-,");
        self.keys(&"down ".repeat(at));
        self.keys("enter escape");
    }
}

#[gpui::test]
async fn snoozed_session_returns_when_due_or_asking(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let key = app.begin("작업", "claude:a");
    app.keys("escape");
    app.keys("cmd-shift-l");
    assert_ne!(
        app.purpose(),
        Purpose::Snooze,
        "일하는 세션은 미루지 않는다"
    );
    app.event(key, Update::Idle);
    app.keys("cmd-shift-l");
    assert_eq!(app.purpose(), Purpose::Snooze);
    app.keys("down enter");
    assert!(!app.on_map("claude:a"));
    let due = app.settings().snoozed["claude:a"];
    let hours = (due - jiff::Timestamp::now().as_millisecond()) as f64 / 3.6e6;
    assert!((2.9..3.1).contains(&hours), "{hours}");
    assert!(
        app.calls().iter().all(|c| !c.contains("close")),
        "끝내지 않는다"
    );

    app.event(key, Update::Working);
    assert!(app.on_map("claude:a"), "다시 일하면 나타난다");
    assert!(app.settings().snoozed.is_empty());

    app.event(key, Update::Idle);
    app.click("세션 지도");
    app.edit_settings(|s| {
        let past = jiff::Timestamp::now().as_millisecond() - 1;
        s.snoozed.insert("claude:a".into(), past);
    });
    app.see(Vec::new());
    assert!(app.on_map("claude:a"), "때가 되면 나타난다");
}

#[gpui::test]
async fn cut_session_goes_on_by_itself_only_when_asked(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.turn_on(19);
    assert!(app.settings().go_on);
    let mut old = kept("claude:old", None, false);
    old.cut = true;
    let list = vec![
        kept("claude:a", None, true),
        kept("claude:b", None, false),
        kept("claude:taken", None, true),
        old,
    ];
    app.restart_with(list, |_| Found::Gone);
    let specs = |app: &App| app.log.lock().unwrap().specs.clone();
    assert!(
        specs(&app).is_empty(),
        "밖의 세션을 읽기 전에는 띄우지 않는다"
    );
    app.see(vec![external("claude:taken", 9)]);
    let specs = specs(&app);
    assert_eq!(specs.len(), 1, "일하던 것만, 다른 곳에서 잇지 않은 것만");
    assert_eq!(specs[0].resume.as_deref(), Some("a"));
    assert_eq!(specs[0].grant, Grant::Edits, "권한은 그대로다");
    assert!(specs[0].prompt.contains("멈춘 곳부터"));
}

#[gpui::test]
async fn mac_stays_awake_only_while_sessions_work(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let wants = |app: &App| app.view.read_with(&app.cx, |v, _| v.wants_awake());
    let key = app.begin("작업", "claude:a");
    app.event(key, Update::Working);
    assert!(!wants(&app), "켜야만 한다");
    app.keys("escape escape");
    app.turn_on(18);
    assert!(wants(&app));
    app.event(
        key,
        Update::Ask(Ask {
            id: "1".into(),
            title: "Bash".into(),
            detail: "ls".into(),
            risk: None,
            wants: Wants::Command,
        }),
    );
    assert!(!wants(&app), "사람을 기다리는 동안은 잠들어도 된다");
    app.event(key, Update::Idle);
    assert!(!wants(&app));
}

#[gpui::test]
async fn new_work_starts_in_its_own_worktree_and_sweep_keeps_it(cx: &mut TestAppContext) {
    let repo = Repo::new("apart");
    let mut app = App::open(cx).await;
    app.load_runs(&repo);
    app.turn_on(5);
    app.edit_settings(|s| s.recent_folders = vec![repo.top().display().to_string()]);
    app.see(Vec::new());
    app.keys("cmd-n");
    app.text("따로 하기");
    app.keys("enter");
    app.wait(100);
    app.keys("enter");
    app.wait(200);
    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    assert!(cwd.to_string_lossy().contains("sessions"), "{cwd:?}");
    app.keys("escape escape cmd-,");
    app.keys(&"down ".repeat(16));
    app.keys("right left");
    assert!(
        !app.warning().contains("워크트리"),
        "화살표로는 지우지 않는다"
    );
    app.keys("enter");
    app.wait(200);
    assert!(app.warning().contains("1개는 남김"), "{}", app.warning());
    assert!(cwd.exists(), "쓰는 폴더는 남긴다");
}

#[gpui::test]
async fn spent_default_model_gives_way(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let choice = |provider, model: &str| Choice {
        provider,
        model: model.into(),
        name: model.into(),
        efforts: vec!["medium".into()],
    };
    app.view.update(&mut app.cx, |v, cx| {
        let models = vec![
            choice(Provider::Claude, "opus"),
            choice(Provider::Codex, "gpt-6.2-sol"),
        ];
        v.set_models(models, cx);
    });
    app.keys("cmd-, right escape");
    let first = app.settings().model.unwrap();
    app.view.update(&mut app.cx, |v, cx| {
        let line = |name: &str, state| jihwi_app::view::BudgetLine {
            name: name.into(),
            state,
            note: None,
        };
        use jihwi_core::budget::BudgetState::{Ample, Exhausted};
        v.set_budgets(vec![line("claude", Exhausted), line("codex", Ample)], cx);
    });
    app.begin("가", "claude:a");
    app.keys("escape escape");
    app.turn_on(2);
    assert!(app.settings().spare);
    app.begin("나", "codex:b");
    let log = app.log.lock().unwrap();
    assert_eq!(
        log.specs[0].model.as_ref(),
        Some(&first),
        "꺼 두면 그대로다"
    );
    assert_eq!(log.specs[1].provider, Provider::Codex);
}

/// 리뷰를 부탁한 글과 정해 둔 답
type Reviews = Arc<Mutex<(Vec<(Provider, String)>, Vec<Verdict>)>>;

impl App {
    fn right_click(&mut self, name: &'static str) {
        let bounds = self.cx.debug_bounds(name).expect(name);
        self.cx
            .simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::default());
        self.cx.run_until_parked();
    }

    /// 앞에서부터 하나씩 답하고, 다 쓰면 문제가 없다고 한다.
    fn reviewers(&mut self, answers: Vec<Verdict>) -> Reviews {
        let reviews: Reviews = Arc::new(Mutex::new((Vec::new(), answers)));
        let log = reviews.clone();
        let choice = |provider, model: &str| Choice {
            provider,
            model: model.into(),
            name: model.into(),
            efforts: vec!["medium".into(), "high".into()],
        };
        let models = vec![
            choice(Provider::Claude, "opus"),
            choice(Provider::Claude, "sonnet"),
            choice(Provider::Codex, "gpt-6.2-sol"),
        ];
        self.view.update(&mut self.cx, |view, cx| {
            view.set_models(models, cx);
            view.replace_review(Arc::new(move |by, _, prompt, _| {
                let mut log = log.lock().unwrap();
                log.0.push((by.provider, prompt.into()));
                Ok(match log.1.is_empty() {
                    true => Verdict::default(),
                    false => log.1.remove(0),
                })
            }));
        });
        reviews
    }

    /// 저장소에서 claude 세션을 하나 띄운다.
    fn begin_in(&mut self, repo: &Repo, address: &str) -> usize {
        self.edit_settings(|s| {
            s.recent_folders = vec![repo.top().display().to_string()];
            s.model = Some("opus".into());
        });
        self.see(Vec::new());
        self.begin("버튼 고치기", address)
    }

    fn typed(&self) -> String {
        self.view.read_with(&self.cx, |v, cx| v.input_text(cx))
    }

    fn label(&self, address: &str) -> String {
        self.view.read_with(&self.cx, |v, _| {
            v.node(address).map(|n| v.progress_label(n)).unwrap()
        })
    }
}

fn problem(text: &str) -> Verdict {
    Verdict {
        problems: vec![text.into()],
        notes: Vec::new(),
    }
}

#[gpui::test]
async fn menu_changes_the_session_with_clicks(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.reviewers(Vec::new());
    app.edit_settings(|s| s.model = Some("opus".into()));
    app.begin("가", "claude:a");
    app.right_click("session-claude:a");
    assert_eq!(app.purpose(), Purpose::Menu);
    app.click("menu-권한");
    app.click("menu-수정 허용");
    assert_ne!(app.purpose(), Purpose::Menu, "고르면 닫힌다");
    app.right_click("session-claude:a");
    app.click("menu-모델");
    app.click("menu-sonnet");
    app.right_click("session-claude:a");
    app.click("menu-effort");
    app.click("menu-back");
    app.click("menu-effort");
    app.click("menu-high");
    let saved = app.view.read_with(&app.cx, |v, _| {
        let record = v.record("claude:a").unwrap();
        (
            record.spec.grant,
            record.spec.model.clone(),
            record.spec.effort.clone(),
        )
    });
    assert_eq!(
        saved,
        (Grant::Edits, Some("sonnet".into()), Some("high".into()))
    );

    // 키로도 같은 일을 한다. 안쪽 목록에서 esc는 앞으로 돌아간다.
    app.right_click("session-claude:a");
    app.keys("down right");
    assert!(app.cx.debug_bounds("menu-back").is_some());
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Menu);
    app.keys("escape");
    assert_ne!(app.purpose(), Purpose::Menu);

    // 밖에서 띄운 세션은 권한을 바꾸지 못하지만 리뷰는 정할 수 있다.
    app.right_click("session-codex:twin");
    app.click("menu-권한");
    assert!(app.cx.debug_bounds("menu-back").is_none());
    app.click("menu-리뷰");
    app.click("menu-자동");
    assert!(app.settings().reviews.contains_key("codex:twin"));
}

#[gpui::test]
async fn menu_splits_the_work_of_a_session(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let key = app.begin("가", "claude:a");
    app.event(key, Update::Text("절반 끝냄".into()));
    app.event(key, Update::Idle);
    app.right_click("session-claude:a");
    app.click("menu-여러 에이전트에 나누기");
    app.click("menu-분담");
    assert_eq!(app.purpose(), Purpose::Compose);
    app.log.lock().unwrap().pieces = vec![piece("하나", &[], ""), piece("둘", &[], "")];
    app.keys("enter enter");
    app.wait(100);
    let splits = app.log.lock().unwrap().splits.clone();
    assert_eq!(splits.len(), 1, "바로 단계를 나눈다");
    assert!(splits[0].contains("절반 끝냄"), "지난 답을 함께 넘긴다");
}

#[gpui::test]
async fn review_goes_back_once_then_calls_the_person(cx: &mut TestAppContext) {
    let repo = Repo::new("after-review");
    let mut app = App::open(cx).await;
    let reviews = app.reviewers(vec![problem("a.rs:1 빈 값"), problem("a.rs:1 아직 빈 값")]);
    let key = app.begin_in(&repo, "claude:a");
    // 일하는 중에도 정할 수 있다.
    app.right_click("session-claude:a");
    app.click("menu-리뷰");
    app.click("menu-자동");
    app.calls();

    app.event(key, Update::Text("답만 함".into()));
    app.event(key, Update::Idle);
    app.wait(100);
    assert!(
        reviews.lock().unwrap().0.is_empty(),
        "바뀐 파일이 없으면 부르지 않는다"
    );

    app.event(key, Update::Working);
    std::fs::write(repo.top().join("fresh.txt"), "one").unwrap();
    app.event(key, Update::Idle);
    app.wait(100);
    {
        let log = reviews.lock().unwrap();
        assert_eq!(log.0.len(), 1);
        assert_eq!(log.0[0].0, Provider::Codex, "만든 쪽과 다른 구독에 맡긴다");
        assert!(log.0[0].1.contains("fresh.txt") && log.0[0].1.contains("버튼 고치기"));
    }
    let calls = app.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("a.rs:1 빈 값"));
    assert_eq!(app.progress("claude:a"), Progress::Working);

    // 고쳤지만 또 나오면 끝없이 돌지 않고 멈춘다.
    std::fs::write(repo.top().join("fresh.txt"), "two").unwrap();
    app.event(key, Update::Idle);
    app.wait(100);
    assert_eq!(reviews.lock().unwrap().0.len(), 2);
    assert!(app.calls().is_empty());
    assert_eq!(app.label("claude:a"), "리뷰에서 문제 1개");
    assert_eq!(app.progress("claude:a"), Progress::Doubtful);
    assert!(app.warning().contains("멈춤"), "{}", app.warning());

    // 사람이 다시 시키면 새로 센다.
    app.click("review-fix");
    app.keys("enter");
    assert!(app.calls()[0].contains("아직 빈 값"));
    std::fs::write(repo.top().join("fresh.txt"), "three").unwrap();
    app.event(key, Update::Idle);
    app.wait(100);
    assert_eq!(app.label("claude:a"), "리뷰 통과");
}

#[gpui::test]
async fn failed_command_goes_back_before_the_review(cx: &mut TestAppContext) {
    let repo = Repo::new("after-check");
    let mut app = App::open(cx).await;
    let reviews = app.reviewers(Vec::new());
    let key = app.begin_in(&repo, "claude:a");
    app.event(key, Update::Idle);
    app.log.lock().unwrap().code = 1;
    app.log.lock().unwrap().output = "{n}번째 오류".into();
    app.right_click("session-claude:a");
    app.click("menu-리뷰");
    app.click("menu-gpt-6.2-sol");
    app.right_click("session-claude:a");
    app.click("menu-완료 확인 명령");
    assert_eq!(app.purpose(), Purpose::Check);
    std::fs::write(repo.top().join("fresh.txt"), "one").unwrap();
    app.calls();
    app.text("make check");
    app.keys("enter");
    app.wait(100);
    let calls = app.calls();
    assert!(
        calls.len() == 1 && calls[0].contains("make check"),
        "{calls:?}"
    );
    assert!(
        reviews.lock().unwrap().0.is_empty(),
        "실패한 것은 리뷰하지 않는다"
    );
    for _ in 0..2 {
        app.event(key, Update::Idle);
        app.wait(100);
    }
    assert_eq!(app.calls().len(), 1, "세 번째 실패에서 멈춘다");
    assert!(app.warning().contains("3번 실패"), "{}", app.warning());

    app.log.lock().unwrap().code = 0;
    app.event(key, Update::Working);
    app.event(key, Update::Idle);
    app.wait(100);
    assert_eq!(reviews.lock().unwrap().0.len(), 1);
    assert_eq!(app.progress("claude:a"), Progress::Passed);
}

#[gpui::test]
async fn an_open_session_reviews_without_ping_pong(cx: &mut TestAppContext) {
    let repo = Repo::new("after-session");
    let mut app = App::open(cx).await;
    app.load_runs(&repo);
    app.reviewers(Vec::new());
    let maker = app.begin_in(&repo, "claude:a");
    app.keys("escape escape");
    let judge = app.begin_in(&repo, "claude:b");
    app.event(judge, Update::Idle);
    app.edit_settings(|s| {
        let by = |address: &str| jihwi_core::review::Rule {
            by: jihwi_core::review::Reviewer::Session {
                address: address.into(),
            },
            base: None,
        };
        s.reviews.insert("claude:a".into(), by("claude:b"));
        s.reviews.insert("claude:b".into(), by("claude:a"));
    });
    app.calls();
    std::fs::write(repo.top().join("fresh.txt"), "one").unwrap();
    app.event(maker, Update::Idle);
    app.wait(100);
    let calls = app.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with(&format!("{judge} send")) && calls[0].contains("fresh.txt"));
    app.event(judge, Update::Text("- 틀림\n문제 있음".into()));
    app.event(judge, Update::Idle);
    app.wait(100);
    let calls = app.calls();
    assert_eq!(
        calls.len(),
        1,
        "리뷰한 답을 다시 리뷰하지 않는다: {calls:?}"
    );
    assert!(calls[0].starts_with(&format!("{maker} send")) && calls[0].contains("틀림"));
}

#[gpui::test]
async fn new_work_takes_the_default_review(cx: &mut TestAppContext) {
    let repo = Repo::new("after-default");
    let mut app = App::open(cx).await;
    app.load_runs(&repo);
    app.reviewers(Vec::new());
    app.turn_on(6);
    app.begin_in(&repo, "claude:a");
    let rule = app.settings().reviews["claude:a"].clone();
    assert_eq!(rule.by, jihwi_core::review::Reviewer::Auto);
    assert!(rule.base.is_some(), "시작할 때의 커밋부터 본다");
    assert_eq!(app.settings().reviews.len(), 1, "임시 주소는 남기지 않는다");
    app.keys("escape escape cmd-n");
    app.text("다음");
    app.keys("enter");
    app.click("draft-chip-more");
    app.click("draft-chip-review");
    app.click("menu-안 함");
    app.keys("enter");
    assert_eq!(app.settings().reviews.len(), 1, "작업마다 끌 수 있다");
    app.right_click("session-claude:a");
    app.click("menu-세션 끝내기");
    app.keys("enter");
    assert!(app.settings().reviews.is_empty(), "끝낸 세션의 것은 치운다");
}

#[gpui::test]
async fn session_from_a_terminal_is_reviewed_but_not_told(cx: &mut TestAppContext) {
    let repo = Repo::new("after-outside");
    let mut app = App::open(cx).await;
    let reviews = app.reviewers(vec![problem("a.rs:1 빈 값")]);
    let node = |state: &str| Fact::Node {
        address: "claude:out".into(),
        agent: "claude".into(),
        label: "터미널에서 하던 일".into(),
        state: state.into(),
        cwd: Some(repo.top().display().to_string()),
        pid: Some(9),
        model: None,
    };
    app.see(vec![node("busy")]);
    app.right_click("session-claude:out");
    app.click("menu-리뷰");
    app.click("menu-자동");
    std::fs::write(repo.top().join("fresh.txt"), "one").unwrap();
    app.see(vec![node("idle")]);
    app.wait(100);
    assert_eq!(reviews.lock().unwrap().0.len(), 1);
    assert_eq!(app.label("claude:out"), "리뷰에서 문제 1개");
    assert_eq!(app.progress("claude:out"), Progress::Doubtful);
    // 완료 명령까지 실패했으면 리뷰보다 그것이 먼저다.
    app.log.lock().unwrap().code = 1;
    app.keys("cmd-t");
    app.text("make check");
    app.keys("enter");
    assert_eq!(app.progress("claude:out"), Progress::Failed);
    assert_eq!(app.label("claude:out"), "완료 확인 실패");
    assert!(
        app.log.lock().unwrap().specs.is_empty(),
        "마음대로 이어받지 않는다"
    );
    // 사람이 눌러 적고, 이어받을지 확인한 뒤에 보낸다.
    app.click("session-claude:out");
    app.click("review-fix");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Confirm);
}

#[gpui::test]
async fn menu_keeps_what_was_typed(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.reviewers(Vec::new());
    app.begin("가", "claude:a");
    app.text("적던 글");
    app.right_click("session-claude:a");
    app.keys("escape");
    assert_eq!(app.typed(), "적던 글");
    app.right_click("session-claude:a");
    app.click("menu-권한");
    app.click("menu-수정 허용");
    assert_eq!(app.typed(), "적던 글");
    app.right_click("session-codex:twin");
    app.keys("escape");
    app.click("session-claude:a");
    assert_eq!(app.typed(), "적던 글", "다른 세션의 메뉴를 열어도 남는다");

    // 새 작업에 적던 글은 다시 열 때 돌아온다.
    app.keys("cmd-n");
    app.text("새로 시킬 일");
    app.right_click("session-claude:a");
    assert_eq!(app.purpose(), Purpose::Menu);
    app.keys("escape cmd-n");
    assert_eq!(app.typed(), "새로 시킬 일");
}

/// 봇에게 보여 준 글과 정해 둔 판단
type Orders = Arc<Mutex<(Vec<String>, Vec<Order>)>>;

fn order(act: keeper::Act, text: &str) -> Order {
    Order {
        act,
        text: text.into(),
        why: "까닭".into(),
        flow: String::new(),
    }
}

impl App {
    /// 앞에서부터 하나씩 정하고, 다 쓰면 끝났다고 한다.
    fn deciders(&mut self, orders: Vec<Order>) -> Orders {
        let kept: Orders = Arc::new(Mutex::new((Vec::new(), orders)));
        let log = kept.clone();
        self.view.update(&mut self.cx, |view, _| {
            view.replace_decide(Arc::new(move |_, _, prompt, _| {
                let mut log = log.lock().unwrap();
                log.0.push(prompt.into());
                Ok(match log.1.is_empty() {
                    true => order(keeper::Act::Done, ""),
                    false => log.1.remove(0),
                })
            }));
        });
        kept
    }

    /// 봇 하나와 쓸 수 있는 모델을 두고 저장소에서 세션을 띄운다.
    fn with_bot(&mut self, repo: &Repo, auto: bool) -> usize {
        self.load_flows(repo, &[]);
        self.reviewers(Vec::new());
        let [(bot, _), ..] = keeper::templates();
        self.library(repo).save_bot(&bot).unwrap();
        self.keys("cmd-shift-b escape");
        let key = self.begin_in(repo, "claude:a");
        self.edit_settings(|s| s.groups.entry("manager".into()).or_default().auto = auto);
        self.right_click("session-claude:a");
        self.click("menu-돌볼 봇");
        self.click("menu-관리 봇");
        self.calls();
        key
    }

    fn deeds(&self) -> Vec<&'static str> {
        let lines = self
            .view
            .read_with(&self.cx, |v, _| v.deed_lines("manager"));
        lines.into_iter().map(|(name, _)| name).collect()
    }

    fn sessions(&self) -> usize {
        self.log.lock().unwrap().specs.len()
    }
}

#[gpui::test]
async fn qa_runs_in_a_new_session_and_goes_back(cx: &mut TestAppContext) {
    let repo = Repo::new("qa-back");
    let mut app = App::open(cx).await;
    app.reviewers(Vec::new());
    let key = app.begin_in(&repo, "claude:a");
    app.right_click("session-claude:a");
    app.click("menu-QA");
    app.click("menu-자동");
    app.click("menu-API 요청");
    app.click("menu-명령까지 허용");
    app.keys("escape escape");
    let plan = app.settings().qas["claude:a"].clone();
    assert_eq!(
        plan.tools,
        [Tool::Http],
        "여럿을 고르는 동안 메뉴가 열려 있다"
    );
    app.calls();

    app.event(key, Update::Idle);
    app.wait(100);
    assert_eq!(app.sessions(), 1, "바뀐 것이 없으면 띄우지 않는다");

    app.event(key, Update::Working);
    std::fs::write(repo.top().join("fresh.txt"), "one").unwrap();
    app.event(key, Update::Idle);
    app.wait(100);
    let spec = app.log.lock().unwrap().specs[1].clone();
    assert_eq!(
        (spec.grant, spec.provider),
        (Grant::Commands, Provider::Claude)
    );
    assert!(spec.prompt.starts_with("QA: 버튼 고치기") && spec.prompt.contains("curl"));
    assert!(spec.prompt.contains("fresh.txt"));
    assert_eq!(app.progress("claude:a"), Progress::Checking);

    let started = |address: &str| Update::Started {
        address: address.into(),
        model: None,
    };
    app.event(1, started("claude:qa"));
    app.event(1, Update::Text("눌러도 그대로임\n문제 있음".into()));
    app.event(1, Update::Idle);
    app.wait(100);
    let calls = app.calls();
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("0 send") && c.contains("눌러도 그대로임")),
        "{calls:?}"
    );
    assert_eq!(app.sessions(), 2, "QA한 세션을 다시 QA하지 않는다");

    // 고친 뒤 다시 써 보고, 또 나오면 멈춘다.
    std::fs::write(repo.top().join("fresh.txt"), "two").unwrap();
    app.event(key, Update::Idle);
    app.wait(100);
    assert_eq!(app.sessions(), 3);
    app.event(2, started("claude:qa2"));
    app.event(2, Update::Text("아직 그대로임\n문제 있음".into()));
    app.calls();
    app.event(2, Update::Idle);
    app.wait(100);
    assert!(!app.calls().iter().any(|c| c.starts_with("0 send")));
    assert_eq!(app.label("claude:a"), "QA에서 문제를 찾음");
    let gone = app
        .view
        .read_with(&app.cx, |v, _| v.record("claude:qa").is_none());
    assert!(gone, "앞의 QA 세션은 쌓아 두지 않는다");
}

impl App {
    /// 저장소에서 QA를 켠 세션이 파일을 바꾸고, QA가 이 답을 한다.
    fn qa_says(&mut self, repo: &Repo, key: usize, tester: usize, change: &str, answer: &str) {
        std::fs::write(repo.top().join("fresh.txt"), change).unwrap();
        self.event(key, Update::Working);
        self.event(key, Update::Idle);
        self.wait(100);
        self.event(tester, Update::Text(answer.into()));
        self.event(tester, Update::Idle);
        self.wait(100);
    }
}

#[gpui::test]
async fn what_passed_in_qa_is_kept_after_a_person_agrees(cx: &mut TestAppContext) {
    let repo = Repo::new("qa-tip");
    let mut app = App::open(cx).await;
    app.reviewers(Vec::new());
    let key = app.begin_in(&repo, "claude:a");
    app.right_click("session-claude:a");
    app.click("menu-QA");
    app.click("menu-자동");
    app.keys("escape escape");
    let place = repo.top().canonicalize().unwrap().display().to_string();
    let tip = |line: &str| format!("해 봄\n[다음 QA에도 쓸 것]\n{line}\n[끝]\n");

    let bad = tip("- 늘 볼 것: 틀림") + "문제 있음";
    app.qa_says(&repo, key, 1, "one", &bad);
    assert!(app.settings().qa_tips.is_empty(), "통과한 것만 묻는다");

    let good = tip("- 실행: npm run dev") + "문제 없음";
    app.qa_says(&repo, key, 2, "two", &good);
    assert_eq!(app.label("claude:a"), "QA 통과");
    assert!(
        app.settings().qa_guides.is_empty(),
        "묻기 전에는 쓰지 않는다"
    );
    app.keys("escape escape cmd-i");
    app.wait(500);
    app.click("ask-0-저장하기");
    assert_eq!(app.settings().qa_guides[&place], "- 실행: npm run dev");
    assert!(!app.sees("ask-0"));

    // 다음 QA는 승인한 안내를 받고, 더한 줄은 앞의 것 뒤에 붙는다.
    let good = tip("- 실행: npm run dev\n- 늘 볼 것: 담은 것이 남음") + "문제 없음";
    app.qa_says(&repo, key, 3, "three", &good);
    let spec = app.log.lock().unwrap().specs[3].clone();
    assert!(
        spec.prompt
            .contains("사람이 승인한 안내\n- 실행: npm run dev")
    );
    app.wait(500);
    app.click("ask-0-고쳐서 저장");
    assert_eq!(app.purpose(), Purpose::Guide);
    assert_eq!(
        app.typed(),
        "- 실행: npm run dev\n- 늘 볼 것: 담은 것이 남음"
    );
    app.keys("enter");
    let guide = app.settings().qa_guides[&place].clone();
    assert_eq!(guide, "- 실행: npm run dev\n- 늘 볼 것: 담은 것이 남음");
    assert!(app.settings().qa_tips[&place].lines.is_empty());

    let other = tip("- 늘 볼 것: 로고") + "문제 없음";
    app.qa_says(&repo, key, 4, "four", &other);
    app.keys("escape escape cmd-i");
    app.wait(500);
    app.click("ask-0-저장하지 않기");
    app.qa_says(&repo, key, 5, "five", &other);
    assert!(
        !app.sees("ask-0"),
        "저장하지 않기로 한 것은 다시 묻지 않는다"
    );
    assert_eq!(app.settings().qa_guides[&place], guide);
}

#[gpui::test]
async fn qa_follows_a_clean_review(cx: &mut TestAppContext) {
    let repo = Repo::new("qa-order");
    let mut app = App::open(cx).await;
    let reviews = app.reviewers(Vec::new());
    let key = app.begin_in(&repo, "claude:a");
    app.right_click("session-claude:a");
    app.click("menu-리뷰");
    app.click("menu-자동");
    app.right_click("session-claude:a");
    app.click("menu-QA");
    app.click("menu-자동");
    app.keys("escape escape");
    std::fs::write(repo.top().join("fresh.txt"), "one").unwrap();
    app.event(key, Update::Idle);
    app.wait(200);
    assert_eq!(reviews.lock().unwrap().0.len(), 1);
    assert_eq!(app.sessions(), 2, "리뷰를 지난 뒤에 띄운다");
    app.event(1, Update::Text("로그인이 필요함\n확인 못 함".into()));
    app.event(1, Update::Idle);
    app.wait(100);
    assert_eq!(
        app.label("claude:a"),
        "QA 결과를 받지 못함",
        "해 보지 못한 것은 통과가 아니다"
    );

    // 도는 동안 세션이 다시 일하면 옛 변경의 QA는 멈춘다.
    app.event(key, Update::Working);
    app.event(key, Update::Idle);
    app.wait(200);
    assert_eq!(app.sessions(), 3);
    app.calls();
    app.event(key, Update::Working);
    app.wait(100);
    assert!(app.calls().iter().any(|c| c.starts_with("2 interrupt")));
}

#[gpui::test]
async fn bot_suggests_and_waits_for_a_click(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-ask");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, false);
    let log = app.deciders(vec![order(keeper::Act::Tell, "테스트도 추가하세요")]);
    app.event(key, Update::Text("버튼만 고침".into()));
    app.event(key, Update::Idle);
    app.wait(100);
    assert!(log.lock().unwrap().0[0].contains("버튼만 고침"));
    assert!(app.calls().is_empty(), "누르기 전에는 보내지 않는다");
    assert_eq!(app.label("claude:a"), "다음 지시를 제안함");
    app.click("care-do");
    assert!(app.calls()[0].contains("테스트도 추가하세요"));
    assert_eq!(app.deeds(), ["보고 받음", "제안함", "지시함"]);
    // 같은 답을 다시 봐도 보고는 한 번이다.
    app.event(key, Update::Working);
    app.event(key, Update::Idle);
    app.wait(100);
    let heard = app.deeds().iter().filter(|d| **d == "보고 받음").count();
    assert_eq!(heard, 1);

    // 시킨 봇과 세션의 횟수가 상세에 보이고, 펼쳐서 말을 본다.
    assert!(app.sees("talk-0"));
    app.click("talk-open");
    app.right_click("session-claude:a");
    app.click("menu-소통 내용 접기");

    // 활동은 종류로 추려 보고 그 세션을 연다.
    app.open_first_bot("bot-tab-활동");
    assert!(app.sees("desk-2"));
    app.click("part-한 일");
    assert!(!app.sees("desk-0"));
    app.keys("left");
    assert!(app.sees("desk-1"), "화살표로도 종류를 바꾼다");
    app.keys("cmd-backspace");
    assert!(app.deeds().len() >= 3, "지난 활동은 지우지 않는다");
    app.keys("enter");
    assert_ne!(app.purpose(), Purpose::Crew, "그 세션을 연다");
}

fn handler(flow: &str) -> Order {
    let mut order = order(keeper::Act::Flow, "결제 테스트가 깨짐");
    order.flow = flow.into();
    order
}

impl App {
    fn link_flow(&mut self, repo: &Repo, flow: &str) {
        let library = self.library(repo);
        let mut bot = library.bots().0.remove(0);
        bot.workflows.insert(flow.into());
        library.save_bot(&bot).unwrap();
        self.load_flows(repo, &[]);
    }
}

#[gpui::test]
async fn bot_starts_the_linked_workflow_and_looks_again(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-flow");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, true);
    app.load_flows(&repo, &[("fix", SOLO), ("other", SOLO)]);
    app.link_flow(&repo, "fix");
    let log = app.deciders(vec![handler("fix"), order(keeper::Act::Done, "고쳐짐")]);
    app.event(key, Update::Text("테스트가 깨진 채 끝냄".into()));
    app.event(key, Update::Idle);
    app.wait(200);
    let asked = log.lock().unwrap().0[0].clone();
    assert!(asked.contains("- fix:"), "{asked}");
    assert!(!asked.contains("- other:"), "연결한 것만 보인다");
    assert_eq!(app.sessions(), 2, "{}", app.warning());
    let spec = app.log.lock().unwrap().specs.last().unwrap().clone();
    assert!(
        spec.prompt.contains("결제 테스트가 깨짐"),
        "{}",
        spec.prompt
    );
    assert!(
        app.label("claude:a").contains("진행 중"),
        "{}",
        app.label("claude:a")
    );
    assert!(app.calls().is_empty(), "원래 세션에는 보내지 않는다");
    // 끝나면 결과를 보고 다시 판단한다.
    app.answer(1);
    app.now();
    app.now();
    let log = log.lock().unwrap().0.clone();
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(log[1].contains("워크플로우"), "{}", log[1]);
}

#[gpui::test]
async fn bot_offers_the_workflow_when_it_may_not_act_alone(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-flow-ask");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, false);
    app.load_flows(&repo, &[("fix", SOLO)]);
    app.link_flow(&repo, "fix");
    app.deciders(vec![handler("fix")]);
    app.event(key, Update::Text("깨짐".into()));
    app.event(key, Update::Idle);
    app.wait(200);
    assert_eq!(app.sessions(), 1, "누르기 전에는 시작하지 않는다");
    assert!(app.label("claude:a").starts_with("워크플로우를 제안함"));
    app.click("care-do");
    app.wait(200);
    assert_eq!(app.sessions(), 2, "{}", app.warning());
}

#[gpui::test]
async fn bot_cannot_start_what_is_not_linked_or_elsewhere(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-flow-far");
    let far = Repo::new("bot-flow-other");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, true);
    app.load_flows(&repo, &[("fix", SOLO), ("far", SOLO)]);
    app.link_flow(&repo, "far");
    let library = app.library(&repo);
    let mut flows = library.flows().0;
    let flow = flows.iter_mut().find(|f| f.id == "far").unwrap();
    flow.folder = far.top().to_owned();
    library.save(flow).unwrap();
    app.load_flows(&repo, &[]);
    let log = app.deciders(vec![handler("far"), handler("fix")]);
    for _ in 0..2 {
        app.event(key, Update::Text("깨짐".into()));
        app.event(key, Update::Idle);
        app.wait(300);
        assert_eq!(app.sessions(), 1, "사람에게 넘긴다");
        app.event(key, Update::Working);
    }
    let asked = log.lock().unwrap().0.clone();
    assert_eq!(asked.len(), 2);
    assert!(!asked[0].contains("- far:"), "다른 저장소의 것은 안 보인다");
}

#[gpui::test]
async fn workflows_are_linked_to_a_bot_by_pressing(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-flow-link");
    let mut app = App::open(cx).await;
    app.with_bot(&repo, false);
    app.load_flows(&repo, &[("fix", SOLO)]);
    let linked = |app: &App| app.library(&repo).bots().0[0].workflows.contains("fix");
    app.keys("escape escape cmd-r");
    app.click("flow-bots");
    app.click("tune-관리 봇");
    assert!(linked(&app), "{}", app.warning());
    app.keys("escape escape");
    app.open_first_bot("bot-tab-설정");
    app.click("bot-문제가 생기면 쓸 워크플로우");
    let name = app
        .view
        .read_with(&app.cx, |v, _| v.workflows()[0].name.clone());
    app.click(Box::leak(format!("menu-{name}").into_boxed_str()));
    assert!(!linked(&app), "{}", app.warning());
}

#[gpui::test]
async fn bot_stops_after_three_orders(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-auto");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, true);
    let tell = || order(keeper::Act::Tell, "더 하세요");
    app.deciders((0..5).map(|_| tell()).collect());
    app.event(key, Update::Text("일함".into()));
    for _ in 0..5 {
        app.event(key, Update::Idle);
        app.wait(100);
    }
    assert_eq!(app.calls().len(), 3, "끝없이 시키지 않는다");
    assert!(app.warning().contains("3번"), "{}", app.warning());
    // 사람이 말을 걸면 새로 센다.
    app.keys("escape escape");
    app.click("session-claude:a");
    app.text("계속");
    app.keys("enter");
    app.calls();
    app.deciders(vec![tell()]);
    app.event(key, Update::Idle);
    app.wait(100);
    assert_eq!(app.calls().len(), 1);
}

#[gpui::test]
async fn bot_opens_a_session_within_the_grant(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-job");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, true);
    let mut bot = app.library(&repo).bots().0.remove(0);
    bot.grant = Grant::Full;
    app.library(&repo).save_bot(&bot).unwrap();
    app.keys("escape escape cmd-shift-b escape");
    let log = app.deciders(vec![order(keeper::Act::Job, "문서 고치기")]);
    let asked = app.inspectors(vec![verdict(Mark::Pass)]);
    app.event(key, Update::Text("끝".into()));
    app.event(key, Update::Idle);
    app.wait(100);
    assert_eq!(app.sessions(), 2);
    let spec = app.log.lock().unwrap().specs[1].clone();
    assert_eq!(spec.grant, Grant::Ask, "원래 세션의 권한을 넘지 않는다");
    assert!(spec.prompt.starts_with("문서 고치기"));
    app.event(
        1,
        Update::Started {
            address: "claude:hand".into(),
            model: None,
        },
    );
    app.calls();
    app.event(1, Update::Text("고침\n기억: 문서는 docs에 있음".into()));
    app.event(1, Update::Idle);
    app.wait(100);
    assert_eq!(
        log.lock().unwrap().0.len(),
        1,
        "봇이 띄운 세션은 봇이 돌보지 않는다"
    );
    assert_eq!(asked.lock().unwrap().0.len(), 1, "다른 모델이 확인한다");
    assert_eq!(app.label("claude:hand"), "완료 기준 확인됨");
    assert!(app.calls().is_empty(), "다음 순번에 전한다");
    app.now();
    let calls = app.calls();
    let told = calls.iter().filter(|c| c.starts_with("0 send"));
    assert_eq!(told.count(), 1, "결과를 돌려준다: {calls:?}");
    app.event(key, Update::Idle);
    app.now();
    assert!(app.calls().is_empty(), "두 번 보내지 않는다");
    let found = app.library(&repo).memories("manager").unwrap().remove(0);
    assert_eq!(found.status, memory::Status::Candidate);
}

#[gpui::test]
async fn bots_are_made_changed_and_removed_in_the_app(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-page");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    app.click("봇");
    assert_eq!(app.purpose(), Purpose::Crew);
    app.click("template-1");
    app.click("bot-이름");
    app.keys("cmd-a");
    app.text("화면 봇");
    app.keys("enter");
    app.row(16);
    app.click("bot-직접 일할 때의 권한");
    app.row(14);
    app.click("bot-모델");
    let bot = app.library(&repo).bots().0.remove(0);
    assert_eq!((bot.name.as_str(), bot.grant), ("화면 봇", Grant::Edits));
    assert_eq!(bot.model.as_deref(), Some("opus"));

    app.row(6);
    app.click("bot-맡은 세션");
    app.keys("enter");
    app.keys("escape");
    let folders = app.settings().groups["qa"].folders.clone();
    assert_eq!(folders.len(), 1);

    // 할 일을 적으면 봇의 모델과 권한으로 시작한다.
    app.edit_settings(|s| s.recent_folders = vec![repo.top().display().to_string()]);
    app.text("장바구니 써 보기");
    app.keys("enter enter");
    let spec = app.log.lock().unwrap().specs[0].clone();
    assert_eq!(
        (spec.model.as_deref(), spec.grant),
        (Some("opus"), Grant::Edits)
    );
    assert!(spec.prompt.starts_with("장바구니 써 보기") && spec.prompt.contains("화면 봇"));

    app.keys("escape escape cmd-shift-b cmd-backspace");
    app.text("삭제");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Crew);
    assert!(app.library(&repo).bots().0.is_empty());
    assert!(app.settings().groups.is_empty());
}

#[gpui::test]
async fn a_bot_gets_a_soul_and_a_face(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-soul");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    app.click("봇");
    app.click("template-4");
    app.keys("escape");
    app.click("bot-성격");
    // 채워 둔 예시를 그대로 저장하면 적지 않은 것이다.
    app.click("field-저장");
    let bot = |app: &App| app.library(&repo).bots().0.remove(0);
    assert_eq!(bot(&app).soul, "");

    app.click("bot-성격");
    app.keys("cmd-a");
    app.text("느긋한 정원사");
    app.click("field-저장");
    assert_eq!(bot(&app).soul, "느긋한 정원사");

    let icon = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/Jihwi.icns");
    app.library(&repo)
        .set_avatar("bot", std::path::Path::new(icon))
        .unwrap();
    app.now();
    app.click("avatar-reset");
    assert_eq!(bot(&app).avatar, None);

    // 카드는 옆으로도 옮긴다.
    app.keys("escape");
    app.click("press-새 봇");
    app.click("template-1");
    app.keys("escape");
    assert!(app.cx.debug_bounds("crew-QA 봇").is_some());
    app.keys("left left enter");
    app.click("bot-tab-설정");
    assert!(app.cx.debug_bounds("bot-성격").is_some());
}

#[gpui::test]
async fn bot_only_suggests_to_a_session_outside(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-outside");
    let mut app = App::open(cx).await;
    app.with_bot(&repo, true);
    app.edit_settings(|s| {
        let group = s.groups.get_mut("manager").unwrap();
        group.sessions.insert("claude:out".into());
    });
    let log = app.deciders(vec![order(keeper::Act::Tell, "테스트도 추가하세요")]);
    for answer in ["u1", "u2"] {
        let vital = Vital {
            answer: Some(answer.into()),
            ..Vital::default()
        };
        app.view.update(&mut app.cx, |v, _| {
            v.vitals = [("claude:out".to_owned(), vital)].into();
        });
        app.see(vec![idle("claude:out", 5)]);
        app.wait(100);
    }
    assert!(log.lock().unwrap().0[0].contains("지난 답"));
    assert!(
        app.calls().is_empty(),
        "켜 두어도 밖의 세션에는 보내지 않는다"
    );
    app.keys("escape escape");
    app.click("session-claude:out");
    app.click("care-do");
    assert_eq!(app.typed(), "테스트도 추가하세요", "사람이 보고 보낸다");
}

type Asked = Arc<Mutex<(Vec<String>, Vec<errand::Verdict>)>>;

fn verdict(mark: Mark) -> errand::Verdict {
    errand::Verdict {
        items: vec![Item {
            what: "문서가 있음".into(),
            mark,
            proof: "docs/a.md를 봄".into(),
        }],
    }
}

/// 봇에게 맡길 일 하나
fn chore(repo: &Repo, key: &str) -> Task {
    Task {
        key: key.into(),
        bot: "manager".into(),
        goal: "문서 고치기".into(),
        done_when: "docs/a.md가 있음".into(),
        folder: repo.top().to_owned(),
        grant: Grant::Edits,
        back: None,
    }
}

impl App {
    /// 완료 기준을 차례로 판정한다. 다 쓰면 통과다.
    fn inspectors(&mut self, verdicts: Vec<errand::Verdict>) -> Asked {
        let kept: Asked = Arc::new(Mutex::new((Vec::new(), verdicts)));
        let log = kept.clone();
        self.view.update(&mut self.cx, |view, _| {
            view.replace_inspect(Arc::new(move |_, _, prompt, _| {
                let mut log = log.lock().unwrap();
                log.0.push(prompt.into());
                Ok(match log.1.is_empty() {
                    true => verdict(Mark::Pass),
                    false => log.1.remove(0),
                })
            }));
        });
        kept
    }

    /// 지금 시각으로 한 번 돈다.
    fn now(&mut self) {
        self.view.update(&mut self.cx, |view, cx| {
            view.flow_tick(&jiff::Zoned::now(), cx)
        });
        self.cx.run_until_parked();
        self.wait(50);
    }

    fn errands(&self) -> Vec<Errand> {
        self.view.read_with(&self.cx, |v, _| v.errands().to_vec())
    }

    fn journal(&self, repo: &Repo) -> Journal {
        Journal::open(&repo.0.join("runs.sqlite")).unwrap()
    }

    /// 봇 화면의 그 줄까지 내려간다.
    fn row(&mut self, at: usize) {
        for _ in 0..20 {
            self.keys("up");
        }
        for _ in 0..at {
            self.keys("down");
        }
    }

    /// 목록에서 첫 봇의 한 쪽을 연다.
    fn open_first_bot(&mut self, tab: &'static str) {
        if self.purpose() != Purpose::Crew {
            self.click("봇");
        }
        self.keys("enter");
        self.click(tab);
    }

    fn sees(&mut self, name: &'static str) -> bool {
        self.cx.debug_bounds(name).is_some()
    }

    /// 봇에게 일을 하나 맡기고 세션을 띄운다.
    fn give(&mut self, repo: &Repo, verdicts: Vec<errand::Verdict>) -> Asked {
        self.load_flows(repo, &[]);
        self.reviewers(Vec::new());
        let asked = self.inspectors(verdicts);
        let [(bot, _), ..] = keeper::templates();
        self.library(repo).save_bot(&bot).unwrap();
        let now = jiff::Timestamp::now().as_second();
        self.journal(repo)
            .add_errand(&chore(repo, "a"), now)
            .unwrap();
        self.keys("cmd-shift-b escape");
        self.now();
        // 장부를 다시 읽은 다음 순번에 시작한다.
        self.now();
        if self.started() == 0 {
            return asked;
        }
        assert_eq!(self.sessions(), 1);
        self.event(
            0,
            Update::Started {
                address: "claude:hand".into(),
                model: None,
            },
        );
        self.calls();
        asked
    }

    fn reply(&mut self, text: &str) {
        self.event(0, Update::Working);
        self.event(0, Update::Text(text.into()));
        self.event(0, Update::Idle);
        self.wait(100);
    }
}

#[gpui::test]
async fn a_failed_errand_goes_back_until_a_person_is_needed(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-fail");
    let mut app = App::open(cx).await;
    let asked = app.give(&repo, vec![verdict(Mark::Fail); 3]);
    app.reply("다 했습니다");
    assert!(asked.lock().unwrap().0[0].contains("docs/a.md가 있음"));
    let calls = app.calls();
    assert!(calls[0].contains("아직 끝나지 않았습니다"), "{calls:?}");
    assert_eq!(app.errands()[0].attempts, 2);
    app.reply("고쳤습니다");
    assert_eq!(app.calls().len(), 1);
    app.reply("또 고쳤습니다");
    assert!(app.calls().is_empty(), "세 번 뒤에는 사람에게 넘긴다");
    assert_eq!(app.errands()[0].status, Status::Person);
    assert_eq!(app.label("claude:hand"), "사람이 정해야 함");
    app.now();
    assert_eq!(app.sessions(), 1, "사람이 정하기 전에는 다시 하지 않는다");

    // 사람이 이어서 시킨 것도 같은 기준으로 확인한다.
    app.reply("사람이 알려 준 대로 고쳤습니다");
    assert_eq!(app.errands()[0].status, Status::Done);
    assert_eq!(app.label("claude:hand"), "완료 기준 확인됨");
    app.event(0, Update::Working);
    app.event(0, Update::Idle);
    assert_eq!(app.errands()[0].status, Status::Done);
    assert_eq!(
        app.deeds(),
        [
            "일을 맡음",
            "일을 시작함",
            "다시 함",
            "다시 함",
            "사람에게 물음",
            "일을 끝냄"
        ]
    );
    let lines = app.view.read_with(&app.cx, |v, _| v.deed_lines("manager"));
    assert_eq!(lines[1].1, "claude:hand", "주소가 정해지면 활동도 따라간다");
}

#[gpui::test]
async fn what_nobody_could_check_waits_for_a_person(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-unknown");
    let mut app = App::open(cx).await;
    app.give(&repo, vec![verdict(Mark::Unknown)]);
    app.reply("다 했습니다");
    assert!(app.calls().is_empty(), "추측으로 돌려보내지 않는다");
    assert_eq!(app.errands()[0].status, Status::Person);

    app.open_first_bot("bot-tab-일");
    app.click("desk-0-완료로 하기");
    let done = app.errands().remove(0);
    assert_eq!(
        (done.status, done.note.as_str()),
        (Status::Done, "사람이 받아들임")
    );
    app.click("desk-0-기록 지우기");
    assert!(app.errands().is_empty());
}

#[gpui::test]
async fn the_app_runs_the_command_of_the_bot_and_shows_what_ran(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-check");
    let mut app = App::open(cx).await;
    let asked = app.give(&repo, vec![verdict(Mark::Unknown)]);
    let ran = Runs {
        list: vec![Ran {
            command: "node measure.js 375".into(),
            output: "scrollWidth 375".into(),
            end: End::Good,
            stale: false,
        }],
        cut: false,
    };
    app.view.update(&mut app.cx, |v, _| {
        v.replace_runs(Arc::new(move |address| {
            assert_eq!(address, "claude:hand");
            Ok(ran.clone())
        }));
    });
    // 밖으로 내보내는 명령은 받지 않고 적던 것을 남긴다.
    app.open_first_bot("bot-tab-설정");
    app.row(5);
    app.click("bot-확인 명령");
    app.text("git push");
    app.keys("enter");
    app.keys("escape");
    assert!(app.view.read_with(&app.cx, |v, _| v.warning().is_none()));
    app.row(5);
    app.click("bot-확인 명령");
    app.text("git push");
    app.keys("enter");
    assert_eq!(app.library(&repo).bots().0[0].check, "");
    assert!(app.cx.debug_bounds("field-warning").is_some());
    assert!(app.cx.debug_bounds("line-warning").is_none(), "한 곳에만");
    app.keys("cmd-a");
    app.text("test -f done.txt");
    app.keys("enter");
    assert_eq!(app.library(&repo).bots().0[0].check, "test -f done.txt");
    assert!(app.view.read_with(&app.cx, |v, _| v.warning().is_none()));

    let settle = |app: &mut App| {
        app.wait(300);
    };
    app.log.lock().unwrap().code = 1;
    app.reply("다 했습니다");
    settle(&mut app);
    let calls = app.calls();
    assert!(
        calls[0].contains("완료 명령을 직접 실행했는데 실패"),
        "{calls:?}"
    );
    assert!(
        asked.lock().unwrap().0.is_empty(),
        "실패한 채로 판정하지 않는다"
    );

    app.log.lock().unwrap().code = 0;
    app.reply("고쳤습니다");
    settle(&mut app);
    let prompt = asked.lock().unwrap().0[0].clone();
    for part in [
        "$ test -f done.txt\n종료 코드 0",
        "node measure.js 375",
        "scrollWidth 375",
        "명령 1개 가운데 push, deploy, publish, pay가 든 것: 없음",
        "일을 시작한 뒤 생긴 커밋: 0개. 연결된 원격 저장소 없음",
    ] {
        assert!(prompt.contains(part), "{part} 없음\n{prompt}");
    }
    assert_eq!(app.errands()[0].status, Status::Person);

    // 세션을 다시 시키지 않고, 바꾼 명령으로 다시 확인한다.
    app.calls();
    app.click("bot-tab-일");
    app.click("desk-0-결과만 다시 확인");
    settle(&mut app);
    assert_eq!(app.errands()[0].status, Status::Done);
    assert_eq!(asked.lock().unwrap().0.len(), 2);
    assert!(app.calls().is_empty());
}

/// 앱을 다시 켜면 일을 마친 세션은 앱에 붙어 있지 않다.
#[gpui::test]
async fn an_errand_of_a_closed_session_is_checked_again(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-closed");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    app.reviewers(Vec::new());
    let asked = app.inspectors(vec![verdict(Mark::Fail), verdict(Mark::Pass)]);
    let mut bot = keeper::templates()[0].0.clone();
    bot.check = "test -f done.txt".into();
    app.library(&repo).save_bot(&bot).unwrap();
    let journal = app.journal(&repo);
    let now = jiff::Timestamp::now().as_second();
    journal.add_errand(&chore(&repo, "a"), now).unwrap();
    let owner = "claude:closed";
    let id = journal.errands(9).unwrap()[0].id;
    journal.claim_errand(id, owner, now).unwrap();
    journal.stop_errand(id, owner, "확인 못 함").unwrap();
    let hands = bot.id.clone();
    app.edit_settings(|s| {
        s.hands.insert(owner.into(), hands);
    });
    app.view.update(&mut app.cx, |v, cx| {
        v.set_facts(vec![external(owner, 5)], cx)
    });
    app.now();
    app.open_first_bot("bot-tab-일");

    let again = |app: &mut App, code: i32| {
        app.log.lock().unwrap().code = code;
        app.click("desk-0-결과만 다시 확인");
        app.wait(300);
        app.errands()[0].clone()
    };
    let busy = again(&mut app, 0);
    assert_eq!(busy.note, "확인 못 함", "일하는 중이면 기다린다");
    let mut rest = external(owner, 5);
    if let Fact::Node { state, .. } = &mut rest {
        *state = "idle".into();
    }
    app.view
        .update(&mut app.cx, |v, cx| v.set_facts(vec![rest], cx));

    let failed = again(&mut app, 1);
    assert_eq!(failed.status, Status::Person);
    assert!(failed.note.contains("test -f done.txt"), "{}", failed.note);
    assert!(asked.lock().unwrap().0.is_empty());

    let failed = again(&mut app, 0);
    assert_eq!(failed.status, Status::Person);
    assert!(asked.lock().unwrap().0[0].contains("지난 답"));

    let done = again(&mut app, 0);
    assert_eq!((done.status, done.attempts), (Status::Done, 1));
    assert_eq!(app.sessions(), 0, "세션을 새로 띄우지 않는다");
}

#[gpui::test]
async fn a_field_shows_only_its_own_warning(cx: &mut TestAppContext) {
    let repo = Repo::new("field-warning");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let bot = keeper::templates()[0].0.clone();
    app.library(&repo).save_bot(&bot).unwrap();
    app.open_first_bot("bot-tab-설정");
    let broken = repo.0.join("broken.json");
    std::fs::write(&broken, "{").unwrap();
    app.view.update(&mut app.cx, |v, _| v.load_settings(broken));
    app.click("bot-이름");
    assert!(app.view.read_with(&app.cx, |v, _| v.warning().is_some()));
    assert!(app.cx.debug_bounds("field-warning").is_none());
    assert!(app.cx.debug_bounds("line-warning").is_some());
    app.keys("cmd-a backspace enter");
    assert!(app.cx.debug_bounds("field-warning").is_some());
    assert!(app.cx.debug_bounds("line-warning").is_none());
}

#[gpui::test]
async fn a_renamed_bot_does_not_number_the_next_name(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-name");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let mut old = keeper::templates()[4].0.clone();
    old.name = "이름 바꾼 봇".into();
    app.library(&repo).save_bot(&old).unwrap();
    app.keys("cmd-shift-b");
    for name in ["새 봇", "새 봇 2"] {
        app.click("press-새 봇");
        app.click("template-4");
        app.keys("escape escape");
        let bots = app.library(&repo).bots().0;
        assert!(bots.iter().any(|b| b.name == name), "{name} 없음");
    }
    let ids: std::collections::BTreeSet<_> = app
        .library(&repo)
        .bots()
        .0
        .into_iter()
        .map(|b| b.id)
        .collect();
    assert_eq!(ids.len(), 3);
}

#[gpui::test]
async fn an_errand_can_be_dropped_and_given_again(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-drop");
    let mut app = App::open(cx).await;
    let asked = app.give(&repo, Vec::new());
    app.event(0, Update::Working);
    app.click("봇");
    app.keys("enter right enter");
    assert_eq!(app.errands()[0].status, Status::Dropped);
    let calls = app.calls();
    assert_eq!(calls.len(), 1, "도는 세션을 멈춘다: {calls:?}");
    app.event(0, Update::Idle);
    app.wait(100);
    assert!(
        asked.lock().unwrap().0.is_empty(),
        "그만둔 일은 확인하지 않는다"
    );

    app.click("desk-0-처음부터 다시 시키기");
    assert_eq!(app.sessions(), 2);
    let spec = app.log.lock().unwrap().specs[1].clone();
    assert_eq!(spec.grant, Grant::Edits);
    assert_eq!(app.errands()[0].attempts, 1);
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Crew, "봇 설정으로 돌아간다");
}

#[gpui::test]
async fn a_lost_errand_moves_to_a_new_session(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-lost");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let [(bot, _), ..] = keeper::templates();
    app.library(&repo).save_bot(&bot).unwrap();
    let journal = app.journal(&repo);
    let id = journal.add_errand(&chore(&repo, "a"), 0).unwrap().unwrap();
    assert!(journal.add_errand(&chore(&repo, "a"), 0).unwrap().is_none());
    journal.claim_errand(id, "claude:gone", 0).unwrap();
    app.keys("cmd-shift-b escape");
    app.now();
    app.now();
    assert_eq!(app.sessions(), 1);
    let spec = app.log.lock().unwrap().specs[0].clone();
    assert!(
        spec.prompt.contains("맡은 세션이 사라짐"),
        "{}",
        spec.prompt
    );
    assert_eq!(app.errands()[0].attempts, 2);
    app.now();
    assert_eq!(app.sessions(), 1, "맡은 세션이 있으면 또 띄우지 않는다");

    app.event(0, Update::Broken("로그인이 풀림".into()));
    app.now();
    assert_eq!(app.sessions(), 2);
    let spec = app.log.lock().unwrap().specs[1].clone();
    assert!(spec.prompt.contains("로그인이 풀림"), "{}", spec.prompt);
}

#[gpui::test]
async fn a_check_lost_by_a_restart_runs_again(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-restart");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let asked = app.inspectors(Vec::new());
    let journal = app.journal(&repo);
    let now = jiff::Timestamp::now().as_second();
    let id = journal
        .add_errand(&chore(&repo, "a"), now)
        .unwrap()
        .unwrap();
    journal.claim_errand(id, "claude:a", now).unwrap();
    app.edit_settings(|s| {
        s.hands.insert("claude:a".into(), "manager".into());
    });
    let old = kept("claude:a", Some("h"), true);
    let (spec, log) = (old.spec.clone(), app.log.clone());
    app.restart_with(vec![old], move |_| {
        let mut base = Record::new(spec.clone(), "claude:a".into());
        base.state = State::Idle;
        base.lines.push(Line::Agent("앞서 끝냄".into()));
        let back = serde_json::json!({"base": base, "missed": Vec::<Update>::new()});
        Found::Live(
            Box::new(Mock(0, log.clone())),
            serde_json::from_value(back).unwrap(),
        )
    });
    app.now();
    app.now();
    assert_eq!(asked.lock().unwrap().0.len(), 1);
    assert_eq!(app.errands()[0].status, Status::Done);
}

#[gpui::test]
async fn a_scheduled_errand_runs_once_and_never_piles_up(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-cron");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    app.reviewers(Vec::new());
    app.inspectors(Vec::new());
    app.edit_settings(|s| s.recent_folders = vec![repo.top().display().to_string()]);
    app.click("봇");
    app.click("template-3");
    app.row(13);
    app.click("bot-저절로 시작");
    assert!(app.warning().contains("먼저 정하세요"), "{}", app.warning());
    app.row(10);
    app.click("bot-매번 할 일");
    app.keys("cmd-a");
    app.text("어제 바뀐 것 정리");
    app.keys("enter");
    app.row(11);
    app.click("bot-일할 폴더");
    app.keys("enter");
    app.row(12);
    app.click("bot-시작할 때");
    app.keys("cmd-a");
    app.text("아무 때나");
    app.keys("enter");
    assert!(app.warning().contains("매일 9:00"), "{}", app.warning());
    app.keys("cmd-a");
    app.text("매일 9:00");
    app.keys("enter");
    app.row(13);
    app.click("bot-저절로 시작");
    let bot = app.library(&repo).bots().0.remove(0);
    assert!(bot.on, "{}", app.warning());
    assert_eq!(bot.folder, Some(repo.top()));

    app.tick("2027-01-05T08:59:00");
    let before = app.sessions();
    app.tick("2027-01-06T08:59:00");
    app.tick("2027-01-06T09:00:00");
    app.tick("2027-01-06T09:00:01");
    assert_eq!(app.sessions(), before.max(1), "앞의 일이 남아 거른다");
    let spec = app.log.lock().unwrap().specs[0].clone();
    assert!(spec.prompt.starts_with("어제 바뀐 것 정리"));
    assert_eq!(spec.grant, bot.grant);
    assert_eq!(app.errands().len(), 1);

    app.click("bot-저절로 시작");
    app.say(0, "정리함");
    app.wait(100);
    assert_eq!(app.errands()[0].status, Status::Done);
    app.tick("2027-01-07T09:00:00");
    assert_eq!(app.errands().len(), 1, "끄면 시작하지 않는다");
}

#[gpui::test]
async fn a_person_decides_what_a_bot_remembers(cx: &mut TestAppContext) {
    let repo = Repo::new("errand-memory");
    let mut app = App::open(cx).await;
    app.give(&repo, Vec::new());
    app.reply("끝\n기억: 문서는 docs에 있음\n기억: 배포는 make ship");
    assert_eq!(app.library(&repo).memory("manager"), "");
    app.open_first_bot("bot-tab-기억");
    app.click("desk-0-기억하기");
    app.click("desk-0-기억하지 않기");
    let memory = app.library(&repo).memory("manager");
    assert_eq!(memory.lines().count(), 1, "{memory}");
    app.text("테스트는 make test로 돌림");
    app.keys("enter");
    let memory = app.library(&repo).memory("manager");
    assert!(
        memory.contains("make test"),
        "사람이 적은 것은 바로 쓴다: {memory}"
    );
    app.text("password=hunter2hunter2");
    app.keys("enter");
    assert!(!app.library(&repo).memory("manager").contains("hunter2"));
    assert!(!app.warning().is_empty());
}

#[gpui::test]
async fn a_bot_is_edited_in_its_own_row(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-inline");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    app.click("봇");
    app.click("template-0");
    let bot = |app: &App| app.library(&repo).bots().0.remove(0);
    app.click("bot-이름");
    app.keys("cmd-a");
    app.text("정리 봇");
    app.click("field-취소");
    assert_eq!(bot(&app).name, "관리 봇");
    app.click("bot-이름");
    app.keys("cmd-a");
    app.text("정리 봇");
    app.click("field-저장");
    assert_eq!(bot(&app).name, "정리 봇");

    // 다른 줄을 눌러도 적던 것이 사라지지 않는다.
    app.click("bot-역할");
    app.keys("cmd-a");
    app.text("문서를 본다");
    app.click("bot-이름");
    assert_eq!(bot(&app).role, "문서를 본다");
    app.keys("cmd-a backspace");
    app.click("bot-역할");
    assert_eq!(bot(&app).name, "정리 봇", "빈 이름은 저장하지 않는다");
    assert!(app.warning().contains("이름"), "{}", app.warning());
    app.keys("escape");

    // 때를 열었다가 그냥 나가도 그대로다.
    let mut set = bot(&app);
    set.cron = Some("0 9 * * *".into());
    app.library(&repo).save_bot(&set).unwrap();
    app.now();
    app.row(12);
    app.click("bot-시작할 때");
    assert_eq!(app.typed(), "매일 오전 9:00");
    app.keys("enter");
    assert_eq!(bot(&app).cron.as_deref(), Some("0 9 * * *"));
}

#[gpui::test]
async fn bots_are_on_the_map_with_their_sessions(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-map");
    let mut app = App::open(cx).await;
    app.with_bot(&repo, false);
    app.click("세션 지도");
    app.now();
    app.wait(300);
    const BOT: &str = "jihwi-bot:manager";
    assert_eq!(app.label(BOT), "세션 1개 돌봄");
    assert_eq!(app.selected(), "claude:a", "봇이 저절로 골라지지 않는다");
    app.click("node-jihwi-bot:manager");
    assert_eq!(app.selected(), BOT);
    app.keys("cmd-e");
    app.keys("cmd-backspace");
    app.keys("cmd-shift-l");
    assert_eq!(app.purpose(), Purpose::Find, "봇은 끝내거나 미루지 않는다");
    app.keys("enter");
    assert_eq!(app.purpose(), Purpose::Crew);
    app.keys("escape");
    assert!(app.sees("press-새 봇"), "봇 하나에서 나가면 목록으로 간다");
    app.keys("escape");
    app.right_click("node-jihwi-bot:manager");
    app.click("menu-맡은 일");
    assert_eq!(app.purpose(), Purpose::Crew);
    assert!(app.cx.debug_bounds("desk-back").is_some());
}

#[gpui::test]
async fn a_bot_shows_its_own_work_on_the_map(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-map-work");
    let mut app = App::open(cx).await;
    app.give(&repo, vec![verdict(Mark::Unknown)]);
    app.now();
    const BOT: &str = "jihwi-bot:manager";
    assert_eq!(app.label(BOT), "직접 일하는 중");
    assert_eq!(app.progress(BOT), Progress::Working);
    app.reply("다 했습니다");
    app.now();
    assert_eq!(app.label(BOT), "사람이 정할 일 1개");
    assert_eq!(app.progress(BOT), Progress::Waiting);
}

#[gpui::test]
async fn an_approval_is_answered_on_its_card(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.ask(0, "r1", None);
    app.wait(500);
    app.click("press-허용");
    app.ask(0, "r2", None);
    // 막 바뀐 요청은 읽을 틈이 지나야 답할 수 있다.
    app.click("press-거부");
    assert_eq!(app.calls(), ["0 answer r1 true"]);
    app.wait(500);
    app.click("press-거부");
    app.ask(0, "r3", Some("rm"));
    app.wait(500);
    app.click("press-허용");
    assert_eq!(app.calls(), ["0 answer r2 false"], "낱말을 적어야 허용한다");
    app.text("rm");
    app.click("press-허용");
    assert_eq!(app.calls().last().unwrap(), "0 answer r3 true");
    app.text("이어서");
    app.keys("enter");
    assert!(app.calls().last().unwrap().contains("이어서"));
}

#[gpui::test]
async fn a_waiting_session_is_answered_with_the_mouse(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.ask(0, "r", None);
    app.keys("escape cmd-i");
    app.wait(500);
    assert_eq!(app.purpose(), Purpose::Inbox);
    app.click("ask-0-허용");
    assert_eq!(app.calls(), ["0 answer r true"]);
    app.keys("cmd-n");
    assert_eq!(
        app.purpose(),
        Purpose::Compose,
        "입력칸이 돌아와 키가 듣는다"
    );
}

#[gpui::test]
async fn a_dialog_is_answered_with_the_mouse(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.keys("cmd-backspace");
    app.wait(200);
    app.click("press-취소");
    assert_ne!(app.purpose(), Purpose::Confirm);
    app.keys("cmd-backspace");
    app.wait(200);
    app.click("press-지우기");
    assert!(app.jobs().is_empty(), "낱말을 적어야 지운다");
    app.text("삭제");
    app.click("press-지우기");
    assert_eq!(
        app.jobs(),
        [Job::Delete {
            address: "claude:a".into()
        }]
    );
}

#[gpui::test]
async fn asking_about_everything_lives_in_the_bots_screen(cx: &mut TestAppContext) {
    let repo = Repo::new("bots-ask");
    let mut app = App::open(cx).await;
    app.with_bot(&repo, true);
    let id = app.begin("테스트 세션", "claude:target");
    app.event(id, Update::Idle);
    app.keys("escape escape cmd-shift-b");
    assert_eq!(app.purpose(), Purpose::Crew);
    app.click("press-전체에 묻기");
    assert_eq!(app.purpose(), Purpose::Bot);
    // 지도가 없어도 보낼 세션을 눌러서 고른다.
    app.click("bot-target-0");
    app.text("안녕");
    app.keys("enter");
    assert_eq!(app.calls(), ["0 send 안녕"]);
    app.keys("tab");
    assert_eq!(app.purpose(), Purpose::Crew, "tab은 봇 목록으로 간다");
    app.keys("tab");
    assert_eq!(app.purpose(), Purpose::Bot, "목록에서는 다시 전체에 묻는다");
    app.click("desk-back");
    app.click("press-새 봇");
    assert_eq!(app.purpose(), Purpose::Crew);
    app.keys("escape escape");
    assert_eq!(app.purpose(), Purpose::Find);
}

#[gpui::test]
async fn cancel_closes_a_dialog_at_once(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let id = app.begin("가", "claude:a");
    app.keys("cmd-backspace");
    app.text("삭");
    app.click("press-취소");
    assert_ne!(app.purpose(), Purpose::Confirm);
    app.event(id, Update::Idle);
    app.keys("cmd-t");
    app.text("make test");
    app.keys("escape");
    assert_ne!(app.purpose(), Purpose::Check);
    assert_eq!(app.view.read_with(&app.cx, |v, cx| v.input_text(cx)), "");
}

#[gpui::test]
async fn the_word_for_one_request_does_not_allow_another(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.begin("나", "claude:b");
    app.ask(0, "a", Some("rm"));
    app.ask(1, "b", Some("rm"));
    app.keys("escape cmd-i");
    app.text("rm");
    app.keys("down");
    app.wait(500);
    app.keys("cmd-y");
    assert!(app.calls().is_empty());
    app.text("rm");
    app.keys("cmd-y");
    let first = app.calls();
    assert_eq!(first.len(), 1, "{first:?}");
    app.wait(500);
    app.keys("cmd-y");
    assert!(app.calls().is_empty(), "남은 것에는 낱말을 다시 적는다");
    // 고르지 않은 요청의 단추를 눌러도 앞에 적은 낱말은 쓰이지 않는다.
    app.text("rm");
    app.click("ask-0-허용");
    assert_eq!(app.calls().len(), 1);
}

#[gpui::test]
async fn a_mention_goes_to_the_session_it_was_written_for(cx: &mut TestAppContext) {
    let repo = Repo::new("mention-aim");
    let mut app = App::open(cx).await;
    app.load_runs(&repo);
    app.begin_in(&repo, "claude:a");
    app.begin_in(&repo, "claude:b");
    app.view
        .update(&mut app.cx, |v, cx| v.set_facts(vec![], cx));
    app.keys("escape escape cmd-b");
    let seen = app.view.read_with(&app.cx, |v, _| {
        ["claude:a", "claude:b"].map(|a| v.node(a).is_some())
    });
    assert_eq!(
        (app.purpose(), seen),
        (Purpose::Bot, [true; 2]),
        "{}",
        app.warning()
    );
    app.click("bot-target-1");
    let tag = app.typed();
    app.text("처음");
    app.keys("enter");
    let first = app.calls();
    app.text(&format!("{tag}처음"));
    // 같은 폴더에 주소가 앞서는 세션이 들어오면 태그의 번호가 밀린다.
    let mut early = external("claude:0", 9);
    let Fact::Node { cwd, .. } = &mut early else {
        unreachable!()
    };
    *cwd = Some(repo.top().display().to_string());
    app.view
        .update(&mut app.cx, |v, cx| v.set_facts(vec![early], cx));
    app.cx.run_until_parked();
    app.keys("enter");
    assert_eq!(app.calls(), first, "{}", app.warning());
    app.text("@없는것 안녕");
    app.keys("enter");
    assert!(app.calls().is_empty());
    assert!(app.warning().contains("찾을 수 없음"), "{}", app.warning());
}

#[gpui::test]
async fn pressing_allow_on_another_request_needs_its_own_word(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.begin("나", "claude:b");
    app.ask(0, "a", Some("rm"));
    app.ask(1, "b", Some("rm"));
    app.keys("escape cmd-i");
    app.text("rm");
    app.wait(500);
    app.click("ask-1-허용");
    assert!(app.calls().is_empty());
    assert!(app.warning().contains("rm 입력"), "{}", app.warning());
    assert_eq!(app.typed(), "");
}

#[gpui::test]
async fn leaving_the_bots_screen_keeps_what_was_typed(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-keep");
    let mut app = App::open(cx).await;
    app.with_bot(&repo, true);
    app.keys("escape escape");
    app.open_first_bot("bot-tab-설정");
    app.click("bot-이름");
    app.keys("cmd-a");
    app.text("새 이름");
    app.keys("cmd-shift-b");
    assert_ne!(app.purpose(), Purpose::Crew);
    assert_eq!(app.library(&repo).bots().0[0].name, "새 이름");
}

#[gpui::test]
async fn a_flow_is_changed_with_the_mouse_alone(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-mouse");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    let flow = |app: &App| app.view.read_with(&app.cx, |v, _| v.workflows()[0].clone());
    let last = |app: &App| flow(app).triggers.last().unwrap().clone();
    app.keys("cmd-r");
    // 이름
    app.click("flow-name");
    app.keys("cmd-a");
    app.text("새 이름");
    app.click("press-저장");
    assert_eq!(flow(&app).name, "새 이름", "{}", app.warning());
    // 자동 허용
    app.click("flow-auto");
    app.click("tune-모두 물어보기");
    assert_eq!(flow(&app).auto.label(), "모두 물어보기");
    // 시작하는 때
    let before = flow(&app).triggers.len();
    app.click("flow-start-add");
    app.click("tune-정한 시각");
    assert_eq!(flow(&app).triggers.len(), before + 1);
    assert!(!last(&app).on(), "켜진 워크플로우에는 꺼 둔 채로 더한다");
    app.click("tune-평일");
    app.click("tune-금");
    app.click("tune-18시");
    app.click("tune-30분");
    assert_eq!(last(&app).describe(), "매주 월·화·수·목요일 오후 6:30");
    app.click("press-켜기");
    assert!(last(&app).on());
    app.click("tune-일정한 간격");
    app.click("tune-15분");
    assert_eq!(last(&app).describe(), "15분마다");
    app.click("press-지우기");
    assert_eq!(flow(&app).triggers.len(), before);
    // 단계의 글은 한 번 눌러 바로 적고, 다른 칸을 누르면 저장된다.
    app.click("flow-node-0");
    app.click("flow-field-제목");
    app.keys("cmd-a");
    app.text("고친 제목");
    app.click("flow-field-읽기만");
    assert_eq!(flow(&app).steps[0].title, "고친 제목", "{}", app.warning());
    let was = flow(&app).steps[0].read_only;
    app.click(if was { "tune-꺼짐" } else { "tune-켜짐" });
    assert_eq!(flow(&app).steps[0].read_only, !was);
    assert_eq!(app.typed(), "", "고치던 글이 아래 입력줄에 남지 않는다");
}

#[gpui::test]
async fn a_hook_drops_the_old_secret_when_the_sender_changes(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-hook-mouse");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    app.keys("cmd-r");
    app.click("flow-start-add");
    app.click("tune-웹훅");
    app.click("tune-GitHub");
    app.click("press-비밀값 정하기");
    app.text("비밀");
    app.click("press-저장");
    let library = app.library(&repo);
    assert_eq!(library.secrets()["tidy"], "비밀");
    app.click("press-비밀값 바꾸기");
    app.text("적다 만 것");
    app.click("tune-Sentry");
    assert!(library.secrets().is_empty(), "{}", app.warning());
    assert_eq!(app.typed(), "");
    app.click("flow-add");
    app.text("새 일");
    app.click("press-조립 시작");
    app.click("press-취소");
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Flows);
}

#[gpui::test]
async fn a_setting_is_picked_from_a_list(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let grant = |app: &App| app.view.read_with(&app.cx, |v, _| v.settings().grant);
    app.click("설정");
    // 모델, effort, 남은 모델, 처리 방식, 권한 순서다.
    app.click("setting-4");
    assert_eq!(grant(&app), Grant::default(), "펴기만 해서는 바뀌지 않는다");
    app.click("value-수정 허용");
    assert_eq!(grant(&app), Grant::Edits);
    assert!(
        app.cx.debug_bounds("value-수정 허용").is_none(),
        "고르면 접힌다"
    );
    app.keys("enter down enter");
    assert_eq!(grant(&app), Grant::Commands);
    app.keys("enter down escape");
    assert_eq!(
        (grant(&app), app.purpose()),
        (Grant::Commands, Purpose::Settings)
    );
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Find);
}

#[gpui::test]
async fn rare_choices_of_new_work_stay_folded(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let shown = |app: &mut App| app.cx.debug_bounds("draft-chip-qa").is_some();
    app.keys("cmd-n");
    app.text("할 일");
    app.keys("enter");
    assert!(!shown(&mut app));
    app.click("draft-chip-more");
    assert!(shown(&mut app));
    app.keys("cmd-shift-o");
    assert!(!shown(&mut app), "키로도 접는다");
}

#[gpui::test]
async fn text_never_lands_on_another_step_or_flow(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-lost-place");
    let mut app = App::open(cx).await;
    let two = format!("{SOLO}\n[[steps]]\nkey = \"next\"\ntitle = \"다음\"\ntask = \"다음 일\"\n");
    app.load_flows(&repo, &[("a", &two), ("b", &SOLO.replace("정리", "알림"))]);
    let flows = |app: &App| app.view.read_with(&app.cx, |v, _| v.workflows().to_vec());
    app.keys("cmd-r");
    // 고치던 단계를 지우면 그 글도 버린다.
    app.click("flow-node-0");
    app.click("flow-field-제목");
    app.text("지울 단계의 글");
    app.click("press-단계 지우기");
    assert_eq!(flows(&app)[0].steps.len(), 1, "{}", app.warning());
    assert_eq!(app.typed(), "");
    assert_eq!(flows(&app)[0].steps[0].title, "다음");
    // 이름을 고치는 중에 파일이 깨지면 옆 워크플로우에 저장하지 않는다.
    app.click("flow-name");
    app.keys("cmd-a");
    app.text("에이");
    let file = app.library(&repo).file("a");
    std::fs::write(&file, "name = ").unwrap();
    app.tick("2026-12-31T09:00:00");
    assert_eq!(app.typed(), "");
    assert_eq!(flows(&app).len(), 1);
    assert_ne!(flows(&app)[0].name, "에이");
    // 아래에 적던 말은 다른 칸을 눌러도 지워지지 않는다.
    app.text("두 단계로 나눠 줘");
    app.click("flow-name");
    assert_eq!(app.typed(), "두 단계로 나눠 줘");
}

#[gpui::test]
async fn deleting_a_hook_ends_its_secret(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-hook-gone");
    let mut app = App::open(cx).await;
    let hook = "triggers = [{ kind = \"webhook\", auth = \"github\", on = true }, \
        { kind = \"schedule\", cron = \"0 9 * * *\" }]\n";
    app.load_flows(&repo, &[("tidy", &format!("{hook}{SOLO}"))]);
    app.library(&repo)
        .set_secret("tidy", "예전".into())
        .unwrap();
    app.keys("cmd-r");
    app.click("flow-start-0");
    app.click("press-비밀값 정하기");
    app.text("적다 만 것");
    app.click("press-지우기");
    assert_eq!(app.typed(), "");
    assert!(app.library(&repo).secrets().is_empty());
    app.text("살아 있음");
    assert_eq!(app.typed(), "살아 있음", "입력칸이 아래에 다시 나온다");
    app.keys("escape cmd-z");
    let hooks = app
        .view
        .read_with(&app.cx, |v, _| v.workflows()[0].webhook().is_some());
    assert!(hooks, "{}", app.warning());
    assert!(
        app.library(&repo).secrets().is_empty(),
        "되돌려도 예전 비밀값을 쓰지 않는다"
    );
}

#[gpui::test]
async fn a_schedule_being_picked_does_not_start(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-picking");
    let mut app = App::open(cx).await;
    let at =
        |cron: &str| format!("triggers = [{{ kind = \"schedule\", cron = \"{cron}\" }}]\n{SOLO}");
    app.load_flows(&repo, &[("tidy", &at("*/30 * * * *"))]);
    app.tick("2026-12-31T10:05:00");
    let change = |app: &mut App, cron: &str, now: &str| {
        let file = app.library(&repo).file("tidy");
        let old = std::fs::read_to_string(&file).unwrap();
        let from = old.find("cron = \"").unwrap() + 8;
        let to = from + old[from..].find('"').unwrap();
        std::fs::write(&file, format!("{}{cron}{}", &old[..from], &old[to..])).unwrap();
        app.tick(now);
        assert_eq!(app.warning(), "");
    };
    change(&mut app, "*/45 * * * *", "2026-12-31T10:06:00");
    change(&mut app, "*/30 * * * *", "2026-12-31T10:35:00");
    app.tick("2026-12-31T10:35:01");
    assert_eq!(app.started(), 0, "바꾸기 전에 지난 차례를 돌리지 않는다");
    change(&mut app, "36 10 * * *", "2026-12-31T10:35:50");
    app.tick("2026-12-31T10:36:05");
    assert_eq!(app.started(), 0, "고르는 동안은 시작하지 않는다");
    app.tick("2026-12-31T10:36:51");
    app.wait(200);
    assert_eq!(
        app.started(),
        1,
        "다 고르면 그 차례에 시작한다: {}",
        app.warning()
    );
}

#[gpui::test]
async fn an_open_list_never_saves_what_was_not_picked(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let grant = |app: &App| app.view.read_with(&app.cx, |v, _| v.settings().grant);
    app.click("설정");
    app.click("setting-4");
    app.keys("down left");
    assert_eq!(grant(&app), Grant::default(), "←는 접기만 한다");
    // 편 채로 명령 창을 열어도 esc 한 번에 명령 창이 닫힌다.
    app.keys("enter cmd-k escape");
    assert_eq!(app.purpose(), Purpose::Find);
    app.keys("cmd-, enter");
    app.click("설정 닫기");
    assert_eq!(app.purpose(), Purpose::Find);
    // 편 동안 모델 목록이 바뀌면 접는다.
    app.keys("cmd-, enter down");
    let models = Vec::new();
    app.view
        .update(&mut app.cx, |v, cx| v.set_models(models, cx));
    app.keys("enter");
    let model = |app: &App| {
        app.view
            .read_with(&app.cx, |v, _| v.settings().model.clone())
    };
    assert_eq!(model(&app), None);
}

#[gpui::test]
async fn turning_off_a_default_stays_visible(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.edit_settings(|s| s.review = Some(jihwi_core::review::Reviewer::Auto));
    app.keys("cmd-n");
    app.text("할 일");
    app.keys("enter");
    app.click("draft-chip-review");
    app.click("menu-안 함");
    assert!(app.cx.debug_bounds("draft-chip-review").is_some());
}

#[gpui::test]
async fn the_side_panel_keeps_the_picked_session_on_the_map(cx: &mut TestAppContext) {
    let repo = Repo::new("panel-map");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[], "b")]);
    assert_eq!(app.purpose(), Purpose::Run);
    let address = app
        .view
        .read_with(&app.cx, |v, _| v.selected().map(str::to_owned))
        .unwrap();
    let name: &'static str = Box::leak(format!("node-{address}").into_boxed_str());
    let node = app.cx.debug_bounds(name).expect("지도에 보인다");
    assert!(node.left() >= gpui::px(200.0), "{node:?}");
}

#[gpui::test]
async fn every_key_can_be_pressed_from_the_full_list(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("일", "claude:keys");
    app.click("hints-more");
    assert!(app.cx.debug_bounds("all-hints").is_some());
    app.keys("escape");
    assert!(app.cx.debug_bounds("all-hints").is_none());
    assert_eq!(app.purpose(), Purpose::Instruct, "목록만 닫힌다");
    app.click("hints-more");
    app.click("all-hint-⌘M");
    assert!(app.cx.debug_bounds("all-hints").is_none());
    assert_eq!(app.purpose(), Purpose::Tune);
}

// 봇 운영 문서가 출시 전에 재현하라고 한 상황

const SHIP: &str = r#"
name = "배포"
[[steps]]
key = "ask"
title = "배포할지"
kind = "approval"
task = "배포할까요?"
[[steps]]
key = "go"
title = "알리기"
task = "알려"
after = ["ask"]
"#;

#[gpui::test]
async fn the_same_event_after_a_restart_does_not_start_again(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-twice");
    let mut app = App::open(cx).await;
    let hook =
        "triggers = [{ kind = \"webhook\", auth = \"sentry\", key = \"data.event.issue_id\" }]\n";
    app.load_flows(&repo, &[("error-response", &format!("{hook}{SOLO}"))]);
    app.tick("2026-12-30T09:00:00");
    app.deliver("1", 7);
    assert_eq!(app.started(), 1, "{}", app.warning());
    // 앱을 껐다 켠다.
    app.load_flows(&repo, &[]);
    app.deliver("1", 7);
    app.deliver("2", 7);
    app.tick("2026-12-30T09:00:01");
    assert_eq!(app.started(), 1);
}

#[gpui::test]
async fn an_approval_is_still_waiting_after_a_restart(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-approval");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("ship", SHIP)]);
    app.keys("cmd-r enter enter");
    assert!(matches!(app.flow_phases()[0][0], Phase::Doubtful(_)));
    app.load_flows(&repo, &[]);
    assert!(
        matches!(app.flow_phases()[0][0], Phase::Doubtful(_)),
        "{:?}",
        app.flow_phases()
    );
    assert_eq!(app.started(), 0, "답하지 않은 승인은 허락이 아니다");
}

#[gpui::test]
async fn what_changed_after_the_check_is_not_merged(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-changed");
    let mut app = App::open(cx).await;
    let mut only = piece("가", &[], "a");
    only.check = "make test".into();
    app.run_in(&repo, vec![only, piece("나", &[], "b")]);
    app.work_and_answer(0, "a.txt");
    app.work_and_answer(1, "b.txt");
    app.answer(2);
    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    std::fs::write(cwd.join("a.txt"), "확인한 뒤에 바뀜").unwrap();
    app.keys("enter");
    app.keys("enter");
    app.wait(200);
    assert!(
        repo.top().join("a.txt").exists(),
        "{} {:?}",
        app.warning(),
        app.purpose()
    );
    let merged = std::fs::read_to_string(repo.top().join("a.txt")).unwrap();
    assert_eq!(merged, "a.txt", "확인한 커밋만 합친다");
}

#[gpui::test]
async fn a_disconnected_plan_is_not_swapped_for_another(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-off");
    let mut app = App::open(cx).await;
    let bot = Bot {
        id: "fixed".into(),
        name: "고정 봇".into(),
        provider: Some(Provider::Codex),
        ..Bot::default()
    };
    app.library(&repo).save_bot(&bot).unwrap();
    app.load_flows(&repo, &[("tidy", &format!("{SOLO}bot = \"fixed\"\n"))]);
    app.edit_settings(|s| s.disconnected = vec![Provider::Codex]);
    app.keys("cmd-r enter enter");
    assert_eq!(app.started(), 0, "{}", app.warning());
    assert!(app.warning().contains("쓸 수"), "{}", app.warning());
}

#[gpui::test]
async fn holding_stops_only_what_starts_by_itself(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-hold");
    let mut app = App::open(cx).await;
    let hook = "triggers = [{ kind = \"webhook\", auth = \"sentry\" }]\n";
    app.load_flows(
        &repo,
        &[("error-response", &format!("{hook}{SOLO}")), ("tidy", SOLO)],
    );
    app.edit_settings(|s| s.hold = true);
    app.deliver("1", 7);
    app.tick("2026-12-30T09:00:00");
    assert_eq!(app.started(), 0);
    app.keys("cmd-r down enter enter");
    assert_eq!(app.started(), 1, "직접 시작은 된다: {}", app.warning());
    app.edit_settings(|s| s.hold = false);
    app.tick("2026-12-30T09:00:01");
    assert_eq!(app.started(), 2, "기다리던 웹훅이 시작한다");
}

#[gpui::test]
async fn a_missed_schedule_can_be_skipped(cx: &mut TestAppContext) {
    for (late, starts) in [(true, 1), (false, 0)] {
        let repo = Repo::new(if late { "ops-late" } else { "ops-skip" });
        let mut app = App::open(cx).await;
        let when = format!(
            "triggers = [{{ kind = \"schedule\", cron = \"0 9 * * *\", late = {late} }}]\n"
        );
        app.load_flows(&repo, &[("tidy", &format!("{when}{SOLO}"))]);
        app.tick("2026-12-30T10:00:00");
        app.tick("2026-12-31T11:00:00");
        assert_eq!(app.started(), starts, "late = {late}");
    }
}

#[gpui::test]
async fn sending_out_without_a_person_cannot_run_by_itself(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-send");
    let mut app = App::open(cx).await;
    let push = "[[steps]]\nkey = \"out\"\ntitle = \"올리기\"\nkind = \"command\"\ncommand = \"git push\"\n";
    let bare = format!("{SOLO}{push}after = [\"a\"]\n");
    let asked = format!("{SHIP}{push}after = [\"ask\"]\n");
    app.load_flows(&repo, &[("asked", &asked), ("bare", &bare)]);
    let on = |app: &App, at: usize| {
        app.view
            .read_with(&app.cx, |v, _| v.workflows()[at].enabled)
    };
    app.keys("cmd-r cmd-t");
    assert!(!on(&app, 0));
    app.keys("cmd-t");
    assert!(on(&app, 0), "승인을 받으면 켤 수 있다: {}", app.warning());
    app.keys("down cmd-t");
    assert!(!on(&app, 1));
    app.keys("cmd-t");
    assert!(!on(&app, 1));
    assert!(app.warning().contains("승인 없이"), "{}", app.warning());
}

#[gpui::test]
async fn an_earlier_version_comes_back_with_a_press(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-back");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    let flow = |app: &App| app.view.read_with(&app.cx, |v, _| v.workflows()[0].clone());
    app.keys("cmd-r");
    app.click("flow-node-0");
    app.click("flow-field-제목");
    app.keys("cmd-a");
    app.text("바꾼 제목");
    app.keys("enter");
    assert_eq!(
        (flow(&app).version, flow(&app).steps[0].title.as_str()),
        (2, "바꾼 제목")
    );
    app.keys("escape escape cmd-r");
    assert!(app.cx.debug_bounds("flow-ahead").is_some());
    app.click("tune-v1 · 1단계");
    let now = flow(&app);
    assert_eq!(
        (now.version, now.steps[0].title.as_str()),
        (3, "정리하기"),
        "{}",
        app.warning()
    );
}

#[gpui::test]
async fn one_key_reaches_everything_that_waits_for_a_person(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-waits");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("ship", SHIP)]);
    let library = app.library(&repo);
    app.keys("cmd-r enter enter escape escape");
    let id = app.begin_in(&repo, "claude:a");
    app.ask(id, "r", None);
    let flow = &library.flows().0[0];
    library
        .propose(Some("ship"), Some(flow.version), None, flow.sheet())
        .unwrap();
    app.tick("2026-12-30T09:00:00");
    app.keys("escape escape");
    app.keys("cmd-i");
    for button in ["ask-0-허용", "ask-1-받아들이기", "ask-2-열어 보기"] {
        assert!(app.sees(button), "{button}: {}", app.warning());
    }
    app.click("ask-2-열어 보기");
    assert_eq!(app.purpose(), Purpose::Flows);
    app.keys("escape escape escape cmd-i");
    app.wait(500);
    app.keys("enter");
    assert_eq!(
        app.purpose(),
        Purpose::Answer,
        "↩는 세션을 열 뿐 허용하지 않는다"
    );
    assert!(app.calls().iter().all(|c| !c.contains("answer")));
}

#[gpui::test]
async fn a_dropped_result_is_not_started_again_by_the_bot(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-flow-drop");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, true);
    app.load_flows(&repo, &[("fix", SOLO)]);
    app.link_flow(&repo, "fix");
    let log = app.deciders((0..4).map(|_| handler("fix")).collect());
    app.event(key, Update::Text("깨짐".into()));
    app.event(key, Update::Idle);
    app.wait(200);
    assert_eq!(app.sessions(), 2);
    app.keys("escape escape cmd-p cmd-backspace");
    app.text("버리기");
    app.keys("enter");
    app.wait(400);
    app.now();
    assert_eq!(log.lock().unwrap().0.len(), 1, "{}", app.warning());
    assert_eq!(app.sessions(), 2);
}

#[gpui::test]
async fn removing_a_workflow_unlinks_it(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-flow-gone");
    let mut app = App::open(cx).await;
    app.with_bot(&repo, true);
    app.load_flows(&repo, &[("fix", SOLO)]);
    app.link_flow(&repo, "fix");
    app.keys("escape escape cmd-r cmd-backspace");
    app.text("삭제");
    app.keys("enter");
    assert!(app.library(&repo).flows().0.is_empty(), "{}", app.warning());
    assert!(app.library(&repo).bots().0[0].workflows.is_empty());
}

#[gpui::test]
async fn opening_the_next_request_closes_the_menu(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.begin("나", "claude:b");
    app.ask(1, "b", None);
    app.keys("escape escape");
    app.right_click("session-claude:a");
    app.keys("cmd-i");
    assert_eq!(app.purpose(), Purpose::Inbox, "{}", app.warning());
    app.click("ask-0-세션 보기");
    assert_eq!(app.selected(), "claude:b");
    assert_eq!(app.purpose(), Purpose::Answer);
}

#[gpui::test]
async fn a_workflow_that_cannot_start_goes_to_a_person(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-flow-fail");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, true);
    app.load_flows(&repo, &[("fix", &format!("{SOLO}bot = \"nobody\"\n"))]);
    app.link_flow(&repo, "fix");
    app.deciders(vec![handler("fix")]);
    app.event(key, Update::Text("깨짐".into()));
    app.event(key, Update::Idle);
    app.wait(200);
    app.now();
    assert_eq!(app.sessions(), 1);
    let label = app.label("claude:a");
    assert!(!label.contains("진행 중"), "{label}");
    assert!(label.contains("사람") || label.contains("제안"), "{label}");
}

#[gpui::test]
async fn an_offer_that_sends_out_is_refused_at_the_door(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-offer");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    let library = app.library(&repo);
    let flow = library.flows().0.remove(0);
    let mut sheet = flow.sheet();
    sheet["steps"][0]["kind"] = "command".into();
    sheet["steps"][0]["command"] = "git push".into();
    let refused = library.propose(Some("tidy"), Some(flow.version), None, sheet);
    assert!(refused.unwrap_err().to_string().contains("push"));
}

#[gpui::test]
async fn pressing_starts_even_while_held(cx: &mut TestAppContext) {
    let repo = Repo::new("hold-press");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, true);
    app.load_flows(&repo, &[("fix", SOLO)]);
    app.link_flow(&repo, "fix");
    app.edit_settings(|s| s.hold = true);
    app.deciders(vec![handler("fix")]);
    app.event(key, Update::Text("깨짐".into()));
    app.event(key, Update::Idle);
    app.wait(200);
    app.now();
    assert_eq!(app.sessions(), 1, "멈춰 둔 동안 봇은 스스로 하지 않는다");
    app.click("care-do");
    app.wait(200);
    assert_eq!(app.sessions(), 2, "{}", app.warning());
}

#[gpui::test]
async fn a_bot_stops_at_three_for_a_session_outside(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-out-cap");
    let mut app = App::open(cx).await;
    app.with_bot(&repo, true);
    app.load_flows(&repo, &[("fix", SOLO)]);
    app.link_flow(&repo, "fix");
    app.edit_settings(|s| {
        let group = s.groups.get_mut("manager").unwrap();
        group.sessions.insert("claude:out".into());
    });
    let log = app.deciders((0..20).map(|_| handler("fix")).collect());
    let mut fact = idle("claude:out", 5);
    if let Fact::Node { cwd, label, .. } = &mut fact {
        *cwd = Some(repo.top().display().to_string());
        // 사람의 말이 첫 지시뿐이면 새로 한 말이 없다.
        *label = "claude:out의 지난 질문".into();
    }
    for turn in 0..6 {
        let vital = Vital {
            answer: Some(format!("u{turn}")),
            ..Vital::default()
        };
        app.view.update(&mut app.cx, |v, _| {
            v.vitals = [("claude:out".to_owned(), vital)].into();
        });
        app.see(vec![fact.clone()]);
        app.wait(200);
        // 시작한 것이 있으면 끝낸다.
        let last = app.sessions() - 1;
        if last > 0 {
            app.answer(last);
        }
        app.now();
        app.wait(100);
    }
    assert!(log.lock().unwrap().0.len() > 3);
    assert_eq!(app.sessions(), 1 + 3, "{}", app.warning());
}

#[gpui::test]
async fn sending_out_is_not_turned_on_when_it_cannot_be_rehearsed(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-blind");
    let mut app = App::open(cx).await;
    let push = "[[steps]]\nkey = \"out\"\ntitle = \"올리기\"\nkind = \"command\"\ncommand = \"git push\"\nafter = [\"a\"]\n";
    app.load_flows(&repo, &[("bare", &format!("{SOLO}{push}"))]);
    app.edit_settings(|s| s.disconnected = Provider::ALL.to_vec());
    app.keys("cmd-r cmd-t");
    let on = app.view.read_with(&app.cx, |v, _| v.workflows()[0].enabled);
    assert!(!on, "{}", app.warning());
}

#[gpui::test]
async fn every_waiting_bot_is_reached_before_going_round(cx: &mut TestAppContext) {
    let repo = Repo::new("ops-round");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    let library = app.library(&repo);
    for id in ["one", "two"] {
        let bot = Bot {
            id: id.into(),
            name: id.into(),
            ..Bot::default()
        };
        library.save_bot(&bot).unwrap();
    }
    let journal = Journal::open(&repo.0.join("runs.sqlite")).unwrap();
    for (at, bot) in ["one", "two", "one"].into_iter().enumerate() {
        let mut task = chore(&repo, &format!("k{at}"));
        task.bot = bot.into();
        let id = journal.add_errand(&task, 1).unwrap().unwrap();
        journal
            .settle_errand(id, errand::Status::Person, "막힘", 2)
            .unwrap();
    }
    let flow = &library.flows().0[0];
    library
        .propose(Some("tidy"), Some(flow.version), None, flow.sheet())
        .unwrap();
    app.load_flows(&repo, &[]);
    app.keys("cmd-i");
    for button in [
        "ask-0-완료로 하기",
        "ask-1-완료로 하기",
        "ask-2-완료로 하기",
        "ask-3-열어 보기",
    ] {
        assert!(app.sees(button), "{button}");
    }
    app.wait(500);
    app.click("ask-1-그만두기");
    // 줄이 밀려 올라온 요청에 같은 자리의 두 번째 누름이 답하지 않는다.
    app.click("ask-1-그만두기");
    let left = journal.errands(9).unwrap().into_iter();
    let left = left.filter(|e| e.status == errand::Status::Person);
    assert_eq!(left.count(), 2);
}

#[gpui::test]
async fn proposals_and_memories_of_bots_are_answered_in_one_place(cx: &mut TestAppContext) {
    let repo = Repo::new("inbox-bots");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, false);
    app.library(&repo)
        .remember("manager", "기억: 문서는 docs에 있음", "가")
        .unwrap();
    app.deciders(vec![order(keeper::Act::Tell, "테스트도 돌리세요")]);
    app.event(key, Update::Text("일함".into()));
    app.event(key, Update::Idle);
    app.wait(100);
    app.keys("escape escape cmd-i");
    app.wait(500);
    assert!(app.sees("ask-0-보내기") && app.sees("ask-1-기억하기"));
    app.click("ask-1-기억하기");
    assert!(app.library(&repo).memory("manager").contains("docs"));
    app.wait(500);
    app.click("ask-0-보내기");
    let calls = app.calls();
    assert!(calls[0].contains("테스트도 돌리세요"), "{calls:?}");
    assert_eq!(app.purpose(), Purpose::Inbox, "답해도 화면을 떠나지 않는다");
    assert!(!app.sees("ask-0"));
}

#[gpui::test]
async fn a_proposal_can_be_passed_over(cx: &mut TestAppContext) {
    let repo = Repo::new("inbox-pass");
    let mut app = App::open(cx).await;
    let key = app.with_bot(&repo, false);
    app.deciders(vec![order(keeper::Act::Tell, "더 하세요")]);
    app.event(key, Update::Text("일함".into()));
    app.event(key, Update::Idle);
    app.wait(100);
    app.keys("escape escape cmd-i");
    app.wait(500);
    app.keys("cmd-shift-y");
    assert!(app.calls().is_empty());
    assert!(!app.sees("ask-0"));
}

#[gpui::test]
async fn a_session_waiting_outside_is_shown_apart(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.ask(0, "r", None);
    app.keys("escape cmd-i");
    // 세션 밖에서 띄운 것이 답을 기다리면 답할 수 없다고 알린다.
    let mut away = external("claude:out", 7);
    if let Fact::Node { state, .. } = &mut away {
        *state = "waiting".into();
    }
    app.view
        .update(&mut app.cx, |v, cx| v.set_facts(vec![away], cx));
    app.cx.run_until_parked();
    app.click("away-0");
    assert_eq!(app.selected(), "claude:out");
}

#[gpui::test]
async fn every_page_is_reached_from_every_other_page(cx: &mut TestAppContext) {
    let repo = Repo::new("pages");
    let mut app = App::open(cx).await;
    app.with_bot(&repo, false);
    app.load_flows(&repo, &[("fix", SOLO)]);
    let pages = [
        ("cmd-i", Purpose::Inbox),
        ("cmd-shift-b", Purpose::Crew),
        ("cmd-r", Purpose::Flows),
        ("cmd-b", Purpose::Bot),
    ];
    for (from, start) in pages {
        for (to, end) in pages.into_iter().filter(|(to, _)| *to != from) {
            app.click("세션 지도");
            app.keys(from);
            assert_eq!(app.purpose(), start);
            app.keys(to);
            assert_eq!(app.purpose(), end, "{from} 뒤에 {to}");
        }
        app.click("세션 지도");
        app.keys(from);
        app.keys("cmd-,");
        assert_eq!(app.purpose(), Purpose::Settings, "{from} 뒤에 설정");
        app.keys("escape");
    }
}

const AT: &str = "2027-01-04T09:00:00";

impl App {
    /// 밖의 세션이 일하는 저장소에서 새 작업의 폴더를 고르는 데까지
    fn crowd(&mut self, repo: &Repo) {
        let folder = repo.top().display().to_string();
        self.edit_settings(|s| s.recent_folders = vec![folder]);
        self.load_runs(repo);
        self.see(vec![outside(&repo.top(), "busy")]);
        self.keys("cmd-n");
        self.text("버튼 고치기");
        self.keys("enter");
    }

    fn cwds(&self) -> Vec<std::path::PathBuf> {
        let log = self.log.lock().unwrap();
        log.specs.iter().map(|s| s.cwd.clone()).collect()
    }

    fn later(&self) -> usize {
        self.view
            .read_with(&self.cx, |v, _| v.settings().later.len())
    }
}

#[gpui::test]
async fn overlapping_new_work_starts_apart_and_lands_from_approvals(cx: &mut TestAppContext) {
    let repo = Repo::new("crowd-apart");
    let mut app = App::open(cx).await;
    app.crowd(&repo);
    assert!(app.sees("draft-site-note"), "시작하기 전에 알린다");
    app.keys("enter");
    let cwd = app.cwds().remove(0);
    assert!(cwd.starts_with(repo.0.join("grounds/sessions")), "{cwd:?}");
    let folder = repo.top().display().to_string();
    app.edit_settings(|s| {
        s.folder_checks.insert(folder, "make test".into());
    });

    app.work_and_answer(0, "a.txt");
    app.tick(AT);
    app.keys("escape cmd-i");
    app.wait(500);
    app.click("ask-0-합치기");
    assert!(app.warning().contains("일하는 중"), "{}", app.warning());
    assert!(!repo.top().join("a.txt").exists());

    app.see(vec![outside(&repo.top(), "idle")]);
    app.log.lock().unwrap().code = 1;
    app.wait(500);
    app.click("ask-0-합치기");
    assert_eq!(app.log.lock().unwrap().checks, ["make test"]);
    assert!(
        !repo.top().join("a.txt").exists(),
        "명령이 실패하면 합치지 않는다"
    );
    app.wait(500);
    // 실패한 뒤에는 `고치게 하기`가 받아들이는 단추다.
    app.keys("cmd-y");
    let sent = app.calls().join("\n");
    let head = repo.git(&["rev-parse", "HEAD"]);
    assert!(
        sent.contains(&format!("git merge {}", head.trim())),
        "{sent}"
    );
    app.tick(AT);
    assert!(!app.sees("ask-0"), "고치는 동안에는 묻지 않는다");

    app.log.lock().unwrap().code = 0;
    app.event(0, Update::Working);
    app.work_and_answer(0, "b.txt");
    app.tick(AT);
    app.wait(500);
    app.click("ask-0-합치기");
    for file in ["a.txt", "b.txt"] {
        assert!(repo.top().join(file).exists(), "{file}: {}", app.warning());
    }
    app.tick(AT);
    assert!(!app.sees("ask-0"), "합친 것은 다시 묻지 않는다");
}

#[gpui::test]
async fn skipped_landing_comes_back_after_more_work(cx: &mut TestAppContext) {
    let repo = Repo::new("land-skip");
    let mut app = App::open(cx).await;
    app.crowd(&repo);
    app.keys("enter");
    // 그 세션을 고른 채 새 작업을 열어도 원래 폴더가 먼저 나온다.
    app.keys("cmd-n");
    app.text("또 하나");
    app.keys("enter");
    let folder = app.view.read_with(&app.cx, |v, _| v.draft_folder());
    assert_eq!(folder, Some(repo.top()));
    app.keys("escape escape");
    app.work_and_answer(0, "a.txt");
    app.tick(AT);
    app.keys("escape cmd-i");
    app.wait(500);
    app.click("ask-0-나중에");
    app.tick(AT);
    assert!(!app.sees("ask-0"));
    app.event(0, Update::Working);
    app.tick(AT);
    app.work_and_answer(0, "b.txt");
    app.tick(AT);
    assert!(app.sees("ask-0-합치기"));
}

#[gpui::test]
async fn uncommitted_changes_let_the_person_choose(cx: &mut TestAppContext) {
    let repo = Repo::new("dirty");
    std::fs::write(repo.top().join("mine.txt"), "고치는 중").unwrap();
    let mut app = App::open(cx).await;
    app.crowd(&repo);
    app.keys("enter");
    assert_eq!(app.started(), 0, "묻기 전에는 시작하지 않는다");
    assert_eq!(app.purpose(), Purpose::Folder);
    app.keys("enter");
    assert_eq!((app.started(), app.later()), (0, 1));
    assert_eq!(app.purpose(), Purpose::Inbox, "기다리는 것이 보인다");
    assert!(app.sees("ask-0-새 워크트리에서 지금 시작"));
    app.tick(AT);
    assert_eq!(app.started(), 0);
    app.see(vec![outside(&repo.top(), "idle")]);
    app.tick(AT);
    assert_eq!(app.cwds(), [repo.top()], "앞 작업이 끝나면 그 폴더에서");
    assert_eq!(app.later(), 0);
    app.tick(AT);
    assert_eq!(app.started(), 1);
}

#[gpui::test]
async fn waiting_work_can_start_apart_or_be_dropped(cx: &mut TestAppContext) {
    let repo = Repo::new("waiting");
    std::fs::write(repo.top().join("mine.txt"), "고치는 중").unwrap();
    let mut app = App::open(cx).await;
    app.crowd(&repo);
    app.keys("enter enter");
    app.wait(500);
    app.click("ask-0-취소");
    assert_eq!((app.started(), app.later()), (0, 0));
    app.keys("escape");
    app.crowd(&repo);
    app.keys("enter enter");
    app.wait(500);
    app.click("ask-0-새 워크트리에서 지금 시작");
    assert_eq!((app.started(), app.later()), (1, 0), "{}", app.warning());
    assert!(app.cwds()[0].starts_with(repo.0.join("grounds")));
    assert!(
        !app.cwds()[0].join("mine.txt").exists() || {
            std::fs::read_to_string(app.cwds()[0].join("mine.txt")).unwrap() == "내 것"
        }
    );
}

#[gpui::test]
async fn the_person_can_still_choose_the_same_folder(cx: &mut TestAppContext) {
    let repo = Repo::new("same");
    let mut app = App::open(cx).await;
    app.crowd(&repo);
    app.click("draft-chip-worktree");
    app.keys("down enter");
    assert_eq!(app.started(), 0, "고르기만 하고 시작하지 않는다");
    app.keys("enter");
    assert_eq!(app.cwds(), [repo.top()]);
}

#[gpui::test]
async fn a_folder_without_git_takes_turns(cx: &mut TestAppContext) {
    let repo = Repo::new("no-git");
    std::fs::remove_dir_all(repo.top().join(".git")).unwrap();
    let mut app = App::open(cx).await;
    app.crowd(&repo);
    app.keys("enter enter");
    assert_eq!((app.started(), app.later()), (0, 1));
    assert!(!app.sees("ask-0-새 워크트리에서 지금 시작"));
    app.see(vec![outside(&repo.top(), "idle")]);
    app.tick(AT);
    assert_eq!(app.cwds(), [repo.top()]);
}

#[gpui::test]
async fn a_bot_works_apart_or_waits_for_the_folder(cx: &mut TestAppContext) {
    let repo = Repo::new("bot-apart");
    let mut app = App::open(cx).await;
    app.see(vec![outside(&repo.top(), "busy")]);
    std::fs::write(repo.top().join("mine.txt"), "고치는 중").unwrap();
    app.give(&repo, vec![verdict(Mark::Pass)]);
    assert_eq!(app.started(), 0, "커밋하지 않은 변경이 있으면 기다린다");
    assert_eq!(app.errands()[0].status, Status::Ready);
    repo.git(&["checkout", "-q", "mine.txt"]);
    app.tick("2099-01-04T09:00:00");
    let cwd = app.cwds().remove(0);
    assert!(cwd.starts_with(repo.0.join("grounds/sessions")), "{cwd:?}");
    let errand = app.errands().remove(0);
    assert_eq!((errand.place(), &errand.folder), (&*cwd, &repo.top()));
    assert_eq!(errand.owner.as_deref(), Some("new:0"));
}

#[gpui::test]
async fn sessions_editing_the_same_file_are_told_once(cx: &mut TestAppContext) {
    let repo = Repo::new("overlap");
    let mut app = App::open(cx).await;
    app.crowd(&repo);
    app.keys("enter");
    let started = Update::Started {
        address: "claude:0".into(),
        model: None,
    };
    app.event(0, started);
    app.event(0, Update::Working);
    for folder in [repo.top(), app.cwds().remove(0)] {
        std::fs::write(folder.join("mine.txt"), "바꿈").unwrap();
    }
    let told = |app: &App| {
        let lines = app.chat();
        let text = |l: &&Line| matches!(l, Line::Tool(t) if t.contains("mine.txt"));
        lines.iter().filter(text).count()
    };
    for _ in 0..25 {
        app.tick(AT);
    }
    assert_eq!(told(&app), 1, "{:?}", app.chat());
    assert!(app.warning().contains("같은 파일"), "{}", app.warning());
}

/// 저장소를 훑는 도구가 진짜로 알지 않게 나눠 적는다.
fn fake_key() -> String {
    format!("key = \"{}{}\"", "sk-", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4")
}

const PUSH: &str = "name = \"올림\"\n[[steps]]\nkey = \"out\"\ntitle = \"올리기\"\nkind = \"command\"\ncommand = \"git push\"\n";

#[gpui::test]
async fn the_same_failure_twice_goes_to_a_person(cx: &mut TestAppContext) {
    let repo = Repo::new("stuck");
    let mut app = App::open(cx).await;
    app.log.lock().unwrap().code = 1;
    let mut first = piece("가", &[], "a");
    first.check = "make test".into();
    app.run_in(&repo, vec![first, piece("나", &[1], "b")]);
    for _ in 0..2 {
        let last = app.started() - 1;
        app.answer(last);
    }
    assert_eq!(app.log.lock().unwrap().checks.len(), 2);
    assert!(matches!(&app.phases()[0], Phase::Failed(why) if why.contains("같은 결과")));
}

#[gpui::test]
async fn a_command_step_is_written_down_before_it_runs(cx: &mut TestAppContext) {
    let repo = Repo::new("write-first");
    let mut app = App::open(cx).await;
    let flow = PUSH.replace("git push", "make ship");
    app.load_flows(&repo, &[("out", &flow)]);
    app.log.lock().unwrap().db = Some(repo.0.join("runs.sqlite"));
    app.keys("cmd-r enter enter");
    app.wait(200);
    let log = app.log.lock().unwrap();
    assert_eq!(log.checks, ["make ship"]);
    assert_eq!(
        log.kept,
        [[Phase::Checking]],
        "돌리는 중이라고 이미 적혀 있다"
    );
}

#[gpui::test]
async fn a_push_with_a_secret_stops_until_a_person_looks(cx: &mut TestAppContext) {
    let repo = Repo::new("push-secret");
    std::fs::write(repo.top().join("config.rs"), fake_key()).unwrap();
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-qm", "열쇠"]);
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("out", PUSH)]);
    app.keys("cmd-r enter enter");
    app.wait(200);
    assert!(app.log.lock().unwrap().checks.is_empty());
    let phases = app.flow_phases();
    let Phase::Failed(why) = &phases[0][0] else {
        panic!("{phases:?}");
    };
    assert!(why.contains("config.rs") && !why.contains("a1B2"), "{why}");
    // 사람이 보고 다시 하면 그대로 실행한다.
    app.keys("escape cmd-i");
    app.wait(500);
    app.click("ask-0-다시 실행");
    app.wait(200);
    assert_eq!(app.log.lock().unwrap().checks, ["git push"]);
}

#[gpui::test]
async fn asking_to_push_tells_what_the_commits_hold(cx: &mut TestAppContext) {
    let repo = Repo::new("ask-push");
    std::fs::write(repo.top().join("config.rs"), fake_key()).unwrap();
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-qm", "열쇠"]);
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    app.keys("cmd-r enter enter");
    app.event(
        0,
        Update::Started {
            address: "bot:0".into(),
            model: None,
        },
    );
    app.event(
        0,
        Update::Ask(Ask {
            id: "ask".into(),
            title: "Bash".into(),
            detail: "git push origin HEAD".into(),
            risk: Some("push".into()),
            wants: Wants::Command,
        }),
    );
    app.tick("2026-12-31T09:01:00");
    app.keys("escape cmd-i");
    app.wait(500);
    assert!(app.sees("ask-0-leak"));
}

#[gpui::test]
async fn a_trial_only_writes_down_what_the_app_would_do(cx: &mut TestAppContext) {
    let repo = Repo::new("trial");
    let mut app = App::open(cx).await;
    let flow = format!("merge = \"trial\"\n{SOLO}check = \"make test\"\nduty = \"t0-machine\"\n");
    app.load_flows(&repo, &[("tidy", &flow)]);
    let states = |app: &App| -> Vec<String> {
        let journal = Journal::open(&app.log.lock().unwrap().db.clone().unwrap()).unwrap();
        let entries = journal.flow_entries("tidy", 9).unwrap();
        entries.into_iter().map(|e| e.state).collect()
    };
    for (session, file) in [(0, "a.txt"), (1, ".github/workflows/ci.yml")] {
        app.keys("escape escape cmd-r enter enter");
        assert_eq!(app.started(), session + 1, "{}", app.warning());
        let cwd = app.log.lock().unwrap().specs[session].cwd.clone();
        let file = cwd.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "a").unwrap();
        app.say(session, "정리함");
        app.tick("2026-12-31T09:01:00");
        app.wait(200);
    }
    app.log.lock().unwrap().db = Some(repo.0.join("runs.sqlite"));
    assert!(!repo.top().join("a.txt").exists(), "사람이 합친다");
    assert_eq!(states(&app), ["앱이라면 사람에게 넘김", "앱이라면 합침"]);
}

#[gpui::test]
async fn the_app_never_merges_a_change_to_the_checks(cx: &mut TestAppContext) {
    let repo = Repo::new("guards");
    let mut app = App::open(cx).await;
    let flow = format!("merge = true\n{SOLO}check = \"make test\"\nduty = \"t0-machine\"\n");
    app.load_flows(&repo, &[("tidy", &flow)]);
    app.keys("cmd-r enter enter");
    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    std::fs::create_dir_all(cwd.join(".github/workflows")).unwrap();
    std::fs::write(cwd.join(".github/workflows/ci.yml"), "a").unwrap();
    app.say(0, "정리함");
    app.tick("2026-12-31T09:01:00");
    app.wait(200);
    assert_eq!(app.flow_phases(), [[Phase::Passed]]);
    assert!(!repo.top().join(".github").exists());
    app.keys("escape cmd-i");
    app.wait(500);
    assert!(app.sees("ask-0-합치기"), "사람에게 묻는다");
}

#[gpui::test]
async fn a_session_that_fails_the_same_way_twice_is_left_alone(cx: &mut TestAppContext) {
    let repo = Repo::new("after-stuck");
    let mut app = App::open(cx).await;
    app.reviewers(Vec::new());
    let key = app.begin_in(&repo, "claude:a");
    app.event(key, Update::Idle);
    app.log.lock().unwrap().code = 1;
    app.right_click("session-claude:a");
    app.click("menu-리뷰");
    app.click("menu-gpt-6.2-sol");
    app.right_click("session-claude:a");
    app.click("menu-완료 확인 명령");
    app.calls();
    app.text("make check");
    app.keys("enter");
    app.wait(100);
    assert_eq!(app.calls().len(), 1, "처음에는 돌려보낸다");
    app.event(key, Update::Idle);
    app.wait(100);
    assert!(app.calls().is_empty());
    assert!(app.warning().contains("결과가 같아"), "{}", app.warning());
}

impl App {
    /// 완료 명령을 정한 저장소에서 따로 한 작업을 끝내고 승인 화면을 연다.
    fn finish_apart(&mut self, repo: &Repo) {
        self.crowd(repo);
        self.keys("enter");
        let folder = repo.top().display().to_string();
        self.edit_settings(|s| {
            s.folder_checks.insert(folder, "make test".into());
        });
        self.see(vec![outside(&repo.top(), "idle")]);
        self.work_and_answer(0, "a.txt");
        self.tick(AT);
        self.keys("escape cmd-i");
        self.wait(500);
    }

    fn landed(&self) -> usize {
        self.view
            .read_with(&self.cx, |v, _| v.settings().landed.len())
    }

    /// 첫 세션을 앱에서 끝낸다.
    fn end_first(&mut self) {
        self.click("세션 지도");
        self.right_click("session-claude:0");
        self.click("menu-세션 끝내기");
        self.keys("enter");
        for _ in 0..4 {
            self.tick(AT);
        }
        self.keys("escape cmd-i");
        self.wait(500);
    }
}

#[gpui::test]
async fn a_merge_that_fails_in_the_real_folder_can_be_undone_and_fixed(cx: &mut TestAppContext) {
    let repo = Repo::new("undo-fix");
    let mut app = App::open(cx).await;
    app.finish_apart(&repo);
    app.click("ask-0-합치기");
    assert!(repo.top().join("a.txt").exists(), "{}", app.warning());
    assert_eq!(app.landed(), 1);

    // 따로 확인할 때는 통과했지만 원래 폴더에서는 실패한다.
    app.log.lock().unwrap().code = 1;
    app.tick(AT);
    assert_eq!(app.log.lock().unwrap().checks.len(), 2);
    app.wait(500);
    assert!(app.sees("ask-0-되돌리기") && app.sees("ask-0-다시 확인"));
    app.calls();
    app.click("ask-0-되돌리고 고치게 하기");
    assert!(!repo.top().join("a.txt").exists(), "{}", app.warning());
    assert!(app.cwds()[0].join("a.txt").exists(), "작업은 남아 있다");
    let sent = app.calls().join("\n");
    assert!(
        sent.contains("되돌렸습니다") && sent.contains("그대로 살아"),
        "{sent}"
    );
    assert_eq!(app.landed(), 0);

    app.log.lock().unwrap().code = 0;
    app.event(0, Update::Working);
    app.tick(AT);
    app.work_and_answer(0, "b.txt");
    app.tick(AT);
    app.wait(500);
    app.click("ask-0-합치기");
    for file in ["a.txt", "b.txt"] {
        assert!(repo.top().join(file).exists(), "{file}: {}", app.warning());
    }
    app.tick(AT);
    assert_eq!(app.landed(), 0, "통과하면 더 묻지 않는다");
    assert!(!app.sees("ask-0"));
}

#[gpui::test]
async fn a_failed_merge_can_be_kept_or_checked_again(cx: &mut TestAppContext) {
    let repo = Repo::new("undo-keep");
    let mut app = App::open(cx).await;
    app.finish_apart(&repo);
    app.click("ask-0-합치기");
    app.log.lock().unwrap().code = 1;
    // 다른 세션이 고치는 중이면 끝난 뒤에 확인한다.
    app.see(vec![outside(&repo.top(), "busy")]);
    app.tick(AT);
    assert_eq!(app.log.lock().unwrap().checks.len(), 1);
    app.see(vec![outside(&repo.top(), "idle")]);
    app.tick(AT);
    app.wait(500);
    app.click("ask-0-다시 확인");
    assert_eq!(app.log.lock().unwrap().checks.len(), 3);
    app.wait(500);
    app.click("ask-0-그대로 두기");
    app.tick(AT);
    assert_eq!((app.landed(), app.sees("ask-0")), (0, false));
    assert!(repo.top().join("a.txt").exists());
}

#[gpui::test]
async fn work_left_by_an_ended_session_is_merged_from_approvals(cx: &mut TestAppContext) {
    let repo = Repo::new("left-merge");
    let mut app = App::open(cx).await;
    app.finish_apart(&repo);
    app.click("ask-0-나중에");
    app.end_first();
    app.click("ask-0-합치기");
    assert!(repo.top().join("a.txt").exists(), "{}", app.warning());
    app.tick(AT);
    assert!(!app.sees("ask-0"));
}

#[gpui::test]
async fn work_left_by_an_ended_session_is_resumed_or_discarded(cx: &mut TestAppContext) {
    let repo = Repo::new("left-drop");
    let mut app = App::open(cx).await;
    app.finish_apart(&repo);
    let cwd = app.cwds().remove(0);
    app.end_first();
    app.click("ask-0-이어서 하기");
    assert_eq!(app.purpose(), Purpose::Compose);
    app.text("마저 하기");
    app.keys("enter");
    let folder = app.view.read_with(&app.cx, |v, _| v.draft_folder());
    assert_eq!(folder, Some(cwd.clone()));

    app.keys("escape escape escape cmd-i");
    app.wait(500);
    app.click("ask-0-지우기");
    app.keys("enter");
    assert!(cwd.exists(), "확인어를 적기 전에는 지우지 않는다");
    app.keys("escape");
    assert_eq!(app.purpose(), Purpose::Inbox, "취소하면 보던 곳으로");
    app.wait(500);
    app.click("ask-0-지우기");
    app.text("삭제");
    app.keys("enter");
    assert!(!cwd.exists(), "{}", app.warning());
    app.tick(AT);
    assert!(!app.sees("ask-0"));
}

fn question(text: &str, many: bool, options: &[&str]) -> jihwi_core::session::Question {
    jihwi_core::session::Question {
        id: text.into(),
        text: text.into(),
        options: options
            .iter()
            .map(|label| jihwi_core::session::Pick {
                label: (*label).into(),
                about: String::new(),
            })
            .collect(),
        many,
        secret: false,
    }
}

impl App {
    fn choose(&mut self, session: usize, id: &str, questions: &[(&str, bool, &[&str])]) {
        let questions = questions.iter().map(|(t, m, o)| question(t, *m, o));
        self.event(
            session,
            Update::Ask(Ask {
                id: id.into(),
                title: "물음".into(),
                detail: String::new(),
                risk: None,
                wants: Wants::Choose(questions.collect()),
            }),
        );
    }
}

#[gpui::test]
async fn a_question_is_answered_in_the_chat(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.text("적던 글");
    app.choose(
        0,
        "q",
        &[
            ("저장소?", false, &["SQLite", "파일"]),
            ("언어?", true, &["한국어", "영어"]),
        ],
    );
    app.wait(500);
    app.keys("cmd-y");
    assert!(app.calls().is_empty(), "고르지 않으면 보내지 않는다");
    assert!(app.warning().contains("1번째"), "{}", app.warning());
    // 하나만 고르는 물음은 고르면 다음으로 간다.
    app.keys("down enter");
    app.keys("enter down enter");
    app.keys("cmd-y");
    assert_eq!(app.calls(), [r#"0 reply q [["파일"], ["한국어", "영어"]]"#]);
    assert_eq!(
        app.chat().last().unwrap(),
        &Line::You("저장소?\n→ 파일\n\n언어?\n→ 한국어, 영어".into())
    );
    // 적던 글은 답이 되지 않고 돌아온다.
    app.keys("enter");
    assert!(app.calls().last().unwrap().contains("적던 글"));
}

#[gpui::test]
async fn a_written_answer_replaces_the_choice(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.choose(0, "q1", &[("저장소?", false, &["SQLite", "파일"])]);
    app.wait(500);
    app.click("pick-0-0-0");
    app.text("둘 다 아니고 메모리에");
    app.keys("enter");
    assert_eq!(app.calls(), [r#"0 reply q1 [["둘 다 아니고 메모리에"]]"#]);
    app.choose(0, "q2", &[("저장소?", false, &["SQLite", "파일"])]);
    app.wait(500);
    app.text("적다가");
    app.click("pick-0-0-1");
    app.click("press-답 보내기");
    app.choose(0, "q3", &[("저장소?", false, &["SQLite"])]);
    app.wait(500);
    app.click("press-알아서 정하게 하기");
    assert_eq!(
        app.calls(),
        [r#"0 reply q2 [["파일"]]"#, "0 answer q3 false"]
    );
}

#[gpui::test]
async fn questions_are_answered_from_approvals(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    app.begin("가", "claude:a");
    app.begin("나", "claude:b");
    let ask: &[(&str, bool, &[&str])] = &[("어느 쪽?", false, &["왼쪽", "오른쪽"])];
    app.choose(0, "a", ask);
    app.choose(1, "b", ask);
    app.keys("escape cmd-i");
    app.wait(500);
    assert_eq!(app.purpose(), Purpose::Inbox);
    // 둘째 카드의 선택지를 눌러도 그 카드의 답이 된다.
    app.click("pick-1-0-1");
    app.wait(500);
    app.click("ask-1-답 보내기");
    let first = app.calls();
    assert!(
        first.len() == 1 && first[0].ends_with(r#"[["오른쪽"]]"#),
        "{first:?}"
    );
    app.wait(500);
    app.keys("enter");
    assert!(app.calls().is_empty(), "고르기만 하고 보내지는 않는다");
    app.keys("right enter");
    let second = app.calls();
    assert!(
        second.len() == 1 && second[0].ends_with(r#"[["왼쪽"]]"#),
        "{second:?}"
    );
    assert_ne!(first[0].split(' ').next(), second[0].split(' ').next());
}

const ISSUE: &str = r#"
name = "이슈 처리"
merge = true
[[triggers]]
kind = "issue"
label = "jihwi"
[[steps]]
key = "a"
title = "고치기"
task = "고쳐"
check = "make test"
duty = "t0-machine"
"#;

/// GitHub 주소의 원격과 가짜 gh. 받은 인자는 `gh.log`에 남는다.
fn fake_github(repo: &Repo) -> Gh {
    use std::os::unix::fs::PermissionsExt;
    let root = &repo.0;
    repo.git(&["init", "-q", "--bare", "-b", "main", "../far.git"]);
    let url = "https://github.com/acme/shop.git";
    let to = format!("url.{}.insteadOf", root.join("far.git").display());
    repo.git(&["config", &to, url]);
    repo.git(&["remote", "add", "origin", url]);
    repo.git(&["push", "-q", "origin", "main"]);
    let issue = |n: u32| {
        format!(
            r#"{{"number":{n},"title":"버튼 {n}","url":"https://github.com/acme/shop/issues/{n}","body":"안 눌림","author":{{"login":"kim"}}}}"#
        )
    };
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1 $2\" in\n\"issue list\") echo '[{},{}]';;\n\"pr create\") echo https://github.com/acme/shop/pull/7;;\n\"pr view\") cat '{}';;\n\"issue view\") echo '{{\"state\":\"CLOSED\",\"labels\":[]}}';;\n\"run view\") echo 'panicked at shop.rs';;\n\"api --hostname=github.com\") case \"$3\" in *check-runs*) echo '{{\"check_runs\":[]}}';; *) echo '[]';; esac;;\nesac\n",
        root.join("gh.log").display(),
        issue(9),
        issue(3),
        root.join("pr.json").display(),
    );
    let file = root.join("gh");
    std::fs::write(&file, script).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    Gh(file)
}

#[gpui::test]
async fn a_labelled_issue_becomes_a_pull_request_only_when_a_person_says_so(
    cx: &mut TestAppContext,
) {
    let repo = Repo::new("issue");
    let gh = fake_github(&repo);
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("fix", ISSUE)]);
    app.view.update(&mut app.cx, |view, _| view.replace_gh(gh));
    app.tick("2026-12-31T09:00:00");
    app.wait(300);
    assert_eq!(
        app.started(),
        1,
        "번호가 작은 것부터 하나만: {}",
        app.warning()
    );
    app.tick("2026-12-31T09:00:01");
    app.wait(61_000);
    app.tick("2026-12-31T09:01:02");
    app.wait(300);
    assert_eq!(app.started(), 1, "도는 동안에는 더 맡지 않는다");

    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    std::fs::write(cwd.join("a.txt"), "a").unwrap();
    app.say(0, "고침");
    app.tick("2026-12-31T09:01:03");
    app.wait(300);
    assert!(!repo.top().join("a.txt").exists(), "앱이 합치지 않는다");
    let log = || std::fs::read_to_string(repo.0.join("gh.log")).unwrap();
    assert!(!log().contains("pr create"), "앱이 올리지 않는다");

    app.keys("escape cmd-i");
    app.wait(500);
    app.click("ask-0-PR 만들기");
    app.wait(300);
    assert!(!log().contains("pr create"), "확인 창에서 한 번 더 묻는다");
    app.keys("enter");
    app.wait(1000);
    assert!(app.warning().contains("pull/7"), "{}", app.warning());
    let said = log();
    assert!(
        said.contains("--title=버튼 3 (#3)") && said.contains("Closes #3"),
        "{said}"
    );
    let branches = repo.git(&["ls-remote", "--heads", "origin"]);
    assert!(
        branches.contains("refs/heads/jihwi/issue-3-1"),
        "{branches}"
    );
    assert!(!repo.top().join("a.txt").exists(), "원래 폴더는 그대로");

    app.wait(61_000);
    app.tick("2026-12-31T09:03:00");
    app.wait(300);
    assert_eq!(
        app.started(),
        2,
        "끝나면 다음 이슈를 맡는다: {}",
        app.warning()
    );
}

/// 올린 PR을 GitHub이 어떻게 보는지 정한다.
fn show_pull(repo: &Repo, state: &str, failed: bool) {
    let head = repo.git(&["ls-remote", "origin", "refs/heads/jihwi/issue-3-1"]);
    let head = head.split_whitespace().next().unwrap_or_default();
    let end = if failed { "FAILURE" } else { "SUCCESS" };
    let text = format!(
        r#"{{"state":"{state}","mergeable":"MERGEABLE","headRefOid":"{head}","statusCheckRollup":[{{"name":"test","status":"COMPLETED","conclusion":"{end}","detailsUrl":"https://github.com/acme/shop/actions/runs/1/job/2"}}]}}"#
    );
    std::fs::write(repo.0.join("pr.json"), text).unwrap();
}

impl App {
    /// 이슈를 맡아 고치고 PR까지 올린다.
    fn open_pull(&mut self, repo: &Repo) {
        let gh = fake_github(repo);
        self.load_flows(repo, &[("fix", ISSUE)]);
        self.view
            .update(&mut self.cx, |view, _| view.replace_gh(gh));
        self.tick("2026-12-31T09:00:00");
        self.wait(300);
        let cwd = self.log.lock().unwrap().specs[0].cwd.clone();
        std::fs::write(cwd.join("a.txt"), "a").unwrap();
        self.say(0, "고침");
        self.tick("2026-12-31T09:00:03");
        self.wait(300);
        self.keys("escape cmd-i");
        self.wait(500);
        self.click("ask-0-PR 만들기");
        self.wait(300);
        self.keys("enter");
        self.wait(1000);
        assert!(self.warning().contains("pull/7"), "{}", self.warning());
        // 다음 이슈를 맡지 않게 멈춰 둔 것과 같은 효과를 낸다.
        let log = std::fs::read_to_string(repo.0.join("gh")).unwrap();
        let log = log.replace(r#""number":9"#, r#""number":3"#);
        std::fs::write(repo.0.join("gh"), log).unwrap();
    }

    /// 1분이 지나 PR을 다시 읽는다.
    fn look_again(&mut self, time: &str) {
        self.wait(61_000);
        self.tick(time);
        self.wait(500);
        self.tick(time);
        self.wait(500);
    }

    fn watched(&self) -> Option<String> {
        self.view.read_with(&self.cx, |v, _| {
            let mut runs = v.all_runs();
            runs.find_map(|r| r.watch.as_ref().map(|w| w.status()))
        })
    }
}

#[gpui::test]
async fn a_failed_check_is_fixed_and_pushed_only_when_a_person_says_so(cx: &mut TestAppContext) {
    let repo = Repo::new("pull-ci");
    let mut app = App::open(cx).await;
    app.open_pull(&repo);
    assert!(app.watched().unwrap().contains("PR #7"));
    let rooms = repo.0.join("jihwi/worktrees");
    let left = || std::fs::read_dir(&rooms).map_or(0, |d| d.count());

    show_pull(&repo, "OPEN", false);
    app.look_again("2026-12-31T09:02:00");
    let status = app.watched().unwrap();
    assert!(
        status.contains("합칠 수 있음"),
        "{status} {}",
        app.warning()
    );
    assert_eq!(app.started(), 1);

    show_pull(&repo, "OPEN", true);
    app.look_again("2026-12-31T09:04:00");
    assert_eq!(
        app.started(),
        2,
        "실패하면 새 세션에 맡긴다: {}",
        app.warning()
    );
    let (cwd, prompt) = {
        let log = app.log.lock().unwrap();
        (log.specs[1].cwd.clone(), format!("{:?}", log.specs[1]))
    };
    assert!(cwd.join("a.txt").exists(), "PR 위에서 고친다");
    assert!(prompt.contains("panicked at shop.rs") || app.calls().join("\n").contains("panicked"));
    std::fs::write(cwd.join("a.txt"), "고침").unwrap();
    app.say(1, "고침");
    app.look_again("2026-12-31T09:06:00");
    let far = || repo.git(&["ls-remote", "origin", "refs/heads/jihwi/issue-3-1"]);
    let before = far();
    app.keys("escape cmd-i");
    app.wait(500);
    assert!(
        app.sees("ask-0-PR에 더 올리기"),
        "{:?} {}",
        app.flow_phases(),
        app.warning()
    );
    app.click("ask-0-PR에 더 올리기");
    app.wait(300);
    assert_eq!(far(), before, "사람이 확인하기 전에는 올리지 않는다");
    let detail = app.view.read_with(&app.cx, |v, _| v.confirm_detail());
    let detail = detail.unwrap();
    assert!(
        detail.contains("고친 세션의 답") && !detail.contains("충돌"),
        "{detail}"
    );
    app.keys("enter");
    app.wait(1000);
    assert_ne!(far(), before, "{}", app.warning());
    assert!(app.warning().contains("PR에 올림"), "{}", app.warning());
    assert_eq!(left(), 0, "기다리는 동안 작업용 폴더를 남기지 않는다");

    show_pull(&repo, "MERGED", false);
    app.look_again("2026-12-31T09:08:00");
    assert_eq!(app.watched(), None);
    assert!(app.warning().contains("합쳐짐"), "{}", app.warning());
    let log = std::fs::read_to_string(repo.0.join("gh.log")).unwrap();
    assert_eq!(log.matches("pr create").count(), 1);
}

#[gpui::test]
async fn a_fix_without_changes_is_shown_and_a_person_can_take_the_pull(cx: &mut TestAppContext) {
    let repo = Repo::new("pull-mine");
    let mut app = App::open(cx).await;
    app.open_pull(&repo);
    show_pull(&repo, "OPEN", true);
    app.look_again("2026-12-31T09:02:00");
    assert_eq!(app.started(), 2, "{}", app.warning());
    app.say(1, "러너의 네트워크 문제라 고칠 것이 없음");
    app.look_again("2026-12-31T09:04:00");
    assert_eq!(app.started(), 2, "같은 커밋에 되풀이하지 않는다");
    app.keys("escape cmd-i");
    app.wait(500);
    assert!(app.sees("ask-0-내가 맡기") && app.sees("ask-0-다시 맡기기"));
    app.click("ask-0-내가 맡기");
    app.wait(300);
    assert!(app.watched().unwrap().contains("내가 맡음"));
    app.look_again("2026-12-31T09:06:00");
    assert_eq!(app.started(), 2, "맡은 동안에는 띄우지 않는다");
    show_pull(&repo, "CLOSED", true);
    app.look_again("2026-12-31T09:08:00");
    assert_eq!(app.watched(), None);
}

#[gpui::test]
async fn work_stops_when_its_issue_is_cancelled(cx: &mut TestAppContext) {
    let repo = Repo::new("issue-gone");
    let gh = fake_github(&repo);
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("fix", ISSUE)]);
    app.view.update(&mut app.cx, |view, _| view.replace_gh(gh));
    app.tick("2026-12-31T09:00:00");
    app.wait(300);
    assert_eq!(app.started(), 1, "{}", app.warning());
    let script = std::fs::read_to_string(repo.0.join("gh")).unwrap();
    let script = script.replace(r#""number":3"#, r#""number":9"#);
    std::fs::write(repo.0.join("gh"), script).unwrap();
    app.look_again("2026-12-31T09:02:00");
    assert_eq!(app.flow_phases(), [[Phase::Stopped]], "{}", app.warning());
    app.look_again("2026-12-31T09:04:00");
    app.keys("escape cmd-i");
    app.wait(500);
    app.click("ask-0-이어 하기");
    app.wait(300);
    assert_eq!(app.flow_phases()[0], [Phase::Running], "{}", app.warning());
    app.look_again("2026-12-31T09:06:00");
    assert_eq!(
        app.flow_phases()[0],
        [Phase::Running],
        "사람이 정한 것을 뒤집지 않는다"
    );
}

#[gpui::test]
async fn an_issue_start_is_added_and_its_label_changed_by_clicking(cx: &mut TestAppContext) {
    let repo = Repo::new("issue-add");
    let gh = fake_github(&repo);
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    app.view.update(&mut app.cx, |view, _| view.replace_gh(gh));
    app.keys("cmd-r");
    app.text("+이슈");
    app.keys("enter");
    let label = |app: &App| {
        let view = app.view.read_with(&app.cx, |v, _| v.workflows().to_vec());
        match view[0].triggers.last() {
            Some(Trigger::Issue { label, .. }) => label.clone(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(label(&app), "jihwi");
    app.click("press-라벨 바꾸기");
    app.text("bug");
    app.keys("enter");
    assert_eq!(label(&app), "jihwibug", "{}", app.warning());
}

#[gpui::test]
async fn session_diff_viewer_and_external_handoff_work_end_to_end(cx: &mut TestAppContext) {
    use jihwi_core::external::ExternalApp;
    use std::path::PathBuf;

    let repo = Repo::new("diff-ext");
    let mut app = App::open(cx).await;
    let opened: Arc<Mutex<Vec<(ExternalApp, PathBuf)>>> = Arc::default();
    let seen = opened.clone();
    app.view.update(&mut app.cx, |v, cx| {
        v.replace_opener(
            vec![
                ExternalApp::Cursor,
                ExternalApp::Terminal,
                ExternalApp::Finder,
            ],
            Arc::new(move |ext, path| {
                seen.lock().unwrap().push((ext, path.to_path_buf()));
                Ok(())
            }),
        );
        v.set_facts(
            vec![Fact::Node {
                address: "claude:seed".into(),
                agent: "claude".into(),
                label: "기존".into(),
                state: "idle".into(),
                cwd: Some(repo.top().display().to_string()),
                pid: None,
                model: None,
            }],
            cx,
        );
    });
    app.begin("코드 고치기", "claude:a");
    std::fs::write(repo.top().join("hello.rs"), "pub fn hi() -> i32 { 42 }\n").unwrap();
    app.now();
    assert!(
        app.sees("chat-diff"),
        "git 폴더에서는 변경 보기 단추가 나온다"
    );
    assert!(app.sees("chat-open-external"), "외부 앱 열기 단추가 나온다");

    // 인앱 코드 Diff 모달 열기 -> 파일 확인 -> Esc로 닫기
    app.click("chat-diff");
    app.wait(400);
    assert!(app.sees("diff-modal"));
    assert!(app.sees("diff-file-hello.rs"));
    app.click("diff-file-hello.rs");
    app.keys("escape");
    assert!(!app.sees("diff-modal"));

    // 외부 에디터(Cursor)로 원클릭 열기
    app.click("chat-open-external");
    app.click("menu-Cursor");
    app.wait(200);
    let log = opened.lock().unwrap().clone();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].0, ExternalApp::Cursor);
    assert_eq!(
        log[0].1.canonicalize().unwrap(),
        repo.top().canonicalize().unwrap()
    );
    assert!(
        app.warning().contains("Cursor에서 열음"),
        "{}",
        app.warning()
    );
}

#[gpui::test]
async fn inbox_urgency_tabs_filter_requests_and_expand_inline_diff(cx: &mut TestAppContext) {
    let repo = Repo::new("inbox-tabs");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[]);
    let bot = keeper::templates()[0].0.clone();
    app.library(&repo).save_bot(&bot).unwrap();
    app.library(&repo).teach(&bot.id, "기본 기억").unwrap();
    app.library(&repo)
        .remember(&bot.id, "기억: 테스트는 cargo test로 실행", "작업")
        .unwrap();
    app.view.update(&mut app.cx, |v, cx| {
        v.set_facts(
            vec![Fact::Node {
                address: "claude:busy".into(),
                agent: "claude".into(),
                label: "먼저 일하는 세션".into(),
                state: "busy".into(),
                cwd: Some(repo.top().display().to_string()),
                pid: None,
                model: None,
            }],
            cx,
        );
    });
    // 1) 겹쳐서 워크트리에 뜬 쉬는 세션 (합치기 · PR 버킷)
    app.begin("쿠폰 넣기", "claude:wt");
    let wt_cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    std::fs::write(wt_cwd.join("coupon.rs"), "pub fn coupon() -> u32 { 5 }\n").unwrap();
    app.say(0, "끝");
    app.tick("2026-12-31T09:00:00");
    app.wait(500);

    // 2) 별도 세션의 긴급 승인 요청 (긴급 버킷)
    app.begin("테스트 실행", "claude:ask");
    app.event(
        1,
        Update::Ask(Ask {
            id: "cmd-1".into(),
            title: "Bash".into(),
            detail: "cargo test".into(),
            risk: None,
            wants: Wants::Command,
        }),
    );
    app.keys("escape cmd-i");
    app.wait(500);

    assert!(app.sees("inbox-tab-전체"));
    assert!(app.sees("inbox-tab-긴급"));
    assert!(app.sees("inbox-tab-합치기 · PR"));
    assert!(app.sees("inbox-tab-봇 · 제안"));

    // 긴급 탭: 명령 승인만 보이고 기억 후보는 숨는다.
    app.click("inbox-tab-긴급");
    assert!(app.sees("ask-0-허용"));
    assert!(!app.sees("ask-0-기억하기"));

    // 합치기 · PR 탭: 워크트리 작업의 인라인 diff를 펼쳐 볼 수 있다.
    app.click("inbox-tab-합치기 · PR");
    assert!(app.sees("ask-0-합치기"));
    assert!(app.sees("ask-0-diff"));
    app.click("ask-0-diff");
    assert!(app.sees("diff-file-coupon.rs"));

    // 봇 · 제안 탭: 기억 후보만 보인다.
    app.click("inbox-tab-봇 · 제안");
    assert!(app.sees("ask-0-기억하기"));
    assert!(!app.sees("ask-0-허용"));

    // 전체 탭으로 복귀
    app.click("inbox-tab-전체");
    assert!(app.sees("ask-0-허용"));
}

#[gpui::test]
async fn graph_zoom_fit_and_worktree_folder_name_and_draft_edit(cx: &mut TestAppContext) {
    let repo = Repo::new("shop");
    let gh = fake_github(&repo);
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("fix", ISSUE)]);
    app.view.update(&mut app.cx, |view, _| view.replace_gh(gh));
    app.tick("2026-12-31T09:00:00");
    app.wait(300);

    // 워크트리 `/0`에서 도는 이슈 세션이 `0`이 아니라 원래 폴더 이름으로 표시된다.
    let expected = repo
        .top()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let labels = app
        .view
        .read_with(&app.cx, |v, _| v.all_session_folder_labels());
    assert!(
        labels.iter().any(|l| l == &expected) && !labels.iter().any(|l| l == "0"),
        "워크트리 폴더명이 0이 아니라 {expected}로 표시된다: {labels:?}"
    );

    // 지도 확대/축소/초기화/맞추기
    app.keys("escape");
    assert!(app.sees("graph-zoom-out"));
    assert!(app.sees("graph-fit"));
    app.click("graph-zoom-out");
    let z1 = app.view.read_with(&app.cx, |v, _| v.graph_zoom());
    assert!(z1 < 1.0, "축소됨: {z1}");
    app.click("graph-zoom-reset");
    let z2 = app.view.read_with(&app.cx, |v, _| v.graph_zoom());
    assert!((z2 - 1.0).abs() < 0.01, "초기화됨: {z2}");
    app.keys("cmd-=");
    let z3 = app.view.read_with(&app.cx, |v, _| v.graph_zoom());
    assert!(z3 > 1.0, "단축키 확대됨: {z3}");
    app.click("graph-fit");
    let z4 = app.view.read_with(&app.cx, |v, _| v.graph_zoom());
    assert!((0.6..=1.0).contains(&z4), "맞추기 범위: {z4}");

    // 새 작업 2단계에서 `글 고치기` 단추로 바로 글 편집 화면으로 돌아온다.
    app.keys("cmd-n");
    app.text("테스트 문구");
    app.keys("enter");
    assert!(app.sees("draft-edit-prompt"));
    app.click("draft-edit-prompt");
    assert_eq!(app.purpose(), Purpose::Compose);
}

#[gpui::test]
async fn large_diff_does_not_squish_file_cards_and_supports_collapse_all(cx: &mut TestAppContext) {
    let repo = Repo::new("diff-large");
    let mut app = App::open(cx).await;
    app.view.update(&mut app.cx, |v, cx| {
        v.set_facts(
            vec![Fact::Node {
                address: "claude:seed".into(),
                agent: "claude".into(),
                label: "기존".into(),
                state: "idle".into(),
                cwd: Some(repo.top().display().to_string()),
                pid: None,
                model: None,
            }],
            cx,
        );
    });
    app.begin("파일 많이 고치기", "claude:many");
    for i in 0..12 {
        let content: String = (0..35)
            .map(|line| format!("pub fn f_{i}_{line}() -> usize {{ {line} }}\n"))
            .collect();
        std::fs::write(repo.top().join(format!("file_{i:02}.rs")), content).unwrap();
    }
    app.now();
    app.click("chat-diff");
    app.wait(500);
    assert!(app.sees("diff-modal"));
    assert!(app.sees("live-diff-toggle-all"));

    // 스크롤 컨테이너 안에서 파일 카드 헤더가 압축되지 않고 정상 높이를 유지해야 한다.
    let first_header = app
        .cx
        .debug_bounds("diff-file-file_00.rs")
        .expect("첫 파일 헤더가 보여야 한다");
    assert!(
        first_header.size.height >= gpui::px(24.0),
        "파일 헤더가 눌리지 않아야 함: {:?}",
        first_header.size
    );

    // 모두 접기를 누르면 카드가 모두 접혀 마지막 파일 헤더까지 바로 보인다.
    app.click("live-diff-toggle-all");
    app.now();
    let last_header = app
        .cx
        .debug_bounds("diff-file-file_11.rs")
        .expect("모두 접기 후 마지막 파일 헤더가 보여야 한다");
    assert!(
        last_header.size.height >= gpui::px(24.0),
        "접힌 파일 헤더도 정상 높이여야 함: {:?}",
        last_header.size
    );
}

#[gpui::test]
async fn a_fixed_file_takes_its_warning_away(cx: &mut TestAppContext) {
    let repo = Repo::new("flow-unread");
    let mut app = App::open(cx).await;
    app.load_flows(&repo, &[("tidy", SOLO)]);
    app.tick("2027-01-01T09:00:00");
    let file = repo.0.join("jihwi/workflows/tidy.toml");
    let good = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("merge = \"person\"\n{good}")).unwrap();
    app.tick("2027-01-01T09:00:01");
    assert!(
        app.warning().starts_with("읽지 못한 파일"),
        "{}",
        app.warning()
    );
    std::fs::write(&file, good).unwrap();
    app.tick("2027-01-01T09:00:02");
    assert_eq!(app.warning(), "");
}

#[gpui::test]
async fn a_long_command_is_shown_whole_before_it_is_allowed(cx: &mut TestAppContext) {
    let repo = Repo::new("long-ask");
    let mut app = App::open(cx).await;
    app.run_in(&repo, vec![piece("가", &[], "a"), piece("나", &[], "b")]);
    for session in [0, 1] {
        app.event(
            session,
            Update::Ask(Ask {
                id: format!("r{session}"),
                title: "Bash".into(),
                detail: "echo 줄\n".repeat(40),
                risk: None,
                wants: Wants::Other,
            }),
        );
    }
    app.keys("cmd-i");
    let tall = |app: &mut App, name| app.cx.debug_bounds(name).unwrap().size.height;
    assert!(!app.sees("ask-0-cut"), "고른 것은 모두 보인다");
    assert!(app.sees("ask-1-cut"), "줄인 것은 줄였다고 적는다");
    assert!(tall(&mut app, "ask-0") > tall(&mut app, "ask-1") * 2.);
    app.keys("down");
    assert!(app.sees("ask-0-cut") && !app.sees("ask-1-cut"));
}

#[gpui::test]
async fn a_review_is_shown_with_the_pull_request_and_can_be_sent_back(cx: &mut TestAppContext) {
    let repo = Repo::new("object");
    let gh = fake_github(&repo);
    let mut app = App::open(cx).await;
    let flow = format!(
        "{ISSUE}[[steps]]
key = \"b\"
title = \"검토\"
task = \"봐\"
after = [\"a\"]
reviews = [\"a\"]
read_only = true
"
    );
    app.load_flows(&repo, &[("fix", &flow)]);
    app.view.update(&mut app.cx, |view, _| view.replace_gh(gh));
    app.tick("2026-12-31T09:00:00");
    app.wait(300);
    let cwd = app.log.lock().unwrap().specs[0].cwd.clone();
    std::fs::write(cwd.join("a.txt"), "a").unwrap();
    app.say(0, "고침");
    app.wait(300);
    assert_eq!(app.started(), 2, "{}", app.warning());
    app.say(1, "이름이 어색하지만 동작은 맞음\n\n선택: 통과");
    app.wait(300);
    app.keys("escape cmd-i");
    app.wait(500);
    assert!(app.sees("ask-0-PR 만들기"));
    app.calls();
    app.click("ask-0-다시 고치기");
    app.wait(300);
    assert!(app.calls().is_empty(), "덧붙일 말부터 묻는다");
    app.keys("escape");
    app.wait(500);
    app.click("ask-0-다시 고치기");
    app.wait(300);
    app.cx.simulate_input("더 짧게");
    app.keys("enter");
    app.wait(300);
    assert!(
        !app.sees("ask-0-PR 만들기"),
        "고치는 동안에는 올리지 않는다"
    );
    let calls = app.calls().join("\n");
    assert!(calls.contains("이름이 어색하지만"), "{calls}");
    assert!(calls.contains("더 짧게"), "{calls}");
    let states: Vec<_> = app.view.read_with(&app.cx, |v, _| {
        let run = v.all_runs().next().unwrap();
        (0..run.parts.len()).map(|i| run.state(i)).collect()
    });
    assert_eq!(states, ["다시 고치는 중", "다시 검토 예정"]);
}

/// 지우라고 받은 빌드 폴더
type Cleared = Arc<Mutex<Vec<std::path::PathBuf>>>;

const GB: u64 = 1024 * 1024 * 1024;

/// `days`일 전에 마지막으로 쓴 3GB짜리 빌드 결과
fn built(folder: &std::path::Path, days: i64) -> Build {
    Build {
        folder: folder.join("target"),
        project: folder.to_owned(),
        bytes: 3 * GB,
        used_at: jiff::Timestamp::now().as_second() - days * 86_400 - 60,
        building: false,
    }
}

impl App {
    /// 디스크를 훑지 않고 이 목록을 찾은 것으로 친다.
    fn builds(&mut self, list: Vec<Build>) -> Cleared {
        let cleared = Cleared::default();
        let log = cleared.clone();
        self.view.update(&mut self.cx, |v, _| {
            v.replace_builds(
                Arc::new(move |_| list.clone()),
                Arc::new(move |b| {
                    log.lock().unwrap().push(b.folder.clone());
                    Ok(b.bytes)
                }),
            )
        });
        cleared
    }

    fn tick_now(&mut self) {
        let now = jiff::Zoned::now();
        self.view
            .update(&mut self.cx, |view, cx| view.flow_tick(&now, cx));
        self.cx.run_until_parked();
    }

    fn keep_tidy(&mut self, repo: &Repo, auto: bool) {
        self.load_flows(repo, &[]);
        let [(bot, _), ..] = keeper::templates();
        self.library(repo).save_bot(&bot).unwrap();
        self.edit_settings(|s| {
            let group = s.groups.entry("manager".into()).or_default();
            (group.auto, group.tidy) = (auto, 3);
        });
    }
}

#[gpui::test]
async fn a_bot_clears_builds_nobody_used_for_days(cx: &mut TestAppContext) {
    let repo = Repo::new("tidy-auto");
    let mut app = App::open(cx).await;
    app.keep_tidy(&repo, true);
    let place = |name: &str| std::path::Path::new("/w").join(name);
    let (old, held) = (built(&place("old"), 5), built(&place("held"), 5));
    let mut building = built(&place("building"), 5);
    building.building = true;
    let mut small = built(&place("small"), 5);
    small.bytes = 1024;
    let cleared = app.builds(vec![
        old.clone(),
        held,
        built(&place("new"), 1),
        building,
        small,
    ]);
    app.see(vec![outside(&place("held/src"), "busy")]);

    app.edit_settings(|s| s.hold = true);
    app.tick_now();
    app.tick_now();
    assert!(
        cleared.lock().unwrap().is_empty(),
        "멈춰 두면 지우지 않는다"
    );
    app.edit_settings(|s| s.hold = false);
    app.tick_now();
    app.tick_now();
    assert_eq!(*cleared.lock().unwrap(), [old.folder], "한 번만 지운다");
    assert_eq!(app.deeds(), ["일을 끝냄"]);
    assert!(app.warning().contains("3.0GB"), "{}", app.warning());
}

#[gpui::test]
async fn a_bot_asks_before_clearing_builds(cx: &mut TestAppContext) {
    let repo = Repo::new("tidy-ask");
    let mut app = App::open(cx).await;
    app.keep_tidy(&repo, false);
    let old = built(std::path::Path::new("/w/old"), 5);
    let cleared = app.builds(vec![old.clone()]);
    let waiting = |app: &App| app.view.read_with(&app.cx, |v, _| v.waiting());
    app.tick_now();
    assert_eq!(waiting(&app), 1);
    app.keys("cmd-i");
    app.wait(500);
    app.keys("cmd-shift-y");
    assert_eq!(waiting(&app), 0, "이번에는 두면 하루 동안 묻지 않는다");
    assert!(cleared.lock().unwrap().is_empty());

    // 맡은 폴더를 정하면 그 안의 것만 묻는다.
    let other = Repo::new("tidy-ask-2");
    app.keep_tidy(&other, false);
    app.edit_settings(|s| {
        let group = s.groups.get_mut("manager").unwrap();
        group.folders.insert("/elsewhere".into());
    });
    app.tick_now();
    assert_eq!(waiting(&app), 0);
}

#[gpui::test]
async fn builds_are_cleared_from_the_resource_window(cx: &mut TestAppContext) {
    let mut app = App::open(cx).await;
    let (a, b) = (
        built(std::path::Path::new("/w/a"), 0),
        built(std::path::Path::new("/w/b"), 2),
    );
    let cleared = app.builds(vec![a, b.clone()]);
    app.keys("cmd-u");
    app.click("resource-빌드 결과");
    app.keys("down enter");
    assert!(
        cleared.lock().unwrap().is_empty(),
        "한 번으로는 지우지 않는다"
    );
    app.keys("up down enter");
    assert!(cleared.lock().unwrap().is_empty(), "줄을 옮기면 처음부터다");
    app.keys("enter");
    assert_eq!(*cleared.lock().unwrap(), [b.folder]);
    app.keys("tab");
    assert!(app.cx.debug_bounds("build-clear-0").is_none());
}

#[gpui::test]
async fn a_field_at_the_bottom_shows_why_it_was_refused(cx: &mut TestAppContext) {
    let repo = Repo::new("field-fit");
    let mut app = App::open(cx).await;
    app.keep_tidy(&repo, false);
    app.click("봇");
    app.keys("enter");
    app.click("bot-tab-설정");
    // 앱의 가장 작은 창에서는 고른 줄이 화면 맨 아래에 걸린다.
    app.cx
        .simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    app.cx.run_until_parked();
    app.row(9);
    // 맨 아랫줄의 키 안내는 뺀다.
    let high = gpui::px(600.0 - 36.0);
    let inside = |app: &mut App, name: &'static str| {
        let bounds = app.cx.debug_bounds(name).expect(name);
        assert!(bounds.bottom() < high, "{name}: {bounds:?}");
    };
    app.keys("enter");
    inside(&mut app, "field-저장");
    app.keys("cmd-a");
    app.text("400");
    app.keys("enter");
    inside(&mut app, "field-warning");
    inside(&mut app, "field-저장");
}

#[gpui::test]
async fn the_days_before_clearing_are_typed_or_stepped(cx: &mut TestAppContext) {
    let repo = Repo::new("tidy-days");
    let mut app = App::open(cx).await;
    app.keep_tidy(&repo, true);
    app.edit_settings(|s| s.groups.get_mut("manager").unwrap().tidy = 0);
    let days = |app: &App| {
        app.view
            .read_with(&app.cx, |v, _| v.settings().groups["manager"].tidy)
    };
    let cleared = app.builds(vec![built(std::path::Path::new("/w/old"), 12)]);
    app.click("봇");
    app.keys("enter");
    app.click("bot-tab-설정");
    app.row(9);
    app.keys("right");
    assert_eq!(days(&app), 3, "켜면 3일부터");
    app.keys("right right left");
    assert_eq!(days(&app), 4, "하루씩 바뀐다");

    app.click("bot-안 쓰는 빌드 결과 지우기");
    app.keys("cmd-a");
    app.text("천");
    app.keys("enter");
    assert!(app.warning().contains("숫자로"), "{}", app.warning());
    assert_eq!(days(&app), 4);
    app.keys("cmd-a");
    app.text("10일");
    app.keys("enter");
    assert_eq!(days(&app), 10);

    // 바꾼 직후에는 지우지 않는다.
    app.tick_now();
    app.tick_now();
    assert!(cleared.lock().unwrap().is_empty());
    let later = jiff::Zoned::now() + jiff::Span::new().minutes(2);
    app.view
        .update(&mut app.cx, |view, cx| view.flow_tick(&later, cx));
    app.cx.run_until_parked();
    assert_eq!(cleared.lock().unwrap().len(), 1);

    app.click("bot-안 쓰는 빌드 결과 지우기");
    app.keys("cmd-a backspace enter");
    assert_eq!(days(&app), 0, "비우면 맡기지 않는다");
}
