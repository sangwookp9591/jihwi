//! 모델과 명령을 부르지 않고 워크플로우를 미리 돌려 본다.
//!
//! 실제 실행과 같은 엔진(`run::Run`)에 지어낸 답을 넣는다. 규칙을 따로 만들면 실제와 달라진다.

use anyhow::{Result, bail};

use crate::{
    plan::{Kind, Plan},
    run::{Action, Merging, Phase, Run},
    session::outbound,
    verify::Outcome,
    workflow::{Node, Workflow},
    worktree::Ground,
};

/// 갈림길이 많으면 길이 곱으로 늘어난다. 여기까지만 돌려 본다.
const MAX_PATHS: usize = 64;

/// 갈림길마다 하나씩 골랐을 때 실제로 하는 단계
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    /// 갈림길 단계의 자리와 고른 말
    pub picks: Vec<(usize, String)>,
    pub steps: Vec<usize>,
    /// 사람을 기다리는 횟수
    pub waits: usize,
    /// 모델에 말을 거는 횟수. 다시 시도와 교차 검토는 세지 않는다.
    pub calls: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rehearsal {
    pub paths: Vec<Path>,
    /// 길이 많아 모두 보지 못했는지
    pub cut: bool,
    /// 고칠 만한 단계와 이유
    pub notes: Vec<(usize, String)>,
    /// 사람의 승인 없이 밖으로 내보내는 단계와 그 낱말
    pub unapproved: Option<(usize, String)>,
}

/// 앱이 셸로 실행하는 명령 가운데 결과를 밖으로 내보내는 낱말. 완료 명령도 앱이 실행한다.
pub fn sends_out(node: &Node) -> Option<String> {
    match node.kind {
        Kind::Command => outbound(&node.command),
        Kind::Agent => outbound(&node.check),
        Kind::Approval => None,
    }
}

pub fn rehearse(flow: &Workflow, plan: &Plan) -> Result<Rehearsal> {
    let forks: Vec<usize> = (0..flow.steps.len())
        .filter(|&i| !flow.steps[i].choices.is_empty())
        .collect();
    let mut made = Rehearsal::default();
    let mut seen = Vec::new();
    for at in 0.. {
        // 자리마다 진법이 다른 수로 보고 모든 조합을 센다.
        let mut left = at;
        let picks: Vec<(usize, String)> = forks
            .iter()
            .map(|&i| {
                let choices = &flow.steps[i].choices;
                let pick = choices[left % choices.len()].clone();
                left /= choices.len();
                (i, pick)
            })
            .collect();
        if left > 0 {
            break;
        }
        if at == MAX_PATHS {
            made.cut = true;
            break;
        }
        let mut path = walk(plan, picks)?;
        // 건너뛴 갈림길의 고른 말은 뜻이 없다. 빼고 나서 같으면 같은 길이다.
        path.picks.retain(|(i, _)| path.steps.contains(i));
        if !seen.contains(&path.picks) {
            seen.push(path.picks.clone());
            made.paths.push(path);
        }
    }
    let before = |at: usize| flow.before(at);
    for (at, node) in flow.steps.iter().enumerate() {
        let on: Vec<&Path> = made
            .paths
            .iter()
            .filter(|p| p.steps.contains(&at))
            .collect();
        if on.is_empty() && !made.cut {
            made.notes
                .push((at, "어느 길로 가도 실행되지 않습니다.".into()));
        }
        let asked = |p: &&Path| {
            before(at)
                .iter()
                .any(|b| flow.steps[*b].kind == Kind::Approval && p.steps.contains(b))
        };
        // 모든 길을 보지 못했으면 승인을 거친다고 말할 수 없다.
        if let Some(word) = sends_out(node)
            && (made.cut || !on.iter().all(asked))
        {
            let note = match made.cut {
                true => format!("갈림길이 많아 `{word}` 앞에 승인이 있는지 확인하지 못했습니다."),
                false => format!("사람의 승인 없이 밖으로 내보냅니다(`{word}`)."),
            };
            made.notes.push((at, note));
            made.unapproved.get_or_insert((at, word));
        }
        let writes = node.kind == Kind::Agent && !node.read_only && !node.debate;
        let reviewed = flow.steps.iter().any(|s| s.reviews.contains(&node.key));
        if flow.merge != Merging::Person && writes && node.check.is_empty() && !reviewed {
            made.notes.push((
                at,
                "완료 명령이 없어 앱이 합치지 못하고 사람을 기다립니다.".into(),
            ));
        }
    }
    Ok(made)
}

fn walk(plan: &Plan, picks: Vec<(usize, String)>) -> Result<Path> {
    let mut run = Run::new("rehearsal".into(), plan.clone(), "/".into(), None);
    let (mut waits, mut calls) = (0, 0);
    let pick = |part: usize| picks.iter().find(|(i, _)| *i == part).map(|(_, p)| p);
    // 단계마다 몇 번씩만 오가므로 이보다 길면 엔진이 멈추지 않는 것이다.
    for _ in 0..plan.steps.len() * 20 + 20 {
        let mut queue = run.start_ready(usize::MAX, 0);
        if queue.is_empty() {
            let held = |p: &Phase| matches!(p, Phase::Doubtful(_));
            match run.parts.iter().position(|p| held(&p.phase)) {
                Some(part) => {
                    waits += 1;
                    run.accept(part);
                    continue;
                }
                None => break,
            }
        }
        while let Some(action) = queue.pop() {
            queue.extend(match action {
                Action::Prepare { part, turn, .. } => {
                    let ground = Ground {
                        cwd: "/".into(),
                        conflicts: Vec::new(),
                        start: None,
                    };
                    run.prepared(part, turn, Ok(ground))
                }
                Action::Start { seat, who, .. } | Action::Send { seat, who, .. } => {
                    calls += 1;
                    // 갈림길이 아닌 검토 단계는 통과한 것으로 본다.
                    let said = run.part_at(seat).and_then(|part| {
                        let first = || run.choices(part).first().cloned();
                        pick(part).cloned().or_else(first)
                    });
                    let said = said.map(|p| format!("\n선택: {p}")).unwrap_or_default();
                    run.answered(seat, who, Ok(format!("미리 돌려 봄{said}")))
                }
                Action::Check { part, .. } => {
                    let step = &plan.steps[part].flow;
                    let fails = step.kind == Kind::Command
                        && pick(part).is_some_and(|p| step.choices.first() != Some(p));
                    run.checked(
                        part,
                        Ok(Outcome {
                            code: Some(i32::from(fails)),
                            output: String::new(),
                        }),
                    )
                }
                Action::Seal { part, turn, .. } => run.sealed(part, turn, Ok(None)),
                Action::Review { .. } | Action::Close { .. } => Vec::new(),
            });
        }
    }
    if let Some((at, part)) = run
        .parts
        .iter()
        .enumerate()
        .find(|(_, p)| !p.phase.done() && p.phase != Phase::Skipped)
    {
        let title = &plan.steps[at].title;
        bail!(
            "{title}: 미리 돌려 보니 끝나지 않음({})",
            part.phase.label()
        );
    }
    let steps = (0..run.parts.len())
        .filter(|&i| run.parts[i].phase != Phase::Skipped)
        .collect();
    Ok(Path {
        picks,
        steps,
        waits,
        calls,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::{
        routing::Rules,
        session::{Choice, Provider},
        workflow::{self, Fire},
    };

    fn look(text: &str) -> Rehearsal {
        let flow = Workflow::parse("a", &format!("name = \"가\"\nfolder = \"/\"\n{text}")).unwrap();
        let choice = |provider, model: &str| Choice {
            provider,
            model: model.into(),
            name: model.into(),
            efforts: vec!["medium".into()],
        };
        let models = [
            choice(Provider::Claude, "opus"),
            choice(Provider::Codex, "gpt-6.2-sol"),
            choice(Provider::Agy, "gemini-4-neon"),
        ];
        let plan = flow
            .plan(
                &Fire::default(),
                &[],
                &Rules::default(),
                &models,
                &HashMap::new(),
            )
            .unwrap();
        rehearse(&flow, &plan).unwrap()
    }

    const FORK: &str = r#"
[[steps]]
key = "judge"
title = "판단"
task = "정해"
choices = ["고침", "보류"]
[[steps]]
key = "fix"
title = "고치기"
task = "고쳐"
after = ["judge"]
when = { step = "judge", is = "고침" }
"#;

    #[test]
    fn every_way_through_is_walked_with_the_real_engine() {
        let made = look(FORK);
        let steps: Vec<_> = made.paths.iter().map(|p| p.steps.clone()).collect();
        assert_eq!(steps, [vec![0, 1], vec![0]]);
        assert_eq!(made.paths[0].calls, 2);
        assert!(made.notes.is_empty(), "{:?}", made.notes);
    }

    #[test]
    fn a_step_that_reviews_a_change_is_walked_to_the_end() {
        let made = look(
            "[[steps]]
key = \"fix\"
title = \"고치기\"
task = \"고쳐\"
[[steps]]
key = \"look\"
title = \"검토\"
task = \"봐\"
after = [\"fix\"]
reviews = [\"fix\"]
read_only = true
",
        );
        assert_eq!(made.paths.len(), 1);
        assert_eq!((made.paths[0].calls, made.paths[0].waits), (2, 0));
    }

    #[test]
    fn a_choice_without_a_next_step_is_a_normal_end() {
        // `보류`처럼 아무것도 하지 않고 끝나는 갈래는 막을 까닭이 없다.
        let made = look(FORK);
        assert_eq!(made.paths[1].picks, [(0, "보류".to_owned())]);
        assert_eq!(made.paths[1].waits, 0);
    }

    #[test]
    fn sending_out_needs_a_person_on_every_way() {
        let deploy = |after: &str| {
            format!(
                "{FORK}
[[steps]]
key = \"ask\"
title = \"배포할지\"
kind = \"approval\"
after = [\"fix\"]
[[steps]]
key = \"out\"
title = \"올리기\"
kind = \"command\"
command = \"git push\"
after = [\"{after}\"]
"
            )
        };
        let asked = look(&deploy("ask"));
        assert_eq!(asked.unapproved, None, "{:?}", asked);
        assert_eq!(asked.paths[0].waits, 1);
        let bare = look(&deploy("fix"));
        assert_eq!(bare.unapproved, Some((3, "push".into())));
    }

    #[test]
    fn a_step_no_way_reaches_is_pointed_out() {
        let made = look(&format!(
            "{FORK}
[[steps]]
key = \"never\"
title = \"닿지 않음\"
task = \"해\"
after = [\"judge\", \"fix\"]
when = {{ step = \"judge\", is = \"보류\" }}
"
        ));
        let never = made.paths.iter().all(|p| !p.steps.contains(&2));
        assert_eq!(never, made.notes.iter().any(|(at, _)| *at == 2));
    }

    #[test]
    fn asking_every_choice_for_a_next_step_would_refuse_our_own_example() {
        // "이어질 단계가 없는 선택은 게시하지 못하게" 하자는 의견을 그대로 적용해 본 것이다.
        let made = workflow::example("/".into(), "true");
        let flow = &made.flow;
        let open: Vec<_> = flow
            .steps
            .iter()
            .flat_map(|s| s.choices.iter().map(move |c| (&s.key, c)))
            .filter(|(key, choice)| {
                let next = |s: &workflow::Node| {
                    let when = s.when.as_ref();
                    when.is_some_and(|w| w.step == **key && w.is == **choice)
                };
                !flow.steps.iter().any(next)
            })
            .collect();
        assert!(!open.is_empty(), "이런 선택이 없으면 막아도 된다");
        let budgets = HashMap::new();
        let choice = Choice {
            provider: Provider::Claude,
            model: "opus".into(),
            name: "opus".into(),
            efforts: vec!["medium".into()],
        };
        let bots: Vec<_> = made
            .bots
            .iter()
            .map(|b| (b.clone(), String::new()))
            .collect();
        let plan = flow.plan(
            &Fire::default(),
            &bots,
            &Rules::default(),
            &[choice],
            &budgets,
        );
        let made = rehearse(flow, &plan.unwrap()).unwrap();
        assert!(made.paths.len() > 1, "그래도 모든 길이 끝난다");
    }

    #[test]
    fn a_done_command_and_unseen_ways_are_not_trusted() {
        let check = "[[steps]]\nkey = \"a\"\ntitle = \"고치기\"\ntask = \"고쳐\"\ncheck = \"make test && git push\"\n";
        assert_eq!(look(check).unapproved, Some((0, "push".into())));
        let mut text = String::new();
        for i in 0..7 {
            text += &format!(
                "[[steps]]\nkey = \"j{i}\"\ntitle = \"판단 {i}\"\ntask = \"정해\"\nchoices = [\"가\", \"나\"]\n"
            );
        }
        text += "[[steps]]\nkey = \"out\"\ntitle = \"올리기\"\nkind = \"command\"\ncommand = \"git push\"\nafter = [\"j6\"]\nwhen = { step = \"j6\", is = \"나\" }\n";
        let made = look(&text);
        assert!(made.cut);
        assert_eq!(made.unapproved, Some((7, "push".into())));
    }
}
