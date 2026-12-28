use std::collections::HashMap;

use petgraph::stable_graph::{NodeIndex, StableDiGraph};

use crate::model::{Certainty, Fact, LinkKind};

#[derive(Debug, Clone)]
pub struct Node {
    pub address: String,
    pub agent: String,
    pub label: String,
    pub state: String,
    pub cwd: Option<String>,
    pub pid: Option<u32>,
    pub model: Option<String>,
    /// false면 기록에는 나오지만 지금은 살아 있지 않은 상대다.
    pub live: bool,
}

#[derive(Debug, Clone)]
pub struct Edge {
    pub kind: LinkKind,
    pub certainty: Certainty,
    pub evidence: String,
    pub count: usize,
    pub last_at: Option<String>,
}

pub type Graph = StableDiGraph<Node, Edge>;

pub fn build(facts: &[Fact]) -> Graph {
    let mut graph = Graph::new();
    let mut nodes: HashMap<String, NodeIndex> = HashMap::new();
    let mut aliases: HashMap<&str, &str> = HashMap::new();

    for fact in facts {
        match fact {
            Fact::Node {
                address,
                agent,
                label,
                state,
                cwd,
                pid,
                model,
            } => {
                let node = Node {
                    address: address.clone(),
                    agent: agent.clone(),
                    label: label.clone(),
                    state: state.clone(),
                    cwd: cwd.clone(),
                    pid: *pid,
                    model: model.clone(),
                    live: true,
                };
                nodes
                    .entry(address.clone())
                    .or_insert_with(|| graph.add_node(node));
            }
            Fact::Alias { address, target } => {
                aliases.insert(address, target);
            }
            Fact::Link { .. } => {}
        }
    }

    let mut edges = HashMap::new();
    for fact in facts {
        let Fact::Link {
            from,
            to,
            kind,
            certainty,
            evidence,
            at,
            ..
        } = fact
        else {
            continue;
        };
        let a = endpoint(&mut graph, &mut nodes, resolve(&aliases, from));
        let b = endpoint(&mut graph, &mut nodes, resolve(&aliases, to));
        if a == b {
            continue;
        }
        let edge = *edges.entry((a, b, *kind, *certainty)).or_insert_with(|| {
            graph.add_edge(
                a,
                b,
                Edge {
                    kind: *kind,
                    certainty: *certainty,
                    evidence: evidence.clone(),
                    count: 0,
                    last_at: None,
                },
            )
        });
        let edge = &mut graph[edge];
        edge.count += 1;
        edge.last_at = edge.last_at.take().max(at.clone());
    }
    graph
}

fn resolve<'a>(aliases: &HashMap<&'a str, &'a str>, address: &'a str) -> &'a str {
    let mut current = address;
    // 별칭이 순환해도 멈추도록 횟수를 제한한다.
    for _ in 0..8 {
        match aliases.get(current) {
            Some(next) => current = next,
            None => break,
        }
    }
    current
}

fn endpoint(graph: &mut Graph, nodes: &mut HashMap<String, NodeIndex>, address: &str) -> NodeIndex {
    if let Some(&index) = nodes.get(address) {
        return index;
    }
    let index = graph.add_node(Node {
        address: address.to_owned(),
        agent: address.split(':').next().unwrap_or("?").to_owned(),
        label: address.to_owned(),
        state: "ended".into(),
        cwd: None,
        pid: None,
        model: None,
        live: false,
    });
    nodes.insert(address.to_owned(), index);
    index
}
