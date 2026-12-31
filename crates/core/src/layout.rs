//! 관계를 왼쪽(조정자)에서 오른쪽(하위 에이전트)으로 흐르는 계층으로 배치한다.
//!
//! 같은 관계면 항상 같은 자리에 놓여야 하므로 순서는 상태가 아니라 폴더와 주소로 정한다.

use std::collections::{HashMap, HashSet};

use petgraph::{
    Direction,
    stable_graph::NodeIndex,
    visit::{EdgeRef, IntoEdgeReferences},
};

use crate::{
    graph::{Graph, Node},
    model::{Certainty, LinkKind},
};

/// 서로 다른 뿌리 사이의 간격(행 단위)
const ROOT_GAP: f32 = 0.35;

#[derive(Debug, Clone)]
pub struct Placed {
    pub node: Node,
    pub depth: usize,
    pub row: f32,
    pub parent: Option<usize>,
    /// 관계 기록은 있지만 이미 끝난 상대의 수
    pub ended: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub from: usize,
    pub to: usize,
    pub kind: LinkKind,
    pub certainty: Certainty,
    pub count: usize,
    pub last_at: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub nodes: Vec<Placed>,
    pub links: Vec<Link>,
    pub rows: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
    Left,
    Right,
}

pub fn is_session(node: &Node) -> bool {
    node.live && !matches!(node.agent.as_str(), "orca-run" | "terminal" | "bot")
}

pub fn layout(graph: &Graph) -> Layout {
    // 작업 묶음은 살아 있는 세션과 이어질 때만 보여준다.
    let visible: HashSet<NodeIndex> = graph
        .node_indices()
        .filter(|&i| {
            is_session(&graph[i])
                || graph[i].agent == "bot" && graph[i].live
                || (graph[i].live && graph.neighbors_undirected(i).any(|n| is_session(&graph[n])))
        })
        .collect();

    let parents = parents(graph, &visible);
    let mut children: HashMap<Option<NodeIndex>, Vec<NodeIndex>> = HashMap::new();
    for &node in &visible {
        children
            .entry(parents.get(&node).copied())
            .or_default()
            .push(node);
    }
    for (parent, list) in &mut children {
        list.sort_by_key(|&i| {
            let node = &graph[i];
            // 자식이 없는 뿌리는 아래로 모은다.
            let alone = parent.is_none() && !parents.values().any(|p| *p == i);
            (alone, node.cwd.clone(), node.address.clone())
        });
    }

    let mut out = Layout::default();
    let mut positions = HashMap::new();
    let mut previous_had_children = false;
    for (n, &root) in children.get(&None).into_iter().flatten().enumerate() {
        let has_children = children.contains_key(&Some(root));
        if n > 0 && (has_children || previous_had_children) {
            out.rows += ROOT_GAP;
        }
        place(graph, &children, root, None, 0, &mut out, &mut positions);
        previous_had_children = has_children;
    }

    for edge in graph.edge_references() {
        let ends = (positions.get(&edge.source()), positions.get(&edge.target()));
        let weight = edge.weight();
        match ends {
            (Some(&from), Some(&to)) => out.links.push(Link {
                from,
                to,
                kind: weight.kind,
                certainty: weight.certainty,
                count: weight.count,
                last_at: weight.last_at.clone(),
            }),
            _ => continue,
        }
    }
    for (&node, &position) in &positions {
        let ended: HashSet<_> = graph
            .neighbors_undirected(node)
            .filter(|&n| !graph[n].live)
            .collect();
        out.nodes[position].ended = ended.len();
    }
    out
}

/// 노드마다 부모를 하나만 고른다. 여럿이면 확인된 관계, 자주 쓴 관계 순으로 따른다.
fn parents(graph: &Graph, visible: &HashSet<NodeIndex>) -> HashMap<NodeIndex, NodeIndex> {
    let mut order: Vec<_> = visible.iter().copied().collect();
    order.sort_by(|a, b| graph[*a].address.cmp(&graph[*b].address));
    let mut parents: HashMap<NodeIndex, NodeIndex> = HashMap::new();
    for node in order {
        let mut candidates: Vec<_> = graph
            .edges_directed(node, Direction::Incoming)
            .filter(|e| {
                matches!(e.weight().kind, LinkKind::Spawned | LinkKind::Coordinates)
                    && visible.contains(&e.source())
            })
            .map(|e| {
                let w = e.weight();
                let source = e.source();
                (
                    // 세션끼리의 관계가 있으면 봇보다 그것을 따른다.
                    graph[source].agent == "bot",
                    w.certainty == Certainty::Inferred,
                    std::cmp::Reverse(w.count),
                    graph[source].address.clone(),
                    source,
                )
            })
            .collect();
        candidates.sort();
        for (.., candidate) in candidates {
            // 조상을 따라가다 자신을 만나면 순환이므로 다음 후보를 본다.
            let mut ancestor = Some(candidate);
            while let Some(a) = ancestor.filter(|a| *a != node) {
                ancestor = parents.get(&a).copied();
            }
            if ancestor.is_none() {
                parents.insert(node, candidate);
                break;
            }
        }
    }
    parents
}

fn place(
    graph: &Graph,
    children: &HashMap<Option<NodeIndex>, Vec<NodeIndex>>,
    node: NodeIndex,
    parent: Option<usize>,
    depth: usize,
    out: &mut Layout,
    positions: &mut HashMap<NodeIndex, usize>,
) -> f32 {
    let position = out.nodes.len();
    positions.insert(node, position);
    out.nodes.push(Placed {
        node: graph[node].clone(),
        depth,
        row: 0.0,
        parent,
        ended: 0,
    });
    let rows: Vec<f32> = children
        .get(&Some(node))
        .into_iter()
        .flatten()
        .map(|&child| {
            place(
                graph,
                children,
                child,
                Some(position),
                depth + 1,
                out,
                positions,
            )
        })
        .collect();
    let row = match (rows.first(), rows.last()) {
        (Some(first), Some(last)) => (first + last) / 2.0,
        _ => {
            out.rows += 1.0;
            out.rows - 1.0
        }
    };
    out.nodes[position].row = row;
    row
}

impl Layout {
    pub fn position(&self, address: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.node.address == address)
    }

    pub fn step(&self, from: usize, step: Step) -> Option<usize> {
        let current = self.nodes.get(from)?;
        let distance = |i: &usize| (self.nodes[*i].row - current.row).abs();
        let nearest = |candidates: &mut dyn Iterator<Item = usize>| {
            candidates.min_by(|a, b| distance(a).total_cmp(&distance(b)))
        };
        let all = 0..self.nodes.len();
        match step {
            Step::Left => current.parent,
            Step::Right => nearest(&mut all.filter(|&i| self.nodes[i].parent == Some(from))),
            Step::Up => nearest(&mut all.filter(|&i| {
                self.nodes[i].depth == current.depth && self.nodes[i].row < current.row
            })),
            Step::Down => nearest(&mut all.filter(|&i| {
                self.nodes[i].depth == current.depth && self.nodes[i].row > current.row
            })),
        }
    }
}
