//! 그래프에서 단계를 더하고, 잇고, 칸을 고치는 일. 고친 결과가 틀리면 아무것도 바꾸지 않는다.

use std::{collections::BTreeSet, path::PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{
    plan::Kind,
    planner,
    routing::Duty,
    workflow::{Bot, Condition, Node, PER_DAY, Trigger, Workflow, usual_duty},
};

/// 단계에서 고칠 수 있는 칸
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Kind,
    Bot,
    Task,
    Command,
    Done,
    Check,
    Choices,
    When,
    ReadOnly,
    Debate,
    Keep,
    Duty,
}

impl Field {
    /// 글로 적는 칸인지. 아니면 누를 때마다 다음 값으로 바뀐다.
    pub fn typed(self) -> bool {
        matches!(
            self,
            Self::Title | Self::Task | Self::Command | Self::Done | Self::Check | Self::Choices
        )
    }

    pub fn name(self, kind: Kind) -> &'static str {
        match self {
            Self::Title => "제목",
            Self::Kind => "종류",
            Self::Bot => "담당 봇",
            Self::Task if kind == Kind::Approval => "물을 말",
            Self::Task => "지침",
            Self::Command => "명령",
            Self::Done => "끝난 상태",
            Self::Check => "완료 명령",
            Self::Choices if kind == Kind::Command => "성공, 실패일 때의 말",
            Self::Choices => "고를 말",
            Self::When => "조건",
            Self::ReadOnly => "읽기만",
            Self::Debate => "셋이 토론",
            Self::Keep => "앞 대화 이어서",
            Self::Duty => "난도",
        }
    }
}

const KINDS: [Kind; 3] = [Kind::Agent, Kind::Command, Kind::Approval];

fn duties() -> Vec<Option<Duty>> {
    let duties = Duty::ALL.into_iter().filter(|d| *d != Duty::T0Machine);
    std::iter::once(None).chain(duties.map(Some)).collect()
}

fn words(text: &str) -> Vec<String> {
    let words = text.split([',', '\n']).map(str::trim);
    words.filter(|w| !w.is_empty()).map(Into::into).collect()
}

impl Workflow {
    /// 복사본을 고치고 검사한 뒤에만 바꾼다.
    fn try_change<T>(&mut self, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let mut next = self.clone();
        let made = change(&mut next)?;
        next.sort()?;
        for at in 0..next.steps.len() {
            next.steps[at].keep = next.steps[at].keep && next.can_keep(at);
        }
        next.check()?;
        *self = next;
        Ok(made)
    }

    /// 단계가 없는 새 워크플로우. 단계를 더해야 저장할 수 있다.
    pub fn blank(id: &str, folder: PathBuf) -> Self {
        Self {
            id: id.into(),
            name: id.into(),
            about: String::new(),
            folder,
            version: 1,
            enabled: false,
            auto: Default::default(),
            merge: crate::run::Merging::Person,
            per_day: PER_DAY,
            input: String::new(),
            triggers: Vec::new(),
            steps: Vec::new(),
        }
    }

    pub fn place(&self, key: &str) -> Option<usize> {
        self.steps.iter().position(|n| n.key == key)
    }

    /// 앞 단계가 늘 먼저 오게 한다. 나머지의 순서는 그대로 둔다.
    fn sort(&mut self) -> Result<()> {
        let mut left = std::mem::take(&mut self.steps);
        while !left.is_empty() {
            let waits = |n: &Node| {
                let mut before = n.after.iter().chain(&n.reviews);
                before.any(|b| left.iter().any(|l| l.key == *b))
            };
            let ready = left.iter().position(|n| !waits(n));
            let ready = ready.context("단계가 서로를 기다리게 되어 이을 수 없음")?;
            self.steps.push(left.remove(ready));
        }
        Ok(())
    }

    /// 같은 봇과 같은 읽기 권한의 앞 단계 하나만 있어 대화를 이어 쓸 수 있는지
    pub(crate) fn can_keep(&self, at: usize) -> bool {
        let node = &self.steps[at];
        let [before] = &node.after[..] else {
            return false;
        };
        let before = self.place(before).map(|b| &self.steps[b]);
        node.kind == Kind::Agent
            && !node.debate
            && before.is_some_and(|b| {
                b.kind == Kind::Agent && b.bot == node.bot && b.read_only == node.read_only
            })
    }

    /// 단계마다 기다리는 앞 단계의 자리
    pub fn after_places(&self) -> Vec<Vec<usize>> {
        let places = |n: &Node| n.after.iter().filter_map(|a| self.place(a)).collect();
        self.steps.iter().map(places).collect()
    }

    pub fn fields(&self, at: usize) -> Vec<Field> {
        use Field::*;
        let mut fields = vec![Title, Kind];
        match self.steps[at].kind {
            crate::plan::Kind::Agent => fields.extend([
                Bot, Task, Done, Check, Choices, When, ReadOnly, Debate, Keep, Duty,
            ]),
            crate::plan::Kind::Command => fields.extend([Command, Choices, When]),
            crate::plan::Kind::Approval => fields.extend([Task, When]),
        }
        fields
    }

    /// 입력줄에 넣어 고칠 글
    pub fn text(&self, at: usize, field: Field) -> String {
        let node = &self.steps[at];
        match field {
            Field::Title => node.title.clone(),
            Field::Task => node.task.clone(),
            Field::Command => node.command.clone(),
            Field::Done => node.done.clone(),
            Field::Check => node.check.clone(),
            Field::Choices => node.choices.join(", "),
            _ => String::new(),
        }
    }

    /// 화면에 보일 값
    pub fn shown(&self, at: usize, field: Field, bots: &[Bot]) -> String {
        let node = &self.steps[at];
        let flag = |on: bool| if on { "켜짐" } else { "꺼짐" }.to_owned();
        let text = match field {
            Field::Kind => node.kind.label().into(),
            Field::Bot => match &node.bot {
                Some(id) => {
                    let bot = bots.iter().find(|b| b.id == *id);
                    bot.map_or_else(|| id.clone(), |b| b.name.clone())
                }
                None => String::new(),
            },
            Field::When => match &node.when {
                Some(when) => {
                    let step = self.place(&when.step).map(|i| &self.steps[i].title);
                    format!("{}: {}", step.unwrap_or(&when.step), when.is)
                }
                None => "항상".into(),
            },
            Field::ReadOnly => flag(node.read_only),
            Field::Debate => flag(node.debate),
            Field::Keep => flag(node.keep),
            Field::Duty => match node.duty {
                Some(duty) => planner::key(duty),
                None => "자동".into(),
            },
            _ => self.text(at, field),
        };
        if text.trim().is_empty() {
            "없음".into()
        } else {
            text
        }
    }

    pub fn write(&mut self, at: usize, field: Field, text: &str) -> Result<()> {
        let text = text.trim().to_owned();
        self.try_change(|flow| {
            if field == Field::Choices {
                let (key, new) = (flow.steps[at].key.clone(), words(&text));
                let old = std::mem::replace(&mut flow.steps[at].choices, new.clone());
                // 말만 바꿨으면 그 말을 기다리던 조건도 따라 바꾼다.
                for when in flow.steps.iter_mut().filter_map(|n| n.when.as_mut()) {
                    let place = old.iter().position(|o| *o == when.is);
                    if when.step == key
                        && !new.contains(&when.is)
                        && old.len() == new.len()
                        && let Some(place) = place
                    {
                        when.is.clone_from(&new[place]);
                    }
                }
                return Ok(());
            }
            let node = &mut flow.steps[at];
            match field {
                Field::Title => node.title = text,
                Field::Task => node.task = text,
                Field::Command => node.command = text,
                Field::Done => node.done = text,
                Field::Check => node.check = text,
                _ => bail!("글로 적는 칸이 아님"),
            }
            Ok(())
        })
    }

    /// 이 단계보다 먼저 끝나는 단계
    pub(crate) fn before(&self, at: usize) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        let mut look = vec![at];
        while let Some(at) = look.pop() {
            for before in self.steps[at].after.iter().filter_map(|a| self.place(a)) {
                if found.insert(before) {
                    look.push(before);
                }
            }
        }
        found
    }

    fn conditions(&self, at: usize) -> Vec<Option<Condition>> {
        let mut found = vec![None];
        for step in self.before(at) {
            let step = &self.steps[step];
            found.extend(step.choices.iter().map(|is| {
                Some(Condition {
                    step: step.key.clone(),
                    is: is.clone(),
                })
            }));
        }
        found
    }

    /// 글로 적지 않는 칸에서 고를 수 있는 값과 지금 값의 자리
    pub fn options(&self, at: usize, field: Field, bots: &[Bot]) -> (Vec<String>, Option<usize>) {
        // 값을 하나씩 넣어 본 모습에서 이름을 읽어 화면의 값과 늘 같게 한다.
        let mut trial = self.clone();
        let count = self.count(at, field, bots);
        let names = (0..count).map(|to| {
            trial.put(at, field, to, bots);
            trial.shown(at, field, bots)
        });
        let names: Vec<String> = names.collect();
        let node = &self.steps[at];
        let now = match field {
            Field::Kind => KINDS.iter().position(|k| *k == node.kind),
            Field::Bot => match &node.bot {
                None => Some(0),
                Some(id) => bots.iter().position(|b| b.id == *id).map(|i| i + 1),
            },
            Field::When => self.conditions(at).iter().position(|c| *c == node.when),
            Field::ReadOnly => Some(usize::from(node.read_only)),
            Field::Debate => Some(usize::from(node.debate)),
            Field::Keep => Some(usize::from(node.keep)),
            Field::Duty => duties().iter().position(|d| *d == node.duty),
            _ => None,
        };
        (names, now)
    }

    fn count(&self, at: usize, field: Field, bots: &[Bot]) -> usize {
        match field {
            Field::Kind => KINDS.len(),
            Field::Bot => bots.len() + 1,
            Field::When => self.conditions(at).len(),
            Field::ReadOnly | Field::Debate | Field::Keep => 2,
            Field::Duty => duties().len(),
            _ => 0,
        }
    }

    fn put(&mut self, at: usize, field: Field, to: usize, bots: &[Bot]) {
        let when = match field {
            Field::When => self.conditions(at).into_iter().nth(to).flatten(),
            _ => None,
        };
        let node = &mut self.steps[at];
        match field {
            Field::Kind => {
                node.kind = KINDS[to];
                match node.kind {
                    // 지침을 명령으로 옮기면 글이 셸에서 실행된다. 아무 일도 하지 않는 명령을 둔다.
                    Kind::Command if node.command.is_empty() => node.command = "true".into(),
                    Kind::Agent | Kind::Approval if node.task.is_empty() => {
                        node.task.clone_from(&node.title);
                    }
                    _ => {}
                }
                if node.kind != Kind::Agent {
                    node.debate = false;
                }
                if node.kind == Kind::Approval
                    || node.kind == Kind::Command && node.choices.len() != 2
                {
                    node.choices.clear();
                }
            }
            Field::Bot => node.bot = to.checked_sub(1).map(|i| bots[i].id.clone()),
            Field::When => node.when = when,
            Field::ReadOnly => node.read_only = to == 1,
            Field::Debate => node.debate = to == 1,
            Field::Keep => node.keep = to == 1,
            Field::Duty => node.duty = duties()[to],
            _ => {}
        }
    }

    /// 글로 적지 않는 칸을 `options`의 `to`번째 값으로 바꾼다.
    pub fn choose(&mut self, at: usize, field: Field, to: usize, bots: &[Bot]) -> Result<()> {
        let count = self.count(at, field, bots);
        ensure!(count > 0, "글로 적는 칸");
        ensure!(to < count, "없는 값");
        self.try_change(|flow| {
            flow.put(at, field, to, bots);
            let node = &flow.steps[at];
            ensure!(
                field != Field::Keep
                    || !node.keep
                    || node.kind == Kind::Agent && node.after.len() == 1,
                "앞 단계가 하나일 때만 대화를 이어서 쓸 수 있음"
            );
            Ok(())
        })
    }

    /// 글로 적지 않는 칸을 다음 값으로 바꾼다.
    pub fn turn(&mut self, at: usize, field: Field, bots: &[Bot]) -> Result<()> {
        let (names, now) = self.options(at, field, bots);
        ensure!(!names.is_empty(), "글로 적는 칸");
        ensure!(
            field != Field::When || names.len() > 1,
            "조건으로 쓸 말이 없음. 앞 단계의 `고를 말`을 먼저 적으세요"
        );
        self.choose(at, field, now.map_or(0, |n| (n + 1) % names.len()), bots)
    }

    /// `from`이 끝난 뒤 `to`를 하게 잇는다. 이미 이었으면 끊는다. 이었으면 true
    pub fn link(&mut self, from: usize, to: usize) -> Result<bool> {
        ensure!(from != to, "자기 자신과는 이을 수 없음");
        self.try_change(|flow| {
            let key = flow.steps[from].key.clone();
            let node = &mut flow.steps[to];
            if !node.after.contains(&key) && !node.reviews.contains(&key) {
                node.after.push(key);
                return Ok(true);
            }
            node.after.retain(|a| *a != key);
            node.reviews.retain(|a| *a != key);
            let before = flow.before(to);
            let when = flow.steps[to].when.as_ref();
            let lost =
                when.is_some_and(|w| flow.place(&w.step).is_none_or(|p| !before.contains(&p)));
            if lost {
                flow.steps[to].when = None;
            }
            Ok(false)
        })
    }

    /// 단계를 더하고 자리를 돌려준다. 종류를 고르지 않아도 `$`로 시작하면 명령, `?`로 시작하면 승인이다.
    pub fn add(&mut self, after: Option<usize>, kind: Kind, text: &str) -> Result<usize> {
        let text = text.trim();
        let (kind, body) = match (text.strip_prefix('$'), text.strip_prefix('?')) {
            (Some(command), _) if kind != Kind::Approval => (Kind::Command, command.trim()),
            (_, Some(ask)) if kind != Kind::Command => (Kind::Approval, ask.trim()),
            _ => (kind, text),
        };
        ensure!(!body.is_empty(), "단계가 할 일이 없음");
        let line = body.lines().next().unwrap_or_default();
        let mut title: String = line.chars().take(24).collect();
        if title.len() < line.len() {
            title.push('…');
        }
        let key = (1..).map(|n| format!("step-{n}"));
        let key = key.into_iter().find(|k| self.place(k).is_none());
        let key = key.unwrap_or_default();
        let mut node = Node {
            key: key.clone(),
            title,
            kind,
            after: after
                .map(|a| self.steps[a].key.clone())
                .into_iter()
                .collect(),
            ..Node::default()
        };
        match kind {
            Kind::Command => node.command = body.into(),
            _ => node.task = body.into(),
        }
        self.try_change(|flow| {
            let at = after.map_or(flow.steps.len(), |a| a + 1);
            flow.steps.insert(at, node);
            Ok(())
        })?;
        self.place(&key).context("더한 단계를 찾지 못함")
    }

    /// 모델이 고쳐서 돌려줄 때와 같은 형식
    pub fn sheet(&self) -> Value {
        let steps: Vec<Value> = self
            .steps
            .iter()
            .map(|n| {
                let usual = usual_duty(n.read_only);
                let when = n.when.as_ref();
                json!({
                    "key": n.key, "title": n.title, "kind": n.kind,
                    "bot": n.bot.clone().unwrap_or_default(), "task": n.task,
                    "command": n.command, "after": n.after, "choices": n.choices,
                    "check": n.check, "done": n.done, "duty": n.duty.unwrap_or(usual),
                    "topics": n.topics, "debate": n.debate, "read_only": n.read_only,
                    "keep": n.keep, "reviews": n.reviews,
                    "when_step": when.map(|w| w.step.as_str()).unwrap_or_default(),
                    "when_is": when.map(|w| w.is.as_str()).unwrap_or_default(),
                })
            })
            .collect();
        let triggers: Vec<Value> = self
            .triggers
            .iter()
            .map(|t| {
                let mut all = json!({
                    "kind": "", "cron": "", "workflow": "", "ending": "passed",
                    "auth": "token", "key": "",
                });
                match t {
                    Trigger::Schedule { cron, .. } => {
                        all["kind"] = json!("schedule");
                        all["cron"] = json!(cron);
                    }
                    Trigger::After {
                        workflow, ending, ..
                    } => {
                        all["kind"] = json!("after");
                        all["workflow"] = json!(workflow);
                        all["ending"] = json!(ending);
                    }
                    Trigger::Webhook { auth, key, .. } => {
                        all["kind"] = json!("webhook");
                        all["auth"] = json!(auth);
                        all["key"] = json!(key);
                    }
                    Trigger::Issue { label, .. } => {
                        all["kind"] = json!("issue");
                        all["key"] = json!(label);
                    }
                }
                all
            })
            .collect();
        json!({
            "id": self.id, "name": self.name, "about": self.about, "input": self.input,
            "steps": steps, "triggers": triggers, "bots": [],
        })
    }
}
