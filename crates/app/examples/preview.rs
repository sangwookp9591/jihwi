//! 지어낸 세션으로 화면을 그려 PNG로 저장하고 프레임 시간을 잰다. 창은 뜨지 않는다.
//!
//! `cargo run --release -p jihwi-app --example preview -- <저장할 폴더>`

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::Context as _;
use gpui::{AnyWindowHandle, AppContext, HeadlessAppContext, WindowHandle, px, size};
use jihwi_app::{
    command::{
        self, CleanUp, Delete, Dismiss, MoveDown, MoveRight, MoveUp, NewWork, Open, OpenSettings,
        PlanWork, Proofs, ShowCommands, Verify,
    },
    icons,
    theme::{DARK, LIGHT, Theme},
    view::{BudgetLine, Jihwi},
    work::Sink,
};
use jihwi_core::{
    budget::BudgetState,
    errand::Task,
    model::{Certainty, Fact, LinkKind},
    planner,
    routing::Rules,
    run::{Journal, Phase, Run},
    session::{self, Agent, Ask, Choice, Pick, Provider, Question, Update, Wants},
    transcript::{Usage, Vital},
    verify::Outcome,
    workflow::{Fire, Library, Trigger, Workflow, example},
    worktree::Clash,
};

fn node(address: &str, agent: &str, label: &str, state: &str, cwd: &str) -> Fact {
    Fact::Node {
        address: address.into(),
        agent: agent.into(),
        label: label.into(),
        state: state.into(),
        cwd: Some(format!("/work/{cwd}")),
        pid: Some(4242 + address.bytes().map(u32::from).sum::<u32>()),
        model: None,
    }
}

fn link(id: usize, from: &str, to: &str, kind: LinkKind, certainty: Certainty, at: &str) -> Fact {
    Fact::Link {
        id: id.to_string(),
        from: from.into(),
        to: to.into(),
        kind,
        certainty,
        evidence: String::new(),
        at: Some(at.into()),
    }
}

fn sample() -> Vec<Fact> {
    use Certainty::*;
    use LinkKind::*;
    let (now, old) = ("2099-01-01T00:00:00Z", "2026-01-01T00:00:00Z");
    vec![
        node("lead", "claude", "결제 모듈 이전 총괄", "busy", "shop"),
        node("run", "orca-run", "결제 이전", "run", "shop"),
        node("w1", "claude", "환불 API 구현", "busy", "shop"),
        node("w2", "codex", "회귀 테스트 작성", "waiting", "shop"),
        node("w3", "agy", "화면 문구 검토", "idle", "shop"),
        node("sub", "claude-sub", "기존 호출부 조사", "active?", "shop"),
        node(
            "codex:b",
            "codex",
            "로그 수집기 성능 개선",
            "idle",
            "collector",
        ),
        node("claude:c", "claude", "문서 사이트 정리", "idle", "docs"),
        node("d", "agy", "아이콘 후보 비교", "waiting", "brand"),
        link(1, "lead", "run", Coordinates, Confirmed, old),
        link(2, "run", "w1", Spawned, Confirmed, old),
        link(3, "run", "w2", Spawned, Confirmed, old),
        link(4, "run", "w3", Spawned, Confirmed, old),
        link(5, "w1", "sub", Spawned, Inferred, old),
        link(6, "w1", "w2", Messaged, Confirmed, now),
        link(7, "w3", "lead", Messaged, Confirmed, old),
        link(8, "w3", "gone", Messaged, Confirmed, old),
    ]
}

/// 주소, 모델, effort, 쓴 토큰, 전체 토큰
const VITALS: [(&str, &str, &str, u64, u64); 8] = [
    ("lead", "claude-opus-5-6", "high", 212_000, 400_000),
    ("w1", "claude-sonnet-5-6", "medium", 344_000, 400_000),
    ("w2", "gpt-6.2-sol", "medium", 91_000, 828_400),
    ("w3", "gemini-4-neon", "medium", 130_000, 1_048_576),
    ("sub", "claude-haiku-5-5", "low", 24_000, 400_000),
    ("codex:b", "gpt-6.3-astra", "high", 610_000, 828_400),
    ("claude:c", "claude-sonnet-5-6", "low", 58_000, 400_000),
    ("d", "gemini-helium", "low", 27_000, 1_048_576),
];

fn large() -> Vec<Fact> {
    let name = |i: usize| format!("s{i:03}");
    let mut facts: Vec<Fact> = (0..200)
        .map(|i| node(&name(i), "claude", &format!("작업 {i}"), "busy", "big"))
        .collect();
    for i in 0..2000 {
        let from = (i * 37 + i / 200) % 200;
        let to = (from + 1 + (i * 13) % 199) % 200;
        let kind = if i % 10 == 0 {
            LinkKind::Spawned
        } else {
            LinkKind::Messaged
        };
        let certainty = if i % 20 == 0 {
            Certainty::Inferred
        } else {
            Certainty::Confirmed
        };
        facts.push(link(
            i,
            &name(from),
            &name(to),
            kind,
            certainty,
            "2026-01-01T00:00:00Z",
        ));
    }
    facts
}

fn show(
    cx: &mut HeadlessAppContext,
    facts: &[Fact],
    theme: Theme,
) -> anyhow::Result<WindowHandle<Jihwi>> {
    let window = cx.open_window(size(px(1320.0), px(820.0)), |window, cx| {
        cx.new(|cx| {
            let mut view = Jihwi::new(window, cx);
            view.theme = Some(theme);
            // 상표가 든 그림을 저장소에 올리지 않도록 원할 때만 불러온다.
            if std::env::var_os("JIHWI_PREVIEW_ICONS").is_some() {
                view.icons = icons::load();
            }
            for (address, model, effort, used, size) in VITALS {
                let vital = Vital {
                    model: Some(model.into()),
                    effort: Some(effort.into()),
                    usage: Some(Usage {
                        used,
                        size: Some(size),
                        assumed: false,
                    }),
                    working: None,
                    quiet: None,
                    answer: None,
                };
                view.vitals.insert(address.into(), vital);
            }
            view.set_facts(facts.to_vec(), cx);
            let budget = |name: &str, state, note: &str| BudgetLine {
                name: name.into(),
                state,
                note: Some(note.into()),
            };
            view.set_budgets(
                vec![
                    budget(
                        "claude",
                        BudgetState::Normal,
                        "주간 48% 씀, 초기화까지 5일 남음",
                    ),
                    budget(
                        "codex",
                        BudgetState::Ample,
                        "주간 9% 씀, 초기화까지 6일 남음",
                    ),
                    budget(
                        "agy",
                        BudgetState::Low,
                        "5시간 82% 씀, 초기화까지 2시간 남음",
                    ),
                ],
                cx,
            );
            view
        })
    })?;
    cx.run_until_parked();
    Ok(window)
}

/// 아무 일도 하지 않는 가짜 CLI로 새 작업, 승인, 확인 화면을 찍는다.
fn works(
    cx: &mut HeadlessAppContext,
    theme: Theme,
    out: &std::path::Path,
    name: &str,
) -> anyhow::Result<()> {
    let folder = |name: &str| {
        let path = PathBuf::from("/tmp").join("jihwi-preview").join(name);
        std::fs::create_dir_all(&path).map(|()| path.display().to_string())
    };
    let mut facts = sample();
    for fact in &mut facts {
        if let Fact::Node { cwd: Some(cwd), .. } = fact {
            *cwd = folder(cwd.trim_start_matches("/work/"))?;
        }
    }
    let window = show(cx, &facts, theme)?;
    let any = window.into();
    let sink: Arc<Mutex<Option<Sink>>> = Arc::default();
    let started = sink.clone();
    window.update(cx, |view, _, _| {
        view.replace_backend(
            Box::new(move |_, sink| {
                *started.lock().unwrap() = Some(sink);
                Ok(Box::new(Still))
            }),
            Arc::new(|_| Ok(())),
            Arc::new(|_| Ok(Vec::new())),
            Arc::new(|_, _, _| {
                Ok(Outcome {
                    code: Some(101),
                    output: "test refund::duplicate_request ... FAILED\n\nassertion failed: left == right\n  left: 2\n right: 1\n\ntest result: FAILED. 41 passed; 1 failed".into(),
                })
            }),
        );
    })?;
    window.update(cx, |view, _, cx| {
        view.replace_split(Arc::new(|_, _, _| planner::parse(pieces())));
        view.set_models(models(), cx);
    })?;
    let shot = |cx: &mut HeadlessAppContext, file: &str| {
        cx.run_until_parked();
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        anyhow::Ok(())
    };
    let press = |cx: &mut HeadlessAppContext, action: Box<dyn gpui::Action>| {
        cx.update_window(any, |_, window, cx| window.dispatch_action(action, cx))?;
        cx.run_until_parked();
        anyhow::Ok(())
    };
    press(cx, Box::new(OpenSettings))?;
    shot(cx, "settings")?;
    for (down, file) in [
        (14, "settings-plans"),
        (1, "settings-worktree"),
        (2, "settings-keep"),
    ] {
        for _ in 0..down {
            press(cx, Box::new(command::MoveDown))?;
        }
        shot(cx, file)?;
    }
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(OpenSettings))?;
    for _ in 0..4 {
        press(cx, Box::new(command::MoveDown))?;
    }
    press(cx, Box::new(Open))?;
    shot(cx, "settings-pick")?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(Dismiss))?;
    window.update(cx, |view, window, cx| {
        view.type_text("로그 수집기", window, cx)
    })?;
    press(cx, Box::new(command::Snooze))?;
    shot(cx, "snooze")?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(NewWork))?;
    window.update(cx, |view, window, cx| {
        view.type_text(
            "환불 API에 중복 요청 방지를 넣고 테스트까지 돌려줘",
            window,
            cx,
        )
    })?;
    press(cx, Box::new(Open))?;
    shot(cx, "draft")?;
    press(cx, Box::new(command::PickMethod))?;
    shot(cx, "draft-method")?;
    press(cx, Box::new(command::PickGrant))?;
    for _ in 0..3 {
        press(cx, Box::new(MoveDown))?;
    }
    shot(cx, "draft-grant")?;
    press(cx, Box::new(Open))?;
    shot(cx, "draft-full")?;
    press(cx, Box::new(PlanWork))?;
    shot(cx, "plan")?;
    for _ in 0..3 {
        press(cx, Box::new(MoveDown))?;
    }
    shot(cx, "plan-step")?;
    for _ in 0..3 {
        press(cx, Box::new(MoveUp))?;
    }
    press(cx, Box::new(Open))?;
    if let Some(sink) = &*sink.lock().unwrap() {
        sink(Update::Started {
            address: "codex:first".into(),
            model: None,
        });
        sink(Update::Working);
        sink(Update::Text("요청 표에 키를 24시간 보관하는 방식을 골랐습니다. 이미 있는 트랜잭션 안에서 함께 저장할 수 있습니다.".into()));
        sink(Update::Idle);
    }
    press(cx, Box::new(MoveDown))?;
    shot(cx, "run")?;
    if let Some(sink) = &*sink.lock().unwrap() {
        sink(Update::Ask(Ask {
            id: "1".into(),
            title: "Bash".into(),
            detail: "cargo run -p migrate -- --check".into(),
            risk: None,
            wants: Wants::Other,
        }));
    }
    cx.run_until_parked();
    shot(cx, "run-graph")?;
    press(cx, Box::new(PlanWork))?;
    press(cx, Box::new(Delete))?;
    shot(cx, "run-end")?;
    press(cx, Box::new(Open))?;
    cx.advance_clock(std::time::Duration::from_secs(1));
    press(cx, Box::new(NewWork))?;
    window.update(cx, |view, window, cx| {
        view.type_text(
            "환불 API에 중복 요청 방지를 넣고 테스트까지 돌려줘",
            window,
            cx,
        )
    })?;
    press(cx, Box::new(Open))?;
    press(cx, Box::new(Open))?;
    let updates = [
        Update::Started {
            address: "claude:demo".into(),
            model: Some("claude-opus-5-6".into()),
        },
        Update::Working,
        Update::Text("환불 요청에 멱등 키가 없습니다. 먼저 기존 테스트가 통과하는지 확인하고, 키를 저장할 표를 추가하겠습니다.".into()),
        Update::Tool("cargo test -p refund".into()),
        Update::Text("기존 테스트는 모두 통과합니다. 새 마이그레이션을 적용하기 전에 옛 시험용 DB를 지워야 합니다.".into()),
        Update::Tool("rm -rf target/test-db && cargo run -p migrate".into()),
        Update::Ask(Ask {
            id: "1".into(),
            title: "Bash".into(),
            detail: "rm -rf target/test-db && cargo run -p migrate".into(),
            risk: Some("rm".into()),
            wants: Wants::Other,
        }),
    ];
    if let Some(sink) = &*sink.lock().unwrap() {
        updates.into_iter().for_each(sink);
    }
    shot(cx, "approval")?;
    press(cx, Box::new(command::Inbox))?;
    shot(cx, "inbox-risk")?;
    press(cx, Box::new(Open))?;
    press(cx, Box::new(Delete))?;
    shot(cx, "confirm")?;
    press(cx, Box::new(Dismiss))?;
    if let Some(sink) = &*sink.lock().unwrap() {
        sink(Update::Settled("1".into()));
        sink(Update::Text(ANSWER.into()));
        sink(Update::Usage(Usage {
            used: 63_000,
            size: Some(400_000),
            assumed: false,
        }));
        sink(Update::Idle);
    }
    shot(cx, "answered")?;
    // 지도와 나란히 두면 좁은 폭에서 표가 어떻게 접히는지 보인다.
    press(cx, Box::new(command::ToggleChatWide))?;
    shot(cx, "answered-narrow")?;
    press(cx, Box::new(command::ToggleChatWide))?;
    // `모든 키`를 누르고 닫은 뒤, 채팅의 `세션 설정` 단추를 누른다.
    let presses = [(721.0, 776.0), (1125.0, 84.0)].map(|(x, y)| gpui::point(px(x), px(y)));
    for (at, down) in presses.into_iter().flat_map(|at| [(at, true), (at, false)]) {
        let (button, modifiers, click_count) = (gpui::MouseButton::Left, Default::default(), 1);
        let event = match down {
            true => gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                button,
                position: at,
                modifiers,
                click_count,
                first_mouse: false,
            }),
            false => gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                button,
                position: at,
                modifiers,
                click_count,
            }),
        };
        cx.update_window(any, |_, window, cx| window.dispatch_event(event, cx))?;
        if at == presses[0] && !down {
            shot(cx, "hints")?;
            press(cx, Box::new(Dismiss))?;
        }
    }
    shot(cx, "menu")?;
    for _ in 0..4 {
        press(cx, Box::new(MoveDown))?;
    }
    press(cx, Box::new(MoveRight))?;
    shot(cx, "menu-review")?;
    press(cx, Box::new(Dismiss))?;
    for _ in 0..5 {
        press(cx, Box::new(MoveDown))?;
    }
    press(cx, Box::new(MoveRight))?;
    shot(cx, "menu-qa")?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(command::PickGrant))?;
    shot(cx, "tune")?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(Verify))?;
    window.update(cx, |view, window, cx| {
        view.type_text("cargo test -p refund", window, cx)
    })?;
    shot(cx, "check")?;
    press(cx, Box::new(Open))?;
    shot(cx, "failed")?;
    press(cx, Box::new(CleanUp))?;
    shot(cx, "cleanup")
}

/// 같은 폴더에서 일하는 세션이 있을 때의 새 작업, 차례 기다리기, 합치기를 찍는다.
fn ground(
    cx: &mut HeadlessAppContext,
    theme: Theme,
    out: &std::path::Path,
    name: &str,
) -> anyhow::Result<()> {
    let home = std::env::temp_dir()
        .canonicalize()?
        .join(format!("jihwi-preview-ground-{}", std::process::id()));
    let top = home.join("shop");
    std::fs::create_dir_all(top.join("src"))?;
    std::fs::write(
        top.join("src/cart.rs"),
        "pub fn total() -> u32 {\n    0\n}\n",
    )?;
    let git = |args: &[&str]| -> anyhow::Result<()> {
        let who = [
            "-c",
            "user.name=preview",
            "-c",
            "user.email=preview@example.com",
        ];
        let mut git = std::process::Command::new("git");
        let git = git.arg("-C").arg(&top).args(who).args(args).status()?;
        anyhow::ensure!(git.success(), "git {args:?}");
        Ok(())
    };
    git(&["init", "-q", "-b", "main"])?;
    git(&["add", "-A"])?;
    git(&["commit", "-qm", "처음"])?;
    let lead = |state: &str| {
        let mut fact = node("lead", "claude", "결제 모듈 이전 총괄", state, "shop");
        if let Fact::Node { cwd, .. } = &mut fact {
            *cwd = Some(top.display().to_string());
        }
        vec![fact]
    };
    let window = show(cx, &lead("busy"), theme)?;
    let any = window.into();
    type Started = Vec<(PathBuf, Sink)>;
    let seats: Arc<Mutex<Started>> = Arc::default();
    let started = seats.clone();
    let mut kept = jihwi_core::settings::Settings::default();
    let check = "cargo test".to_owned();
    // 켜면 따로 합쳐 본 곳에서는 통과하고 원래 폴더에서만 실패한다.
    let apart = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (passes, real) = (apart.clone(), top.clone());
    kept.folder_checks.insert(top.display().to_string(), check);
    kept.save(&home.join("settings.json"))?;
    window.update(cx, |view, _, cx| {
        view.replace_backend(
            Box::new(move |spec, sink| {
                started.lock().unwrap().push((spec.cwd.clone(), sink));
                Ok(Box::new(Still))
            }),
            Arc::new(|_| Ok(())),
            Arc::new(|_| Ok(Vec::new())),
            Arc::new(move |_, cwd, _| {
                let passes = passes.load(std::sync::atomic::Ordering::Relaxed);
                if passes && cwd != real {
                    return Ok(Outcome {
                        code: Some(0),
                        output: "test result: ok. 42 passed".into(),
                    });
                }
                Ok(Outcome {
                    code: Some(101),
                    output: "test cart::total_after_coupon ... FAILED\n\ntest result: FAILED. 41 passed; 1 failed".into(),
                })
            }),
        );
        view.load_settings(home.join("settings.json"));
        view.load_runs(&home.join("runs.sqlite"), home.join("grounds"));
        view.set_models(models(), cx);
    })?;
    let shot = |cx: &mut HeadlessAppContext, file: &str| {
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        anyhow::Ok(())
    };
    let press = |cx: &mut HeadlessAppContext, action: Box<dyn gpui::Action>| {
        cx.update_window(any, |_, window, cx| window.dispatch_action(action, cx))?;
        cx.run_until_parked();
        anyhow::Ok(())
    };
    let tick = |cx: &mut HeadlessAppContext| {
        window.update(cx, |view, _, cx| view.flow_tick(&jiff::Zoned::now(), cx))?;
        cx.run_until_parked();
        anyhow::Ok(())
    };
    let begin = |cx: &mut HeadlessAppContext, text: &str| {
        press(cx, Box::new(NewWork))?;
        window.update(cx, |view, window, cx| view.type_text(text, window, cx))?;
        press(cx, Box::new(Open))
    };
    begin(cx, "장바구니 합계에 쿠폰 할인을 넣어줘")?;
    shot(cx, "ground-apart")?;
    press(cx, Box::new(Open))?;
    {
        let seats = seats.lock().unwrap();
        let (cwd, sink) = &seats[0];
        std::fs::write(
            cwd.join("src/cart.rs"),
            "pub fn total(coupon: u32) -> u32 {\n    100 - coupon\n}\n",
        )?;
        sink(Update::Started {
            address: "claude:coupon".into(),
            model: None,
        });
        sink(Update::Working);
        sink(Update::Text("쿠폰 할인을 합계에 넣었습니다.".into()));
        sink(Update::Idle);
    }
    cx.run_until_parked();
    std::fs::write(top.join("src/pay.rs"), "// 고치는 중\n")?;
    begin(cx, "결제 실패 문구를 고쳐줘")?;
    press(cx, Box::new(Open))?;
    shot(cx, "ground-choose")?;
    press(cx, Box::new(Open))?;
    tick(cx)?;
    shot(cx, "ground-inbox")?;
    window.update(cx, |view, _, cx| view.set_facts(lead("waiting"), cx))?;
    git(&["add", "-A"])?;
    git(&["commit", "-qm", "결제"])?;
    window.update(cx, |view, _, cx| view.set_facts(Vec::new(), cx))?;
    press(cx, Box::new(command::Inbox))?;
    press(cx, Box::new(command::Inbox))?;
    cx.advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    press(cx, Box::new(command::Approve))?;
    shot(cx, "ground-failed")?;
    apart.store(true, std::sync::atomic::Ordering::Relaxed);
    cx.advance_clock(std::time::Duration::from_secs(1));
    press(cx, Box::new(command::Approve))?;
    for again in [true, false] {
        for _ in 0..8 {
            // 뒤늦게 시작한 세션도 쉬게 해야 그 폴더에 합칠 수 있다.
            for (at, (_, sink)) in seats.lock().unwrap().iter().enumerate() {
                let address = ["claude:coupon", "claude:pay"][at.min(1)].into();
                sink(Update::Started {
                    address,
                    model: None,
                });
                sink(Update::Idle);
            }
            tick(cx)?;
            cx.advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
        }
        // 처음 누르면 새로 나온 카드를 고르고, 다시 눌러야 합친다.
        for _ in 0..if again { 2 } else { 0 } {
            cx.capture_screenshot(any)?;
            cx.advance_clock(std::time::Duration::from_secs(1));
            press(cx, Box::new(command::Approve))?;
        }
    }
    press(cx, Box::new(command::Inbox))?;
    press(cx, Box::new(command::Inbox))?;
    shot(cx, "ground-undo")?;
    // 지어낸 열쇠를 커밋한 세션이 올려도 되는지 묻는다.
    {
        let seats = seats.lock().unwrap();
        let (cwd, sink) = &seats[0];
        let key = format!("{}{}", "sk-", "a1B2c3D4e5F6g7H8i9J0k1L2");
        std::fs::write(
            cwd.join("src/pay.rs"),
            format!("const KEY: &str = \"{key}\";\n"),
        )?;
        sink(Update::Working);
        sink(Update::Ask(Ask {
            id: "push".into(),
            title: "Bash".into(),
            detail: "git add -A && git commit -m \"쿠폰 할인\" && git push".into(),
            risk: Some("push".into()),
            wants: Wants::Command,
        }));
    }
    cx.run_until_parked();
    tick(cx)?;
    shot(cx, "ground-push")?;
    {
        let seats = seats.lock().unwrap();
        let (cwd, sink) = &seats[0];
        std::fs::write(cwd.join("src/pay.rs"), "// 실패 문구를 고침\n")?;
        sink(Update::Settled("push".into()));
        sink(Update::Idle);
    }
    cx.run_until_parked();
    begin(cx, "장바구니를 새로 고쳐도 남아 있게 해줘")?;
    press(cx, Box::new(Open))?;
    let question = |text: &str, many, options: &[(&str, &str)]| Question {
        id: text.into(),
        text: text.into(),
        options: options
            .iter()
            .map(|(label, about)| Pick {
                label: (*label).into(),
                about: (*about).into(),
            })
            .collect(),
        many,
        secret: false,
    };
    if let Some((_, sink)) = seats.lock().unwrap().last() {
        sink(Update::Started {
            address: "claude:keep".into(),
            model: None,
        });
        sink(Update::Working);
        sink(Update::Text(
            "장바구니는 지금 메모리에만 있습니다. 어디에 둘지 정해 주시면 이어서 만들겠습니다."
                .into(),
        ));
        sink(Update::Ask(Ask {
            id: "where".into(),
            title: "장바구니를 어디에 저장할까요?".into(),
            detail: String::new(),
            risk: None,
            wants: Wants::Choose(vec![
                question(
                    "장바구니를 어디에 저장할까요?",
                    false,
                    &[
                        (
                            "브라우저",
                            "서버를 고치지 않아도 되지만 다른 기기에서는 비어 있음",
                        ),
                        (
                            "서버 DB",
                            "로그인하면 어느 기기에서나 같지만 표를 새로 만들어야 함",
                        ),
                    ],
                ),
                question(
                    "무엇을 함께 남길까요?",
                    true,
                    &[("쿠폰", ""), ("배송 요청 사항", ""), ("최근 본 상품", "")],
                ),
            ]),
        }));
    }
    cx.run_until_parked();
    shot(cx, "ground-ask")?;
    press(cx, Box::new(MoveDown))?;
    press(cx, Box::new(Open))?;
    press(cx, Box::new(Open))?;
    press(cx, Box::new(MoveDown))?;
    press(cx, Box::new(Open))?;
    shot(cx, "ground-ask-picked")?;
    press(cx, Box::new(command::Inbox))?;
    shot(cx, "ground-ask-inbox")?;
    // 끝낸 세션이 합치지 않고 남긴 작업
    if let Some((cwd, sink)) = seats.lock().unwrap().last() {
        std::fs::write(cwd.join("src/keep.rs"), "pub fn keep() {}\n")?;
        sink(Update::Settled("where".into()));
        sink(Update::Idle);
    }
    cx.run_until_parked();
    press(cx, Box::new(command::Dismiss))?;
    press(cx, Box::new(Delete))?;
    window.update(cx, |view, window, cx| view.type_text("삭제", window, cx))?;
    cx.run_until_parked();
    press(cx, Box::new(Open))?;
    for _ in 0..6 {
        cx.advance_clock(std::time::Duration::from_secs(1));
        tick(cx)?;
    }
    press(cx, Box::new(command::Inbox))?;
    shot(cx, "ground-left")?;
    std::fs::remove_dir_all(&home).ok();
    Ok(())
}

/// 테스트를 지운 단계, 확인 기록, 서로 기다리는 세션을 찍는다.
fn trust(
    cx: &mut HeadlessAppContext,
    theme: Theme,
    out: &std::path::Path,
    name: &str,
) -> anyhow::Result<()> {
    let home = std::env::temp_dir().join(format!("jihwi-preview-trust-{}", std::process::id()));
    let top = home.join("refund");
    std::fs::create_dir_all(top.join("tests"))?;
    std::fs::write(
        top.join("tests/refund.rs"),
        "#[test]\nfn duplicate_request() {\n    assert_eq!(pay(1), pay(1));\n}\n",
    )?;
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=preview",
            "-c",
            "user.email=preview@example.com",
            "commit",
            "-qm",
            "처음",
        ],
    ] {
        let git = std::process::Command::new("git")
            .arg("-C")
            .arg(&top)
            .args(args)
            .status()?;
        anyhow::ensure!(git.success(), "git {args:?}");
    }
    let mut start = node("lead", "claude", "결제 모듈 이전 총괄", "busy", "refund");
    if let Fact::Node { cwd, .. } = &mut start {
        *cwd = Some(top.display().to_string());
    }
    let window = show(cx, &[start], theme)?;
    let any = window.into();
    type Started = Vec<(PathBuf, Sink)>;
    let seats: Arc<Mutex<Started>> = Arc::default();
    let started = seats.clone();
    window.update(cx, |view, _, cx| {
        view.replace_backend(
            Box::new(move |spec, sink| {
                started.lock().unwrap().push((spec.cwd.clone(), sink));
                Ok(Box::new(Still))
            }),
            Arc::new(|_| Ok(())),
            Arc::new(|_| Ok(Vec::new())),
            Arc::new(|_, _, _| {
                Ok(Outcome {
                    code: Some(0),
                    output: "test result: ok. 0 passed; 0 failed".into(),
                })
            }),
        );
        view.replace_split(Arc::new(|_, _, _| {
            let mut steps = pieces();
            let list = steps["steps"].as_array_mut().unwrap();
            list.remove(0);
            for step in list {
                step["after"] = serde_json::json!([]);
            }
            planner::parse(steps)
        }));
        view.set_models(models(), cx);
        view.load_runs(&home.join("runs.sqlite"), home.join("grounds"));
    })?;
    let press = |cx: &mut HeadlessAppContext, action: Box<dyn gpui::Action>| {
        cx.update_window(any, |_, window, cx| window.dispatch_action(action, cx))?;
        // 저장소를 다루는 일은 진짜 git이 하므로 끝나기를 기다린다.
        for _ in 0..20 {
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        anyhow::Ok(())
    };
    let shot = |cx: &mut HeadlessAppContext, file: &str| {
        cx.run_until_parked();
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        anyhow::Ok(())
    };
    press(cx, Box::new(NewWork))?;
    window.update(cx, |view, window, cx| {
        view.type_text("환불 API에 중복 요청 방지를 넣어줘", window, cx)
    })?;
    press(cx, Box::new(Open))?;
    press(cx, Box::new(PlanWork))?;
    press(cx, Box::new(Open))?;
    for turn in 0..2 {
        if let Some((cwd, sink)) = seats.lock().unwrap().first() {
            std::fs::remove_file(cwd.join("tests/refund.rs")).ok();
            if turn == 0 {
                sink(Update::Started {
                    address: "claude:first".into(),
                    model: Some("claude-old-1".into()),
                });
            }
            sink(Update::Working);
            sink(Update::Text(
                "멱등 키를 적용했고 테스트가 모두 통과합니다.".into(),
            ));
            sink(Update::Idle);
        }
        press(cx, Box::new(PlanWork))?;
    }
    press(cx, Box::new(MoveDown))?;
    shot(cx, "doubt")?;
    press(cx, Box::new(Proofs))?;
    shot(cx, "proofs")?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(NewWork))?;
    window.update(cx, |view, window, cx| {
        view.type_text("환불 내역을 CSV로 내려받게 해줘", window, cx)
    })?;
    press(cx, Box::new(Open))?;
    press(cx, Box::new(PlanWork))?;
    press(cx, Box::new(Open))?;
    shot(cx, "run-second")?;
    press(cx, Box::new(Dismiss))?;
    shot(cx, "runs")?;
    // 충돌은 저장된 작업을 다시 여는 방법으로 보여준다.
    let file = home.join("clash.sqlite");
    let mut run = window.update(cx, |view, _, _| view.run_now().cloned())?;
    if let Some(run) = &mut run {
        for part in &mut run.parts {
            part.phase = Phase::Passed;
        }
        run.clash = Some(Clash {
            head: run
                .repo
                .as_ref()
                .map(|r| r.head())
                .transpose()?
                .unwrap_or_default(),
            files: ["src/refund.rs", "src/api.rs", "docs/api.md", "README.md"]
                .map(Into::into)
                .into(),
            why: String::new(),
        });
        Journal::open(&file)?.save(run)?;
    }
    window.update(cx, |view, _, _| {
        view.close_all();
        view.load_runs(&file, home.join("grounds"));
    })?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(PlanWork))?;
    shot(cx, "clash")?;
    press(cx, Box::new(Open))?;
    shot(cx, "clash-confirm")?;
    std::fs::remove_dir_all(&home)?;

    let mut facts = sample();
    let now = "2099-01-01T00:00:00Z";
    for (id, from, to) in [(900, "lead", "w1"), (901, "w1", "lead")] {
        facts.push(link(
            id,
            from,
            to,
            LinkKind::Asks,
            Certainty::Confirmed,
            now,
        ));
    }
    let window = show(cx, &facts, theme)?;
    let any = window.into();
    cx.update_window(any, |_, window, cx| {
        window.dispatch_action(Box::new(Open), cx);
    })?;
    cx.run_until_parked();
    cx.capture_screenshot(any)?
        .save(out.join(format!("{name}-deadlock.png")))?;
    Ok(())
}

/// 관리 봇의 장부와 기억을 지어낸다.
fn errands(file: &Path, home: &Path, shop: &Path) -> anyhow::Result<()> {
    let journal = Journal::open(file)?;
    let now = jiff::Timestamp::now().as_second();
    let goals = [
        ("done", "환불 화면의 문구를 새 용어집에 맞추기"),
        ("work", "주문 API 문서에 새 오류 코드 더하기"),
        ("person", "결제 실패 알림을 메일로도 보내기"),
    ];
    for (key, goal) in goals {
        let task = Task {
            key: key.into(),
            bot: "manager".into(),
            goal: goal.into(),
            done_when: String::new(),
            folder: shop.to_owned(),
            grant: Default::default(),
            back: None,
        };
        let id = journal.add_errand(&task, now)?.unwrap_or_default();
        journal.claim_errand(id, key, now)?;
        match key {
            "done" => {
                let proof = "- 통과: 문구 12개를 바꿈 (refund.ko.json에서 새 용어를 봄)\n- 통과: 테스트 (make test가 코드 0으로 끝남)";
                journal.finish_errand(id, key, proof, "", now)?;
            }
            "person" => {
                let why = "- 확인 못 함: 메일이 실제로 도착함 (보내는 서버에 접근할 수 없음)";
                journal.stop_errand(id, key, why)?;
            }
            _ => {}
        }
    }
    let library = Library::new(home.to_owned());
    library.remember(
        "manager",
        "끝\n기억: 테스트는 make test로 돌린다",
        "환불 문구 바꾸기",
    )?;
    library.teach("manager", "용어집은 docs/terms.md에 있다")?;
    Ok(())
}

/// 라벨이 붙은 이슈를 맡아 고치고 PR을 만들지 묻는 데까지 찍는다. gh와 원격은 가짜다.
fn issues(
    cx: &mut HeadlessAppContext,
    theme: Theme,
    out: &std::path::Path,
    name: &str,
) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::temp_dir()
        .canonicalize()?
        .join(format!("jihwi-preview-issues-{}", std::process::id()));
    let top = home.join("shop");
    std::fs::create_dir_all(top.join("src"))?;
    std::fs::write(
        top.join("src/cart.rs"),
        "pub fn total() -> u32 {\n    0\n}\n",
    )?;
    let url = "https://github.com/acme/shop.git";
    let far = format!("url.{}.insteadOf", home.join("far.git").display());
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["init", "-q", "--bare", "-b", "main", "../far.git"],
        &["config", "user.name", "preview"],
        &["config", "user.email", "preview@example.com"],
        &["config", &far, url],
        &["remote", "add", "origin", url],
        &["add", "-A"],
        &["commit", "-qm", "처음"],
        &["push", "-q", "origin", "main"],
    ] {
        let mut git = std::process::Command::new("git");
        let git = git.arg("-C").arg(&top).args(args).status()?;
        anyhow::ensure!(git.success(), "git {args:?}");
    }
    let gh = home.join("gh");
    std::fs::write(
        &gh,
        r#"#!/bin/sh
case "$1 $2" in
"issue list") echo '[{"number":128,"title":"쿠폰을 쓰면 합계가 0원으로 보임","url":"https://github.com/acme/shop/issues/128","body":"쿠폰 코드를 넣으면 합계가 0원이 됩니다.","author":{"login":"buyer"}},{"number":131,"title":"주문 내역 날짜가 하루 늦음","url":"https://github.com/acme/shop/issues/131","body":"","author":{"login":"buyer"}}]';;
"pr create") echo https://github.com/acme/shop/pull/140;;
esac
"#,
    )?;
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755))?;
    let library = Library::new(home.join("home"));
    library.save(&Workflow::parse(
        "issue-to-pr",
        &format!(
            r#"name = "GitHub 이슈 처리"
about = "라벨이 붙은 이슈를 고친다."
folder = "{}"
enabled = true
[[triggers]]
kind = "issue"
label = "jihwi"
[[steps]]
key = "fix"
title = "고치고 테스트 더하기"
task = "이슈를 고치고 같은 문제를 잡는 테스트를 더해"
check = "cargo test"
"#,
            top.display()
        ),
    )?)?;
    let window = show(cx, &sample(), theme)?;
    let any = window.into();
    let seats: Arc<Mutex<Vec<(PathBuf, Sink)>>> = Arc::default();
    let started = seats.clone();
    window.update(cx, |view, _, cx| {
        view.replace_backend(
            Box::new(move |spec, sink| {
                started.lock().unwrap().push((spec.cwd.clone(), sink));
                Ok(Box::new(Still))
            }),
            Arc::new(|_| Ok(())),
            Arc::new(|_| Ok(Vec::new())),
            Arc::new(|_, _, _| {
                Ok(Outcome {
                    code: Some(0),
                    output: "test result: ok. 42 passed".into(),
                })
            }),
        );
        view.replace_gh(jihwi_core::github::Gh(gh.clone()));
        view.set_models(models(), cx);
        view.load_runs(&home.join("runs.sqlite"), home.join("grounds"));
        view.load_flows(home.join("home"), None, cx);
    })?;
    let shot = |cx: &mut HeadlessAppContext, file: &str| {
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        anyhow::Ok(())
    };
    let press = |cx: &mut HeadlessAppContext, action: Box<dyn gpui::Action>| {
        cx.update_window(any, |_, window, cx| window.dispatch_action(action, cx))?;
        cx.run_until_parked();
        anyhow::Ok(())
    };
    let tick = |cx: &mut HeadlessAppContext| {
        for _ in 0..4 {
            window.update(cx, |view, _, cx| view.flow_tick(&jiff::Zoned::now(), cx))?;
            cx.run_until_parked();
            cx.advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
        }
        anyhow::Ok(())
    };
    tick(cx)?;
    press(cx, Box::new(command::Flows))?;
    shot(cx, "issue-flow")?;
    press(cx, Box::new(command::MoveRight))?;
    for _ in 0..5 {
        press(cx, Box::new(MoveUp))?;
    }
    shot(cx, "issue-start")?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(Dismiss))?;
    press(cx, Box::new(command::Flows))?;
    press(cx, Box::new(command::NewWork))?;
    for _ in 0..3 {
        press(cx, Box::new(MoveDown))?;
    }
    shot(cx, "issue-new")?;
    press(cx, Box::new(Open))?;
    shot(cx, "issue-example")?;
    for _ in 0..3 {
        press(cx, Box::new(Dismiss))?;
    }
    {
        let seats = seats.lock().unwrap();
        let (cwd, sink) = seats.first().context("이슈를 맡지 않음")?;
        std::fs::write(
            cwd.join("src/cart.rs"),
            "pub fn total(coupon: u32) -> u32 {\n    100 - coupon\n}\n",
        )?;
        sink(Update::Started {
            address: "claude:issue".into(),
            model: None,
        });
        sink(Update::Working);
        sink(Update::Text(
            "쿠폰을 뺀 합계를 보여 주게 고쳤습니다.".into(),
        ));
        sink(Update::Idle);
    }
    tick(cx)?;
    press(cx, Box::new(command::Inbox))?;
    tick(cx)?;
    shot(cx, "issue-inbox")?;
    press(cx, Box::new(command::Approve))?;
    tick(cx)?;
    shot(cx, "issue-confirm")?;
    press(cx, Box::new(Open))?;
    tick(cx)?;
    shot(cx, "issue-done")?;
    std::fs::remove_dir_all(&home).ok();
    Ok(())
}

/// 에러 대응 예시로 흐름, 단계 설정, 지난 실행을 찍는다.
fn flows(
    cx: &mut HeadlessAppContext,
    theme: Theme,
    out: &std::path::Path,
    name: &str,
) -> anyhow::Result<()> {
    let root = PathBuf::from("/tmp/jihwi-preview").join(format!("flows-{name}"));
    std::fs::remove_dir_all(&root).ok();
    let shop = root.join("shop");
    std::fs::create_dir_all(&shop)?;
    let library = Library::new(root.join("home"));
    let mut made = example(shop.clone(), "make test");
    made.flow.enabled = true;
    made.flow
        .triggers
        .extend(Trigger::from_words("매주 월 9:00"));
    for bot in &made.bots {
        library.save_bot(bot)?;
    }
    // 앞 버전이 하나 남게 한다.
    let mut first = made.flow.clone();
    first.steps[0].task += " 결과만 적어";
    library.save(&first)?;
    made.flow.version += 1;
    library.save(&made.flow)?;
    library.set_secret(&made.flow.id, "preview".into())?;
    let mut links = made.flow.clone();
    (links.id, links.name) = ("links".into(), "문서 링크 고치기".into());
    links.triggers = Trigger::from_words("매일 7:30").into_iter().collect();
    library.save(&links)?;
    let mut offered = links.sheet();
    offered["name"] = "문서 링크와 그림 고치기".into();
    library.propose(Some("links"), Some(links.version), None, offered)?;

    let journal = Journal::open(&root.join("runs.sqlite"))?;
    let bots: Vec<_> = made
        .bots
        .iter()
        .map(|b| (b.clone(), String::new()))
        .collect();
    let fire = Fire {
        workflow: made.flow.id.clone(),
        trigger: "웹훅".into(),
        input: "TypeError: amount is undefined\nrefund.ts:42".into(),
        external: true,
        ..Fire::default()
    };
    let rules = Rules::default();
    let plan = made
        .flow
        .plan(&fire, &bots, &rules, &models(), &HashMap::new())?;
    let now = jiff::Timestamp::now().as_second();
    for number in 1..=3_u32 {
        let mut run = Run::new(number.to_string(), plan.clone(), shop.clone(), None);
        let mut origin = made.flow.origin(&fire, number);
        origin.at = now - i64::from(4 - number) * 5000;
        let mut at = origin.at;
        run.origin = Some(origin);
        for (i, part) in run.parts.iter_mut().enumerate() {
            part.phase = match i {
                4 => Phase::Skipped,
                5 if number == 3 => Phase::Failed(
                    "완료 명령이 세 번 실패함\n$ make test\nrefund.test.ts: 1 failed".into(),
                ),
                6 if number == 3 => Phase::Waiting,
                _ => Phase::Passed,
            };
            if matches!(part.phase, Phase::Skipped | Phase::Waiting) {
                continue;
            }
            part.began = Some(at);
            part.ended = Some(at + 40 + i as i64 * 21);
            if i >= 2 {
                at += 100;
            }
            part.result = "refund.ts:42에서 금액이 없는 환불 요청을 그대로 계산함".into();
        }
        run.parts[3].choice = Some("복구".into());
        journal.save_flow(&run, false, Some(at))?;
    }
    drop(journal);

    // 아무것도 없는 화면에서 이름을 적고 단계를 더한다.
    let window = show(cx, &sample(), theme)?;
    let any = window.into();
    let desk = root.join("desk.sqlite");
    errands(&desk, &root.join("empty"), &shop)?;
    window.update(cx, |view, _, cx| {
        view.load_runs(&desk, root.join("grounds"));
        view.load_flows(root.join("empty"), None, cx)
    })?;
    // 봇을 만들고 맡길 세션을 고른다.
    let mut crew = |keys: &[fn() -> Box<dyn gpui::Action>], file: &str| -> anyhow::Result<()> {
        for key in keys {
            cx.update_window(any, |_, window, cx| window.dispatch_action(key(), cx))?;
            cx.run_until_parked();
        }
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        Ok(())
    };
    let go: fn() -> Box<dyn gpui::Action> = || Box::new(Open);
    let next: fn() -> Box<dyn gpui::Action> = || Box::new(MoveDown);
    crew(&[|| Box::new(command::Crew)], "bots-new")?;
    let up: fn() -> Box<dyn gpui::Action> = || Box::new(MoveUp);
    let back: fn() -> Box<dyn gpui::Action> = || Box::new(command::Dismiss);
    crew(
        &[go, next, next, next, next, go, go, next, go],
        "bots-group",
    )?;
    crew(&[back], "bots")?;
    crew(&[next; 10], "bots-last")?;
    crew(&[up; 20], "bots-top")?;
    let tab: fn() -> Box<dyn gpui::Action> = || Box::new(command::NextAttention);
    crew(&[tab], "bots-errands")?;
    Library::new(root.join("empty")).remember(
        "manager",
        "기억: 환불 테스트는 cargo test -p refund로 돌리고, 끝나면 시험용 DB를 지운다",
        "환불 API에 중복 요청 방지 넣기",
    )?;
    let mut crew = |keys: &[fn() -> Box<dyn gpui::Action>], file: &str| -> anyhow::Result<()> {
        for key in keys {
            cx.update_window(any, |_, window, cx| window.dispatch_action(key(), cx))?;
            cx.run_until_parked();
        }
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        Ok(())
    };
    crew(&[tab], "bots-memory")?;
    crew(&[tab, next, go], "bots-edit")?;
    crew(&[back, next, next, go], "bots-check")?;
    window.update(cx, |view, window, cx| {
        view.type_text("npm test && git push", window, cx)
    })?;
    let mut crew = |keys: &[fn() -> Box<dyn gpui::Action>], file: &str| -> anyhow::Result<()> {
        for key in keys {
            cx.update_window(any, |_, window, cx| window.dispatch_action(key(), cx))?;
            cx.run_until_parked();
        }
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        Ok(())
    };
    crew(&[go], "bots-refused")?;
    crew(&[back, up, up], "bots-back")?;
    crew(&[back], "bots-list")?;
    crew(&[|| Box::new(command::Inbox)], "inbox")?;
    crew(&[|| Box::new(command::Bot)], "bots-ask")?;
    window.update(cx, |view, _, cx| view.flow_tick(&jiff::Zoned::now(), cx))?;
    cx.update_window(any, |_, window, cx| {
        window.dispatch_action(Box::new(Dismiss), cx)
    })?;
    cx.run_until_parked();
    cx.capture_screenshot(any)?
        .save(out.join(format!("{name}-bots-map.png")))?;
    let steps: [(&str, &str); 4] = [
        ("", "flow-new"),
        ("문서 링크 점검", "flow-first"),
        ("깨진 링크를 찾아 고쳐", "flow-made"),
        ("+", "flow-next"),
    ];
    for (text, file) in steps {
        cx.update_window(any, |_, window, cx| match text {
            "" => window.dispatch_action(Box::new(command::Flows), cx),
            "+" => {
                window.dispatch_action(Box::new(command::NewWork), cx);
                window.dispatch_action(Box::new(MoveDown), cx);
            }
            _ => {}
        })?;
        if !matches!(text, "" | "+") {
            window.update(cx, |view, window, cx| {
                view.enter_flow_text(text, window, cx)
            })?;
        }
        cx.run_until_parked();
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
    }

    let window = show(cx, &sample(), theme)?;
    let any = window.into();
    window.update(cx, |view, _, cx| {
        view.set_models(models(), cx);
        view.load_runs(&root.join("runs.sqlite"), root.join("grounds"));
        view.load_flows(root.join("home"), None, cx);
    })?;
    let mut shot = |keys: &[fn() -> Box<dyn gpui::Action>], file: &str| -> anyhow::Result<()> {
        for key in keys {
            cx.update_window(any, |_, window, cx| window.dispatch_action(key(), cx))?;
            cx.run_until_parked();
        }
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        Ok(())
    };
    let down: fn() -> Box<dyn gpui::Action> = || Box::new(MoveDown);
    shot(&[|| Box::new(command::Flows)], "flow-offer")?;
    shot(&[down], "flows")?;
    shot(&[|| Box::new(MoveRight), down, down, down], "flow-step")?;
    let right: fn() -> Box<dyn gpui::Action> = || Box::new(MoveRight);
    let esc: fn() -> Box<dyn gpui::Action> = || Box::new(command::Dismiss);
    shot(&[right, down, down], "flow-field")?;
    shot(&[down, || Box::new(Open)], "flow-write")?;
    shot(&[esc], "flow-write-back")?;
    shot(&[down; 6], "flow-field-last")?;
    shot(
        &[esc, || Box::new(command::Connect), down, down],
        "flow-link",
    )?;
    shot(&[esc, esc], "flows")?;
    let up: fn() -> Box<dyn gpui::Action> = || Box::new(MoveUp);
    shot(&[right, up], "flow-bots")?;
    let open: fn() -> Box<dyn gpui::Action> = || Box::new(Open);
    shot(&[up, open], "flow-trial")?;
    shot(&[open, open, up], "flow-auto")?;
    shot(&[up], "flow-add")?;
    shot(&[up], "flow-when")?;
    shot(&[up], "flow-hook")?;
    shot(&[up, || Box::new(Open)], "flow-name")?;
    shot(&[esc, esc], "flows")?;
    let tab: fn() -> Box<dyn gpui::Action> = || Box::new(command::NextAttention);
    shot(
        &[tab, || Box::new(MoveRight), down, down, down, down, down],
        "flow-replay",
    )?;
    for (new, file) in [(true, "flow-drawing"), (false, "flow-changing")] {
        let tab: fn() -> Box<dyn gpui::Action> = || Box::new(command::NextAttention);
        let keys = if new { vec![] } else { vec![esc, tab] };
        window.update(cx, |view, _, cx| {
            let task = "매일 아침 문서의 깨진 링크를 찾아 고치고, 고친 것을 내가 확인하게 해 줘";
            let stop = view.start_thinking(task.into(), "claude opus-5-6 medium".into(), new, cx);
            for news in [
                "생각하는 중",
                "docs/README.md 살펴보는 중",
                "`https?://` 찾는 중",
                "링크 검사 명령이 이미 있어 그것을 쓰겠습니다.",
                "답을 정한 형식으로 적는 중",
            ] {
                view.hear_news(&stop, news.into(), cx);
            }
        })?;
        cx.run_until_parked();
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        for key in keys {
            cx.update_window(any, |_, window, cx| window.dispatch_action(key(), cx))?;
        }
    }
    Ok(())
}

/// 통과한 QA가 안내에 더하자고 한 것
fn guide(
    cx: &mut HeadlessAppContext,
    out: &Path,
    (name, theme): (&str, Theme),
) -> anyhow::Result<()> {
    let home = Path::new("/tmp/jihwi-preview/guide").join(name);
    std::fs::create_dir_all(&home)?;
    let mut kept = jihwi_core::settings::Settings::default();
    let place = "/work/shop".to_owned();
    let old = "로그인은 시험 계정으로 되어 있습니다.";
    kept.qa_guides.insert(place.clone(), old.into());
    let tip = jihwi_core::qa::Tip {
        lines: vec![
            "- 실행: npm run dev, http://localhost:3000/cart".into(),
            "- 늘 볼 것: 상품을 담고 새로고침해도 장바구니에 1개가 남아 있으면 통과".into(),
            "- 늘 볼 것: 콘솔에 새 오류가 0개면 통과".into(),
        ],
        from: "쿠폰 할인 넣기".into(),
        refused: Vec::new(),
    };
    kept.qa_tips.insert(place, tip);
    kept.save(&home.join("settings.json"))?;
    let window = show(cx, &sample(), theme)?;
    window.update(cx, |view, _, _| {
        view.load_settings(home.join("settings.json"))
    })?;
    let any = window.into();
    let mut steps = |keys: &[fn() -> Box<dyn gpui::Action>], file: &str| -> anyhow::Result<()> {
        for key in keys {
            cx.update_window(any, |_, window, cx| window.dispatch_action(key(), cx))?;
            cx.run_until_parked();
        }
        // 바뀐 목록에는 잠시 뒤부터 답할 수 있다.
        cx.advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.capture_screenshot(any)?
            .save(out.join(format!("{name}-{file}.png")))?;
        Ok(())
    };
    steps(&[|| Box::new(command::Inbox)], "guide-inbox")?;
    let left: fn() -> Box<dyn gpui::Action> = || Box::new(command::MoveLeft);
    steps(&[left, || Box::new(Open)], "guide-edit")
}

fn models() -> Vec<Choice> {
    let mut models = session::claude_models();
    for (provider, model) in [
        (Provider::Codex, "gpt-6-luna"),
        (Provider::Codex, "gpt-6.2-sol"),
        (Provider::Codex, "gpt-6.3-astra"),
        (Provider::Agy, "gemini-4-neon"),
        (Provider::Agy, "gemini-helium"),
    ] {
        models.push(Choice {
            provider,
            model: model.into(),
            name: model.into(),
            efforts: ["low", "medium", "high"].map(Into::into).into(),
        });
    }
    models
}

/// 모델이 나눴다고 치는 단계
fn pieces() -> serde_json::Value {
    let step = |title: &str, task: &str, duty: &str, after: &[u8], file: &str, check: &str| {
        serde_json::json!({
            "title": title, "task": task, "duty": duty, "after": after,
            "files": if file.is_empty() { vec![] } else { vec![file] }, "check": check,
        })
    };
    let mut steps = vec![
        step(
            "중복 요청 방지 방식 정하기",
            "멱등 키를 어디에 얼마나 보관할지 정하고 이유를 적으세요. 파일은 고치지 마세요.",
            "t2-judge",
            &[],
            "",
            "",
        ),
        step(
            "환불 API에 멱등 키 적용",
            "정한 방식대로 같은 키의 요청에는 처음 결과를 돌려주세요. 응답 형식은 바꾸지 마세요.",
            "t1-code",
            &[1],
            "src/refund",
            "cargo test -p refund",
        ),
        step(
            "키 보관 표와 마이그레이션",
            "키, 응답, 만든 시각을 담는 표를 추가하세요. 24시간이 지난 키는 다시 쓸 수 있어야 합니다.",
            "t1-code",
            &[1],
            "migrations",
            "cargo run -p migrate -- --check",
        ),
        step(
            "API 문서에 재시도 방법 추가",
            "클라이언트가 키를 만들고 다시 보내는 방법을 예시와 함께 적으세요.",
            "t2-writing",
            &[1],
            "docs/refund.md",
            "",
        ),
    ];
    steps[0]["done"] = "보관 위치와 기간이 정해짐".into();
    serde_json::json!({ "steps": steps })
}

struct Still;

impl Agent for Still {
    fn send(&self, _: &str) {}
    fn answer(&self, _: &str, _: bool) {}
    fn reply(&self, _: &str, _: &[Vec<String>]) {}
    fn interrupt(&self) {}
    fn close(&self) {}
    fn closed(&self) -> bool {
        true
    }
}

/// 표, 목록, 코드가 함께 든 답
const ANSWER: &str = "\
환불 API에 중복 요청 방지를 넣었고, 완료 기준 3개를 **모두 확인했습니다.** 커밋은 하지 않았습니다.

## 확인한 방법과 결과

| 기준 | 확인한 방법 | 결과 |
|---|---|---|
| 1. 두 번 보내도 한 번만 환불 | `cargo test -p refund` 실행 | 24개 통과, 같은 키로 보낸 두 번째 요청은 첫 결과를 그대로 돌려줌 |
| 2. 기존 요청 | 키 없이 보냄 | 전과 같음 |
| 3. 키 보관 | `expires_at`을 하루 뒤로 옮김 | 지워짐 |

**확인하다 고친 것**
- **키가 빈 글자일 때:** 모든 요청이 같은 키로 묶였습니다. `400`으로 거절하게 했습니다.
- 표 이름은 [멱등 키 문서](https://example.com/idempotency)를 따랐습니다.
  - 옛 이름은 ~~refund_keys~~입니다.

```sql
CREATE TABLE idempotency_keys (key TEXT PRIMARY KEY, expires_at TEXT);
```

### 확인하지 못한 것
1. 동시에 1,000건을 보내는 경우
2. 운영 DB에서 걸리는 시간

> 운영에 올리기 전에 옛 키를 지우는 작업을 함께 켜세요.";

fn main() -> anyhow::Result<()> {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "target/preview".into()),
    );
    std::fs::create_dir_all(&out)?;
    let text = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        command::bind(cx);
        // 정지 화면을 찍으므로 등장 효과를 건너뛴다.
        cx.set_reduce_motion(true);
    });

    // `preview <폴더> <부분> [dark|light]`은 그 부분만 찍는다. 부분끼리 동시에 돌릴 수 있다.
    let part = std::env::args().nth(2);
    let only = std::env::args().nth(3);
    let wants = |name: &str| part.as_deref().is_none_or(|p| p == name);
    for (name, theme) in [("dark", DARK), ("light", LIGHT)] {
        if only.as_deref().is_some_and(|o| o != name) {
            continue;
        }
        if wants("graph") {
            // 세션이 하나도 없는 첫 화면과 구독 설정
            let window = show(&mut cx, &[], theme)?.into();
            cx.capture_screenshot(window)?
                .save(out.join(format!("{name}-empty.png")))?;
            cx.update_window(window, |_, window, cx| {
                window.dispatch_action(Box::new(command::OpenSettings), cx);
                for _ in 0..8 {
                    window.dispatch_action(Box::new(command::MoveDown), cx);
                }
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window)?
                .save(out.join(format!("{name}-providers.png")))?;
            let window = show(&mut cx, &sample(), theme)?.into();
            cx.capture_screenshot(window)?
                .save(out.join(format!("{name}-graph.png")))?;
            cx.update_window(window, |_, window, cx| {
                window.dispatch_action(Box::new(MoveRight), cx);
                window.dispatch_action(Box::new(MoveRight), cx);
                window.dispatch_action(Box::new(Open), cx);
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window)?
                .save(out.join(format!("{name}-detail.png")))?;
            cx.update_window(window, |_, window, cx| {
                window.dispatch_action(Box::new(ShowCommands), cx)
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window)?
                .save(out.join(format!("{name}-commands.png")))?;
        }
        if wants("works") {
            works(&mut cx, theme, &out, name)?;
        }
        if wants("trust") {
            trust(&mut cx, theme, &out, name)?;
        }
        if wants("ground") {
            ground(&mut cx, theme, &out, name)?;
        }
        if wants("guide") {
            guide(&mut cx, &out, (name, theme))?;
        }
        if wants("issues") {
            issues(&mut cx, theme, &out, name)?;
        }
        if wants("flows") {
            flows(&mut cx, theme, &out, name)?;
        }
    }
    if !wants("frames") {
        return Ok(());
    }

    let window = show(&mut cx, &large(), DARK)?;
    let any = window.into();
    cx.capture_screenshot(any)?.save(out.join("large.png"))?;
    frames(&mut cx, any, "지도")?;
    // 표와 목록이 든 답 40개. 화면 밖의 답도 자리를 재야 해서 채팅에서 가장 무거운 경우다.
    let plain = ANSWER.replace(['#', '*', '|', '`', '>', '-', '~'], "");
    for (name, text) in [("글만 있는 채팅", plain.as_str()), ("긴 채팅", ANSWER)] {
        let any = chat(&mut cx, text)?;
        cx.capture_screenshot(any)?
            .save(out.join("long-chat.png"))?;
        frames(&mut cx, any, name)?;
    }
    Ok(())
}

/// 같은 답을 40번 한 세션을 연다.
fn chat(cx: &mut HeadlessAppContext, text: &str) -> anyhow::Result<AnyWindowHandle> {
    let folder = "/tmp/jihwi-preview/chat";
    std::fs::create_dir_all(folder)?;
    let mut fact = node("claude:chat", "claude", "앞의 세션", "idle", "chat");
    if let Fact::Node { cwd, .. } = &mut fact {
        *cwd = Some(folder.into());
    }
    let window = show(cx, &[fact], DARK)?;
    let any = window.into();
    let sink: Arc<Mutex<Option<Sink>>> = Arc::default();
    let started = sink.clone();
    window.update(cx, |view, _, cx| {
        view.replace_backend(
            Box::new(move |_, sink| {
                *started.lock().unwrap() = Some(sink);
                Ok(Box::new(Still))
            }),
            Arc::new(|_| Ok(())),
            Arc::new(|_| Ok(Vec::new())),
            Arc::new(|_, _, _| anyhow::bail!("실행하지 않음")),
        );
        view.set_models(models(), cx);
    })?;
    cx.update_window(any, |_, window, cx| {
        window.dispatch_action(Box::new(NewWork), cx)
    })?;
    cx.run_until_parked();
    window.update(cx, |view, window, cx| view.type_text("긴 대화", window, cx))?;
    for _ in 0..3 {
        cx.run_until_parked();
        if sink.lock().unwrap().is_some() {
            break;
        }
        cx.update_window(any, |_, window, cx| {
            window.dispatch_action(Box::new(Open), cx)
        })?;
    }
    cx.run_until_parked();
    let held = sink.lock().unwrap();
    let sink = held.as_ref().expect("세션이 시작되지 않음");
    sink(Update::Working);
    for _ in 0..40 {
        sink(Update::Text(text.into()));
        sink(Update::Tool("cargo test".into()));
    }
    cx.run_until_parked();
    Ok(any)
}

fn frames(cx: &mut HeadlessAppContext, window: AnyWindowHandle, name: &str) -> anyhow::Result<()> {
    let mut times = Vec::new();
    for _ in 0..300 {
        let start = Instant::now();
        cx.update_window(window, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })?;
        times.push(start.elapsed());
    }
    times.sort();
    println!(
        "{name} CPU 프레임 시간: 최소 {:.2?}, 중앙값 {:.2?}, 99% {:.2?}",
        times[0], times[150], times[296]
    );
    Ok(())
}
