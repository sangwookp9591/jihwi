use std::{
    path::PathBuf,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use jihwi_core::{
    collect,
    graph::{self, Node},
    model::{Certainty, LinkKind},
    store::Store,
};
use petgraph::visit::{EdgeRef, IntoEdgeReferences};

fn main() -> Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME이 없음")?);
    let started = Instant::now();
    let batches = collect::scan(&home)?;
    let mut store = Store::open(&home.join("Library/Application Support/jihwi/events.sqlite"))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;

    println!("수집");
    for batch in &batches {
        match &batch.facts {
            Ok(facts) => println!(
                "  {:<16} 사실 {:>4} · 새 이벤트 {:>4}",
                short(&batch.source, 16),
                facts.len(),
                store.record(batch, now)?
            ),
            Err(e) => println!("  {:<16} 실패: {e:#}", short(&batch.source, 16)),
        }
    }

    let graph = graph::build(&store.current()?);
    let is_session = |n: &Node| n.live && !matches!(n.agent.as_str(), "orca-run" | "terminal");
    let mut sessions: Vec<_> = graph.node_weights().filter(|n| is_session(n)).collect();
    sessions.sort_by(|a, b| (&a.agent, &a.cwd, &a.label).cmp(&(&b.agent, &b.cwd, &b.label)));
    println!("\n살아 있는 세션 {}개", sessions.len());
    for n in &sessions {
        let dir = n
            .cwd
            .as_deref()
            .and_then(|c| c.rsplit('/').next())
            .unwrap_or("-");
        let pid = n.pid.map_or("-".into(), |p| p.to_string());
        println!(
            "  {:<11} {:<8} pid {:<6} {:<22} {}",
            n.agent,
            n.state,
            pid,
            short(dir, 22),
            short(&n.label, 44)
        );
    }

    let mut edges: Vec<_> = graph
        .edge_references()
        .filter(|e| is_session(&graph[e.source()]) || is_session(&graph[e.target()]))
        .collect();
    edges.sort_by(|a, b| b.weight().last_at.cmp(&a.weight().last_at));
    println!(
        "\n살아 있는 세션의 관계 {}개 (전체 {}개)",
        edges.len(),
        graph.edge_count()
    );
    for e in edges {
        let w = e.weight();
        let line = if w.certainty == Certainty::Confirmed {
            "──"
        } else {
            "┄┄"
        };
        let kind = match w.kind {
            LinkKind::Spawned => "띄움",
            LinkKind::Messaged => "메시지",
            LinkKind::Coordinates => "조정",
        };
        println!(
            "  {} {line}{kind}×{}{line}▶ {}   [{}]{}",
            name(&graph[e.source()]),
            w.count,
            name(&graph[e.target()]),
            w.evidence,
            w.last_at
                .as_deref()
                .map(|t| format!(" {t}"))
                .unwrap_or_default()
        );
    }
    println!("\n{:.1}초", started.elapsed().as_secs_f32());
    Ok(())
}

fn name(n: &Node) -> String {
    let ended = if n.live { "" } else { " (종료)" };
    format!("{}:{}{ended}", n.agent, short(&n.label, 30))
}

fn short(s: &str, max: usize) -> String {
    let line = s.lines().next().unwrap_or_default();
    if line.chars().count() <= max {
        line.to_owned()
    } else {
        line.chars().take(max - 1).chain(['…']).collect()
    }
}
