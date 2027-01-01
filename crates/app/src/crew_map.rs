//! 세션 지도에 봇을 놓고, 돌보는 세션과 직접 띄운 세션을 잇는다.

use std::path::Path;

use gpui::{Context, Window};
use jihwi_core::{
    errand::Status,
    graph::Node,
    model::{Certainty, Fact, LinkKind},
    workflow::Bot,
};

use crate::{desk::Leaf, view::Jihwi};

/// 세션 주소와 겹치지 않는 봇의 주소
const HEAD: &str = "jihwi-bot:";

/// 세션이 아니라 여러 세션을 묶는 노드인지
pub(crate) fn is_group(node: &Node) -> bool {
    matches!(node.agent.as_str(), "orca-run" | "bot")
}

pub(crate) fn bot_address(id: &str) -> String {
    format!("{HEAD}{id}")
}

pub(crate) fn bot_id(address: &str) -> Option<&str> {
    address.strip_prefix(HEAD)
}

impl Jihwi {
    /// 지도에 보일 봇과 그 관계. `facts`는 지도에 보일 세션이다.
    pub(crate) fn bot_facts(&self, facts: &[Fact]) -> Vec<Fact> {
        let settings = &self.works.settings;
        let mut made = Vec::new();
        for bot in self.flows.bots.iter().filter(|b| self.on_map(b)) {
            let home = bot_address(&bot.id);
            let doing = self.errands_in(&bot.id, Status::Running);
            made.push(Fact::Node {
                address: home.clone(),
                agent: "bot".into(),
                label: bot.name.clone(),
                state: if doing > 0 { "busy" } else { "idle" }.into(),
                cwd: None,
                pid: None,
                model: bot.model.clone(),
            });
            for fact in facts {
                let Fact::Node { address, cwd, .. } = fact else {
                    continue;
                };
                let hand = settings.hands.get(address);
                let folder = cwd.as_deref().map(Path::new);
                let (kind, evidence) = match hand {
                    Some(by) if *by == bot.id => (LinkKind::Spawned, "봇이 직접 하는 일"),
                    // 봇이 띄운 세션은 다른 봇이 돌보지 않는다.
                    Some(_) => continue,
                    None if settings.keeper_of(address, folder) == Some(&bot.id) => {
                        (LinkKind::Coordinates, "봇이 돌봄")
                    }
                    None => continue,
                };
                made.push(Fact::Link {
                    id: format!("{home}/{address}"),
                    from: home.clone(),
                    to: address.clone(),
                    kind,
                    certainty: Certainty::Confirmed,
                    evidence: evidence.into(),
                    at: None,
                });
            }
        }
        made
    }

    /// 워크플로우의 단계로만 쓰는 봇은 워크플로우 화면에 있으므로 지도에 두지 않는다.
    fn on_map(&self, bot: &Bot) -> bool {
        let settings = &self.works.settings;
        let mut steps = self.flows.list.iter().flat_map(|f| &f.steps);
        !steps.any(|s| s.bot.as_ref() == Some(&bot.id))
            || settings.groups.get(&bot.id).is_some_and(|g| !g.is_empty())
            || settings.hands.values().any(|id| *id == bot.id)
            || self.errands.list.iter().any(|e| e.bot == bot.id)
    }

    fn errands_in(&self, bot: &str, status: Status) -> usize {
        let list = self.errands.list.iter();
        list.filter(|e| e.bot == bot && e.status == status).count()
    }

    /// 봇이나 맡은 세션이 바뀌었으면 지도를 다시 그린다.
    pub(crate) fn sync_bots(&mut self, cx: &mut Context<Self>) {
        let now = self.bot_facts(&self.map_facts);
        if now != self.map_bots {
            self.refresh(cx);
        }
    }

    pub(crate) fn bot_label(&self, address: &str) -> Option<String> {
        let id = bot_id(address)?;
        let (doing, stuck) = (
            self.errands_in(id, Status::Running),
            self.errands_in(id, Status::Person),
        );
        let waiting = self.errands_in(id, Status::Ready);
        let from = |link: &&jihwi_core::layout::Link| {
            self.layout.nodes[link.from].node.address == address
                && link.kind == LinkKind::Coordinates
        };
        let kept = self.layout.links.iter().filter(from).count();
        Some(match (stuck, doing, waiting, kept) {
            (0, 0, 0, 0) => "쉬는 중".into(),
            (0, 0, 0, kept) => format!("세션 {kept}개 돌봄"),
            (0, 0, waiting, _) => format!("기다리는 일 {waiting}개"),
            (0, _, _, _) => "직접 일하는 중".into(),
            (stuck, ..) => format!("사람이 정할 일 {stuck}개"),
        })
    }

    pub(crate) fn bot_stuck(&self, address: &str) -> bool {
        bot_id(address).is_some_and(|id| self.errands_in(id, Status::Person) > 0)
    }

    /// 지도에서 고른 것이 봇이면 그 봇의 화면을 연다.
    pub(crate) fn open_map_bot(
        &mut self,
        leaf: Leaf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.browsing() {
            return false;
        }
        let address = self.selected_node().map(|n| n.address.clone());
        let Some(id) = address.as_deref().and_then(bot_id) else {
            return false;
        };
        self.open_bot_page(id, leaf, window, cx);
        true
    }
}
