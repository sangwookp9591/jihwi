//! 답 없는 질문, 오래 조용한 세션, 서로 기다리는 세션을 찾는다.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use petgraph::{
    Direction,
    algo::tarjan_scc,
    graph::DiGraph,
    stable_graph::NodeIndex,
    visit::{EdgeRef, IntoEdgeReferences},
};

use crate::{
    graph::Graph,
    model::{LinkKind, age_seconds},
};

/// 질문이나 승인 요청에 이만큼 답이 없으면 알린다.
pub const UNANSWERED: Duration = Duration::from_secs(5 * 60);
/// 긴 빌드나 테스트도 이보다는 짧은 때가 많다.
pub const QUIET: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// 서로의 답을 기다려 아무도 나아갈 수 없다. 함께 물린 세션의 이름
    Deadlock(Vec<String>),
    /// 물어본 상대가 이미 끝났다.
    Gone,
    /// 물어본 뒤 답을 받지 못한 시간
    Unanswered(Duration),
    /// 일하는 중이라는데 새 기록이 없는 시간
    Quiet(Duration),
}

impl Trouble {
    pub fn label(&self) -> String {
        let minutes = |d: &Duration| d.as_secs() / 60;
        match self {
            Self::Deadlock(_) => "서로 기다리는 중".into(),
            Self::Gone => "물어본 상대가 끝남".into(),
            Self::Unanswered(d) => format!("{}분째 답 없음", minutes(d)),
            Self::Quiet(d) => format!("{}분째 조용함", minutes(d)),
        }
    }

    pub fn advice(&self) -> String {
        match self {
            Self::Deadlock(others) => format!(
                "{}와 서로의 답을 기다립니다. 한쪽에 직접 답하거나 끝내야 풀립니다.",
                others.join(", ")
            ),
            Self::Gone => "답할 세션이 없습니다. 직접 답하거나 이 세션을 끝내세요.".into(),
            Self::Unanswered(_) => "답을 받아야 이어서 일할 수 있습니다.".into(),
            Self::Quiet(_) => {
                "긴 명령을 실행하는 중일 수 있습니다. 멈춘 것 같으면 하던 일을 멈추고 다시 시키세요."
                    .into()
            }
        }
    }
}

fn busy(state: &str) -> bool {
    matches!(state, "busy" | "working")
}

/// `quiet`는 세션에 마지막으로 새 기록이 생긴 뒤 지난 시간이다. 모르면 판단하지 않는다.
pub fn troubles(
    graph: &Graph,
    quiet: impl Fn(&str) -> Option<Duration>,
) -> HashMap<String, Trouble> {
    let mut found = HashMap::new();
    let long = |at: NodeIndex, limit| quiet(&graph[at].address).filter(|d| *d >= limit);
    for at in graph.node_indices().filter(|&at| graph[at].live) {
        let state = graph[at].state.as_str();
        let trouble = if state == "waiting" {
            long(at, UNANSWERED).map(Trouble::Unanswered)
        } else if busy(state) && !child_works(graph, at, &long) {
            long(at, QUIET).map(Trouble::Quiet)
        } else {
            None
        };
        found.extend(trouble.map(|t| (graph[at].address.clone(), t)));
    }
    // 질문은 상태보다 원인을 정확히 알려주므로 앞의 판단을 덮어쓴다.
    for edge in graph.edge_references() {
        let (from, to) = (&graph[edge.source()], &graph[edge.target()]);
        if edge.weight().kind != LinkKind::Asks || !from.live {
            continue;
        }
        let age = edge.weight().last_at.as_deref().and_then(age_seconds);
        let age = Duration::from_secs(age.unwrap_or(0).max(0) as u64);
        if !to.live {
            found.insert(from.address.clone(), Trouble::Gone);
        } else if age >= UNANSWERED && found.get(&from.address) != Some(&Trouble::Gone) {
            found.insert(from.address.clone(), Trouble::Unanswered(age));
        }
    }
    for ring in deadlocks(graph) {
        for &at in &ring {
            let others = ring.iter().filter(|&&other| other != at);
            let others = others.map(|&other| graph[other].label.clone()).collect();
            found.insert(graph[at].address.clone(), Trouble::Deadlock(others));
        }
    }
    found
}

/// 하위 에이전트가 일하는 동안 띄운 쪽은 조용한 것이 정상이다.
fn child_works(
    graph: &Graph,
    at: NodeIndex,
    long: &impl Fn(NodeIndex, Duration) -> Option<Duration>,
) -> bool {
    graph
        .edges_directed(at, Direction::Outgoing)
        .filter(|e| e.weight().kind == LinkKind::Spawned)
        .map(|e| e.target())
        .any(|child| {
            let state = graph[child].state.as_str();
            graph[child].live && (busy(state) || state == "active?") && long(child, QUIET).is_none()
        })
}

/// 답을 기다리는 관계가 고리를 이룬 세션들
fn deadlocks(graph: &Graph) -> Vec<Vec<NodeIndex>> {
    let mut waits: DiGraph<NodeIndex, ()> = DiGraph::new();
    let mut place = HashMap::new();
    for at in graph.node_indices().filter(|&at| graph[at].live) {
        place.insert(at, waits.add_node(at));
    }
    for edge in graph.edge_references() {
        let (from, to) = match edge.weight().kind {
            LinkKind::Asks => (edge.source(), edge.target()),
            // 작업 묶음에 한 질문은 조정하는 세션이 답한다.
            LinkKind::Coordinates => (edge.target(), edge.source()),
            _ => continue,
        };
        if let (Some(&from), Some(&to)) = (place.get(&from), place.get(&to)) {
            waits.add_edge(from, to, ());
        }
    }
    let bundles: HashSet<NodeIndex> = graph
        .node_indices()
        .filter(|&at| graph[at].state == "run")
        .collect();
    tarjan_scc(&waits)
        .into_iter()
        .map(|ring| ring.into_iter().map(|at| waits[at]))
        .map(|ring| ring.filter(|at| !bundles.contains(at)).collect::<Vec<_>>())
        .filter(|ring| ring.len() > 1)
        .collect()
}
