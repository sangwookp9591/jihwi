use std::collections::HashSet;

use gpui::{Entity, TestAppContext, VisualTestContext};
use jihwi_app::{command, view::Jihwi};
use jihwi_core::{
    graph,
    layout::{Layout, layout},
    model::{Certainty, Fact, LinkKind},
};

fn sample() -> Layout {
    let node = |address: &str, agent: &str, state: &str| Fact::Node {
        address: address.into(),
        agent: agent.into(),
        label: address.into(),
        state: state.into(),
        cwd: None,
        pid: None,
        model: None,
    };
    let link = |from: &str, to: &str| Fact::Link {
        id: format!("{from}>{to}"),
        from: from.into(),
        to: to.into(),
        kind: LinkKind::Spawned,
        certainty: Certainty::Confirmed,
        evidence: String::new(),
        at: None,
    };
    layout(&graph::build(&[
        node("lead", "claude", "busy"),
        node("w1", "claude", "idle"),
        node("w2", "codex", "waiting"),
        node("지휘자", "agy", "idle"),
        link("lead", "w1"),
        link("lead", "w2"),
    ]))
}

async fn open(cx: &mut TestAppContext) -> (Entity<Jihwi>, VisualTestContext) {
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
    view.update(&mut cx, |view, cx| view.set_layout(sample(), cx));
    cx.run_until_parked();
    (view, cx)
}

fn selected(view: &Entity<Jihwi>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| v.selected().unwrap_or_default().to_owned())
}

#[gpui::test]
async fn every_session_is_reachable_without_a_mouse(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    let mut seen = HashSet::from([selected(&view, &mut cx)]);
    for key in ["right", "down", "up", "left", "down", "up"] {
        cx.simulate_keystrokes(key);
        seen.insert(selected(&view, &mut cx));
    }
    assert_eq!(seen.len(), 4, "{seen:?}");
}

#[gpui::test]
async fn enter_opens_and_escape_closes(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    cx.simulate_keystrokes("enter");
    assert!(view.read_with(&cx, |v, _| v.detail_open()));
    cx.simulate_keystrokes("escape");
    assert!(!view.read_with(&cx, |v, _| v.detail_open()));
}

#[gpui::test]
async fn typing_finds_a_session_including_hangul(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    cx.simulate_input("지휘");
    cx.run_until_parked();
    assert_eq!(selected(&view, &mut cx), "지휘자");
    cx.simulate_keystrokes("escape");
    cx.simulate_input("codex");
    cx.run_until_parked();
    assert_eq!(selected(&view, &mut cx), "w2");
}

#[gpui::test]
async fn tab_jumps_to_the_session_waiting_for_an_answer(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    cx.simulate_keystrokes("tab");
    assert_eq!(selected(&view, &mut cx), "w2");
}

#[gpui::test]
async fn command_list_filters_and_runs(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    cx.simulate_keystrokes("cmd-k");
    assert!(view.read_with(&cx, |v, _| v.palette_open()));
    cx.simulate_input("자세히");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(view.read_with(&cx, |v, _| !v.palette_open() && v.detail_open()));
}

#[gpui::test]
async fn selection_survives_refresh(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    cx.simulate_keystrokes("tab");
    view.update(&mut cx, |view, cx| view.set_layout(sample(), cx));
    cx.run_until_parked();
    assert_eq!(selected(&view, &mut cx), "w2");
}
