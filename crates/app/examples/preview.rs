//! 지어낸 세션으로 화면을 그려 PNG로 저장하고 프레임 시간을 잰다. 창은 뜨지 않는다.
//!
//! `cargo run --release -p jihwi-app --example preview -- <저장할 폴더>`

use std::{path::PathBuf, sync::Arc, time::Instant};

use gpui::{AppContext, HeadlessAppContext, WindowHandle, px, size};
use jihwi_app::{
    command::{self, MoveRight, Open, ShowCommands},
    theme::{DARK, LIGHT, Theme},
    view::{BudgetLine, Jihwi},
};
use jihwi_core::{
    budget::BudgetState,
    graph,
    layout::layout,
    model::{Certainty, Fact, LinkKind},
};

fn node(address: &str, agent: &str, label: &str, state: &str, cwd: &str) -> Fact {
    Fact::Node {
        address: address.into(),
        agent: agent.into(),
        label: label.into(),
        state: state.into(),
        cwd: Some(format!("/work/{cwd}")),
        pid: Some(4242),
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
        node("b", "codex", "로그 수집기 성능 개선", "idle", "collector"),
        node("c", "claude", "문서 사이트 정리", "idle", "docs"),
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
    let window = cx.open_window(size(px(1180.0), px(720.0)), |window, cx| {
        cx.new(|cx| {
            let mut view = Jihwi::new(window, cx);
            view.theme = Some(theme);
            view.set_layout(layout(&graph::build(facts)), cx);
            let budget = |name: &str, state, used| BudgetLine {
                name: name.into(),
                state,
                used: Some(used),
            };
            view.set_budgets(
                vec![
                    budget("claude", BudgetState::Normal, 48.0),
                    budget("codex", BudgetState::Ample, 9.0),
                    budget("agy", BudgetState::Low, 82.0),
                ],
                cx,
            );
            view
        })
    })?;
    cx.run_until_parked();
    Ok(window)
}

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

    for (name, theme) in [("dark", DARK), ("light", LIGHT)] {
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

    let window = show(&mut cx, &large(), DARK)?;
    let any = window.into();
    cx.capture_screenshot(any)?.save(out.join("large.png"))?;
    let mut times = Vec::new();
    for _ in 0..500 {
        let start = Instant::now();
        cx.update_window(any, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })?;
        times.push(start.elapsed());
    }
    times.sort();
    println!(
        "CPU 프레임 시간: 중앙값 {:.2?}, 99% {:.2?}, 최대 {:.2?}",
        times[250], times[495], times[499]
    );
    Ok(())
}
