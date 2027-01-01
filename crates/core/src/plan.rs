//! 나눈 조각에서 협업 패턴과 모델을 정한 실행 계획.
//!
//! 조각은 모델이 나누지만 패턴은 여기서 정해진 규칙으로 고른다. 조각이 같으면 계획도 같다.

use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    budget::BudgetState,
    routing::{Duty, Need, Rules, Topic},
    session::{Choice, Provider, risk},
};

/// 너무 잘게 나누면 넘기는 비용이 더 든다.
pub const MAX_PIECES: usize = 12;
/// 독립인 조각이 이보다 많으면 조각마다 세션을 띄우지 않고 작업판에서 나눠 가져간다.
const MAX_SPLIT: usize = 4;
const BOARD_SESSIONS: usize = 3;
const MAX_TOGETHER: usize = 5;
pub const DEBATERS: usize = 3;

/// 모델이 나눈 조각. 번호는 1부터 센다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Piece {
    pub title: String,
    pub task: String,
    pub duty: Option<Duty>,
    #[serde(default)]
    pub topics: BTreeSet<Topic>,
    /// 결과를 기다려야 하는 앞 조각
    #[serde(default)]
    pub after: Vec<usize>,
    /// 고칠 파일이나 폴더
    #[serde(default)]
    pub files: Vec<String>,
    /// 성공해야 하는 명령
    #[serde(default)]
    pub check: String,
    /// 명령으로 확인할 수 없는 통과 기준
    #[serde(default)]
    pub done: String,
    /// 비교할 설계안이나 원인이 여럿인지
    #[serde(default)]
    pub compare: bool,
    /// 이 조각이 검토하는 앞 조각
    #[serde(default)]
    pub reviews: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assigned {
    pub provider: Provider,
    pub model: String,
    pub effort: Option<String>,
    pub reason: String,
}

/// 계획의 한 단계. `after`와 `reviews`는 0부터 세는 앞 단계의 자리다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub title: String,
    pub task: String,
    pub duty: Duty,
    pub topics: BTreeSet<Topic>,
    pub after: BTreeSet<usize>,
    pub files: Vec<String>,
    pub check: Option<String>,
    pub done: String,
    pub compare: bool,
    pub reviews: BTreeSet<usize>,
    /// 쓸 수 있는 모델이 없으면 비어 있고, 사람이 골라야 한다.
    pub assigned: Option<Assigned>,
    /// 다른 구독의 모델. 토론에 함께 들어가고, 두 번 실패하면 넘겨받는다.
    #[serde(default)]
    pub others: Vec<Assigned>,
    /// 워크플로우에서 온 단계에만 있는 것
    #[serde(default)]
    pub flow: Flow,
}

/// 단계를 누가 하는지
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// 세션이 한다.
    #[default]
    Agent,
    /// 정해 둔 명령을 앱이 실행한다. 모델을 부르지 않는다.
    Command,
    /// 사람이 받아들일 때까지 기다린다.
    Approval,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "세션",
            Self::Command => "명령",
            Self::Approval => "사람의 승인",
        }
    }
}

/// 앞 단계의 선택이 `is`일 때만 한다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct When {
    pub step: usize,
    pub is: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Flow {
    pub kind: Kind,
    pub when: Option<When>,
    /// 끝나면 골라야 하는 말. 명령이면 첫째가 성공, 둘째가 실패다.
    pub choices: Vec<String>,
    /// 파일을 고치지 못한다. 승인 요청은 앱이 거부한다.
    pub read_only: bool,
    /// 앞 단계의 세션에서 이어서 한다.
    pub keep: bool,
    /// 맡은 봇의 ID
    pub bot: Option<String>,
    /// 봇의 역할과 기억
    pub role: String,
    /// 다른 구독을 먼저 쓸 단계. 같은 것을 따로 보는 봇들이 한 모델에 몰리지 않게 한다.
    pub apart: BTreeSet<usize>,
    /// 사람이 모델을 정해 두었는지
    pub pinned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pattern {
    Alone,
    Sequence,
    Split,
    Board,
    Debate,
}

impl Pattern {
    pub fn name(self) -> &'static str {
        match self {
            Self::Alone => "혼자",
            Self::Sequence => "순차",
            Self::Split => "분담",
            Self::Board => "작업판",
            Self::Debate => "토론",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Alone => "세션 하나가 처음부터 끝까지 합니다",
            Self::Sequence => "단계를 나눠 앞이 끝나면 다음을 합니다",
            Self::Split => "서로 독립인 단계를 여러 세션이 동시에 합니다",
            Self::Board => "독립인 단계가 많을 때 몇 세션이 하나씩 가져갑니다",
            Self::Debate => "세 세션이 따로 답하고 서로 검토합니다. 파일은 고치지 않습니다",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// 사람이 처음 적은 할 일
    pub task: String,
    pub steps: Vec<Step>,
    pub pattern: Pattern,
    pub reason: String,
    /// 동시에 도는 세션 수
    pub together: usize,
    /// 사람이 패턴을 골랐는지
    chosen: bool,
    /// 같은 파일을 고쳐서 차례를 만든 단계가 있는지
    serialized: bool,
}

impl Plan {
    pub fn new(task: &str, pieces: Vec<Piece>) -> Result<Self> {
        ensure!(!pieces.is_empty(), "나눈 단계가 없음");
        ensure!(
            pieces.len() <= MAX_PIECES,
            "단계가 {}개로 너무 많음. {MAX_PIECES}개까지 가능",
            pieces.len()
        );
        let mut steps = Vec::with_capacity(pieces.len() + 1);
        for (at, piece) in pieces.into_iter().enumerate() {
            steps.push(Step::new(at, piece)?);
        }
        let mut plan = Self {
            task: task.to_owned(),
            steps,
            pattern: Pattern::Alone,
            reason: String::new(),
            together: 1,
            chosen: false,
            serialized: false,
        };
        plan.keep_files_apart();
        plan.join_results();
        plan.choose();
        Ok(plan)
    }

    /// 워크플로우의 단계는 사람이 정한 순서와 갈래를 그대로 쓴다. 합치는 단계를 붙이지 않는다.
    pub fn from_flow(task: String, steps: Vec<Step>) -> Self {
        let mut plan = Self {
            task,
            steps,
            pattern: Pattern::Sequence,
            reason: String::new(),
            together: 1,
            chosen: false,
            serialized: false,
        };
        let pattern = if plan.width() > 1 {
            Pattern::Split
        } else {
            Pattern::Sequence
        };
        plan.apply(pattern, "워크플로우에 정한 순서".into());
        plan
    }

    /// 같은 파일을 고치는 단계가 동시에 돌지 않게 앞뒤를 정한다.
    fn keep_files_apart(&mut self) {
        for later in 0..self.steps.len() {
            for earlier in 0..later {
                let shares = overlap(&self.steps[earlier].files, &self.steps[later].files);
                if shares && !self.waits(later, earlier) {
                    self.steps[later].after.insert(earlier);
                    self.serialized = true;
                }
            }
        }
    }

    /// 갈라진 결과를 합치는 단계가 없으면 끝에 붙인다.
    fn join_results(&mut self) {
        let ends: BTreeSet<usize> = (0..self.steps.len())
            .filter(|at| !self.steps.iter().any(|s| s.after.contains(at)))
            .collect();
        if ends.len() < 2 {
            return;
        }
        self.steps.push(Step {
            title: "결과 합치기".into(),
            task: "앞 단계들의 결과를 합치고, 서로 어긋나거나 빠진 것이 있는지 확인하세요.".into(),
            duty: Duty::T1Judge,
            topics: BTreeSet::new(),
            after: ends,
            files: Vec::new(),
            check: None,
            done: "모든 단계의 결과가 들어 있고 서로 어긋나지 않음".into(),
            compare: false,
            reviews: BTreeSet::new(),
            assigned: None,
            others: Vec::new(),
            flow: Flow::default(),
        });
    }

    /// `step`이 `other`가 끝나기를 기다리는지. 사이에 다른 단계가 있어도 된다.
    pub(crate) fn waits(&self, step: usize, other: usize) -> bool {
        let after = &self.steps[step].after;
        after.contains(&other) || after.iter().any(|&a| a > other && self.waits(a, other))
    }

    /// 동시에 시작할 수 있는 단계끼리 묶은 차례
    pub fn waves(&self) -> Vec<Vec<usize>> {
        let mut depth = vec![0; self.steps.len()];
        let mut waves: Vec<Vec<usize>> = Vec::new();
        for (at, step) in self.steps.iter().enumerate() {
            depth[at] = step.after.iter().map(|&a| depth[a] + 1).max().unwrap_or(0);
            waves.resize(waves.len().max(depth[at] + 1), Vec::new());
            waves[depth[at]].push(at);
        }
        waves
    }

    fn width(&self) -> usize {
        self.waves().iter().map(Vec::len).max().unwrap_or(1)
    }

    fn choose(&mut self) {
        let width = self.width();
        let (pattern, reason) = match (self.steps.len(), width) {
            (1, _) if self.steps[0].compare => {
                (Pattern::Debate, "비교할 안이 여럿이라 의견을 모음".into())
            }
            (1, _) => (Pattern::Alone, "나눌 필요가 없음".into()),
            (_, 1) if self.serialized => (
                Pattern::Sequence,
                "같은 파일을 고치는 단계가 있어 차례로".into(),
            ),
            (_, 1) => (
                Pattern::Sequence,
                "앞 결과가 있어야 다음을 할 수 있음".into(),
            ),
            (_, ..=MAX_SPLIT) => (Pattern::Split, format!("서로 독립인 단계가 {width}개")),
            _ => (
                Pattern::Board,
                format!("서로 독립인 단계가 {width}개로 많아 나눠 가져감"),
            ),
        };
        self.chosen = false;
        self.apply(pattern, reason);
    }

    fn apply(&mut self, pattern: Pattern, reason: String) {
        self.pattern = pattern;
        self.reason = reason;
        self.together = match pattern {
            Pattern::Alone | Pattern::Sequence => 1,
            Pattern::Split => self.width().min(MAX_TOGETHER),
            Pattern::Board => self.width().min(BOARD_SESSIONS),
            Pattern::Debate => DEBATERS,
        };
    }

    /// 단계 사이의 순서를 어기지 않고 고를 수 있는 패턴
    pub fn options(&self) -> Vec<Pattern> {
        let mut options = vec![Pattern::Alone];
        if self.steps.len() == 1 {
            // 토론은 파일을 고치지 않는다.
            if self.steps[0].files.is_empty() {
                options.push(Pattern::Debate);
            }
            return options;
        }
        options.push(Pattern::Sequence);
        if self.width() > 1 {
            options.extend([Pattern::Split, Pattern::Board]);
        }
        options
    }

    /// 사람이 먼저 고른 방식을 쓴다. 나눈 단계에 맞지 않으면 그대로 두고 false
    pub fn prefer(&mut self, pattern: Pattern) -> bool {
        if !self.options().contains(&pattern) {
            return false;
        }
        self.chosen = true;
        self.apply(pattern, "직접 고름".into());
        true
    }

    /// 나누지 않고 세 세션에 같은 일을 묻는 계획
    pub fn debate(task: &str, need: &Need) -> Result<Self> {
        let line = task.lines().next().unwrap_or_default();
        Self::new(
            task,
            vec![Piece {
                title: line.chars().take(40).collect(),
                task: task.to_owned(),
                duty: Some(need.duty),
                topics: need.topics.clone(),
                compare: true,
                ..Piece::default()
            }],
        )
    }

    pub fn turn_pattern(&mut self, by: isize) {
        self.turn_among(&self.options(), by);
    }

    pub(crate) fn turn_among(&mut self, options: &[Pattern], by: isize) {
        let at = options.iter().position(|p| *p == self.pattern);
        let next = at.unwrap_or(0) as isize + by;
        let next = options[next.rem_euclid(options.len() as isize) as usize];
        if next != self.pattern {
            self.chosen = true;
            self.apply(next, "직접 고름".into());
        }
    }

    /// 동시에 도는 세션 수를 하나 늘린다. 더 늘릴 수 없으면 2로 돌아간다.
    pub fn turn_together(&mut self) {
        if matches!(self.pattern, Pattern::Split | Pattern::Board) {
            let most = self.width().min(MAX_TOGETHER);
            self.together = if self.together >= most {
                2
            } else {
                self.together + 1
            };
        }
    }

    /// 끝까지 실행할 때 띄우는 세션 수
    pub fn sessions(&self) -> usize {
        let steps = self.steps.len();
        let debates = self.steps.iter().filter(|s| s.compare).count();
        match self.pattern {
            Pattern::Alone => 1,
            Pattern::Debate => DEBATERS,
            Pattern::Sequence | Pattern::Split => steps + debates * (DEBATERS - 1),
            Pattern::Board => steps - self.width() + self.together + debates * (DEBATERS - 1),
        }
    }

    /// 단계를 지운다. 그 단계를 기다리던 단계는 그 앞 단계를 기다린다.
    pub fn remove(&mut self, at: usize) -> bool {
        if self.steps.len() < 2 || at >= self.steps.len() {
            return false;
        }
        let gone = self.steps.remove(at);
        let shift = |set: &BTreeSet<usize>| -> BTreeSet<usize> {
            let kept = set.iter().filter(|&&i| i != at);
            kept.map(|&i| i - usize::from(i > at)).collect()
        };
        for step in &mut self.steps {
            if step.after.contains(&at) {
                step.after.extend(&gone.after);
            }
            step.after = shift(&step.after);
            step.reviews = shift(&step.reviews);
        }
        if self.chosen && self.options().contains(&self.pattern) {
            self.apply(self.pattern, "직접 고름".into());
        } else {
            self.choose();
        }
        true
    }

    /// 단계마다 모델을 고른다. 검토하는 단계는 만든 쪽과 다른 구독을 먼저 쓴다.
    pub fn assign(
        &mut self,
        rules: &Rules,
        models: &[Choice],
        budgets: &HashMap<Provider, BudgetState>,
    ) {
        for at in 0..self.steps.len() {
            self.assign_step(at, rules, models, budgets);
        }
    }

    pub(crate) fn assign_step(
        &mut self,
        at: usize,
        rules: &Rules,
        models: &[Choice],
        budgets: &HashMap<Provider, BudgetState>,
    ) {
        let step = &self.steps[at];
        if step.flow.kind != Kind::Agent || step.flow.pinned {
            return;
        }
        let makers = step.reviews.union(&step.flow.apart);
        let makers = makers.filter_map(|&i| Some(self.steps[i].assigned.as_ref()?.provider));
        let need = Need {
            duty: step.duty,
            topics: step.topics.clone(),
            avoid: makers.collect(),
        };
        self.steps[at].assigned = rules.route(&need, models, budgets).map(|route| {
            let choice = &models[route.model];
            Assigned {
                provider: choice.provider,
                model: choice.model.clone(),
                effort: choice.efforts.get(route.effort).cloned(),
                reason: route.reason,
            }
        });
    }

    /// 단계마다 이미 쓴 구독을 뺀 나머지에서 대신할 모델을 고른다.
    pub fn assign_others(
        &mut self,
        rules: &Rules,
        models: &[Choice],
        budgets: &HashMap<Provider, BudgetState>,
    ) {
        for step in &mut self.steps {
            let mut used: Vec<Provider> = step.assigned.iter().map(|a| a.provider).collect();
            step.others.clear();
            while step.others.len() + 1 < DEBATERS {
                let left: Vec<Choice> = models
                    .iter()
                    .filter(|m| !used.contains(&m.provider))
                    .cloned()
                    .collect();
                let need = Need {
                    duty: step.duty,
                    topics: step.topics.clone(),
                    avoid: BTreeSet::new(),
                };
                let Some(route) = rules.route(&need, &left, budgets) else {
                    break;
                };
                let choice = &left[route.model];
                used.push(choice.provider);
                step.others.push(Assigned {
                    provider: choice.provider,
                    model: choice.model.clone(),
                    effort: choice.efforts.get(route.effort).cloned(),
                    reason: route.reason,
                });
            }
        }
    }

    /// 혼자 할 때 쓸 모델. 가장 어려운 단계에 맞춘다.
    pub fn hardest(&self) -> &Step {
        let steps = self.steps.iter();
        let hardest = steps.max_by_key(|s| (s.topics.contains(&Topic::Boundary), s.duty));
        hardest.expect("단계는 언제나 하나 이상이다")
    }

    /// 한 세션에 모두 맡길 때 보낼 글
    pub fn prompt(&self) -> String {
        if let [step] = &self.steps[..] {
            return match step.goal() {
                Some(goal) => format!("{}\n\n완료 조건: {goal}", step.task),
                None => step.task.clone(),
            };
        }
        let mut prompt = format!("{}\n\n아래 순서로 하세요.", self.task);
        for (at, step) in self.steps.iter().enumerate() {
            prompt += &format!("\n{}. {}: {}", at + 1, step.title, step.task);
            if let Some(goal) = step.goal() {
                prompt += &format!("\n   완료 조건: {goal}");
            }
        }
        prompt
    }

    /// 한 세션에 모두 맡길 때 마지막에 성공해야 하는 명령
    pub fn check(&self) -> Option<String> {
        let mut checks: Vec<&str> = Vec::new();
        // 명령 단계의 명령은 배포처럼 한 번만 해야 하는 일일 수 있다.
        let proofs = self.steps.iter().filter(|s| s.flow.kind == Kind::Agent);
        for check in proofs.filter_map(|s| s.check.as_deref()) {
            if !checks.contains(&check) {
                checks.push(check);
            }
        }
        match checks[..] {
            [] => None,
            [check] => Some(check.to_owned()),
            // 괄호로 묶어야 `a || b`가 든 명령도 하나씩 판정한다.
            _ => {
                let each: Vec<String> = checks.iter().map(|c| format!("({c})")).collect();
                Some(each.join(" && "))
            }
        }
    }
}

impl Step {
    fn new(at: usize, piece: Piece) -> Result<Self> {
        let number = at + 1;
        let line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = line(&piece.title);
        let task = piece.task.trim().to_owned();
        ensure!(!title.is_empty(), "{number}단계에 제목이 없음");
        ensure!(!task.is_empty(), "{number}단계에 할 일이 없음");
        let earlier = |numbers: &[usize]| -> Result<BTreeSet<usize>> {
            let mut found = BTreeSet::new();
            for &n in numbers {
                if n == 0 || n >= number {
                    bail!("{number}단계가 앞에 없는 {n}단계를 가리킴");
                }
                found.insert(n - 1);
            }
            Ok(found)
        };
        let reviews = earlier(&piece.reviews)?;
        let mut after = earlier(&piece.after)?;
        after.extend(&reviews);
        let files: Vec<String> = piece.files.iter().map(|f| tidy(f)).collect();
        let mut step = Self {
            title,
            task,
            duty: piece.duty.unwrap_or(Duty::T1Code),
            topics: piece.topics,
            after,
            compare: piece.compare && files.is_empty(),
            files,
            check: None,
            done: line(&piece.done),
            reviews,
            assigned: None,
            others: Vec::new(),
            flow: Flow::default(),
        };
        // 모델이 적은 명령은 앱이 승인 없이 실행하게 되므로 위험한 것은 받지 않는다.
        let check = piece.check.trim();
        if !check.is_empty() && !check.contains('\n') && risk(check).is_none() {
            step.check = Some(check.to_owned());
        }
        Ok(step)
    }

    /// 완료 조건을 한 줄로. 명령은 `$ `로 시작한다.
    pub fn goal(&self) -> Option<String> {
        match &self.check {
            Some(check) => Some(format!("$ {check}")),
            None => Some(self.done.clone()).filter(|d| !d.is_empty()),
        }
    }

    pub fn set_goal(&mut self, text: &str) {
        let text = text.trim();
        let check = text.strip_prefix('$').map(str::trim);
        self.check = check.filter(|c| !c.is_empty()).map(str::to_owned);
        self.done = if check.is_some() { "" } else { text }.to_owned();
    }
}

fn tidy(path: &str) -> String {
    let path = path.trim().trim_start_matches("./").trim_end_matches('/');
    if path.is_empty() { "." } else { path }.to_owned()
}

/// 같은 파일이거나 한쪽이 다른 쪽을 담은 폴더인지
fn overlap(a: &[String], b: &[String]) -> bool {
    let within = |inner: &str, outer: &str| {
        let rest = inner.strip_prefix(outer);
        outer == "." || rest.is_some_and(|r| r.is_empty() || r.starts_with('/'))
    };
    a.iter()
        .any(|a| b.iter().any(|b| within(a, b) || within(b, a)))
}
