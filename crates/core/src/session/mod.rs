//! Jihwi가 직접 띄우고 지시하는 세션.
//!
//! CLI마다 다른 규격은 `protocol`의 `Driver`가 맡는다. 이 모듈은 프로세스를 띄우고
//! 줄 단위 JSON을 실어 나르며, 화면이 쓸 상태를 `Record`에 모은다.

mod models;
pub mod protocol;

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

pub use models::{Choice, claude_models, models};
use protocol::Driver;

use crate::{living, model::Fact, transcript::Usage};

/// 부모 터미널의 세션을 가리키는 값. 물려주면 새 세션이 부모로 오인된다.
const PARENT_ENV: [&str; 5] = [
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
    "ORCA_TERMINAL_HANDLE",
    "ORCA_AGENT_SESSION_ID",
];
const MAX_LINES: usize = 500;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Codex,
    Agy,
}

impl Provider {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Agy];

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    /// `claude-sub:1`처럼 하위 에이전트의 주소도 받는다.
    pub fn of(address: &str) -> Option<Self> {
        let (kind, _) = address.split_once(':')?;
        Self::named(kind.trim_end_matches("-sub"))
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Agy => "agy",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Spec {
    pub provider: Provider,
    /// 이어받을 때는 비워 원래 모델을 그대로 쓴다.
    pub model: Option<String>,
    /// 모델이 effort를 받지 않으면 비운다.
    pub effort: Option<String>,
    pub cwd: PathBuf,
    /// 이어받을 세션의 ID
    pub resume: Option<String>,
    pub prompt: String,
    /// 파일을 읽기만 하는 세션인지. Codex는 셸로 읽으므로 승인을 묻는 대신 샌드박스로 쓰기를 막는다.
    /// claude와 agy는 읽기를 묻지 않아 그대로 두고, 쓰려는 요청은 화면이 거부한다.
    pub read_only: bool,
}

impl Spec {
    pub fn label(&self) -> String {
        let line = self.prompt.trim().lines().next().unwrap_or_default();
        line.chars().take(60).collect()
    }

    fn command(&self) -> Command {
        let mut command = Command::new(self.provider.name());
        match self.provider {
            Provider::Claude => {
                command.args(["-p", "--input-format", "stream-json"]);
                command.args(["--output-format", "stream-json", "--verbose"]);
                // `stdio`를 지정해야 승인 요청이 거부되지 않고 이쪽으로 온다.
                command.args(["--permission-prompts", "host"]);
                command.args(["--permission-prompt-tool", "stdio"]);
                // 사용자의 기본값이 무승인이어도 여기서는 묻게 한다.
                command.args(["--permission-mode", "manual"]);
                // 선택지 질문은 아직 그릴 수 없으므로 글로 묻게 한다.
                command.args(["--disallowedTools", "AskUserQuestion"]);
                match &self.resume {
                    Some(id) => command.args(["--resume", id]),
                    None => command.args(["--name", &self.label()]),
                };
                if let Some(model) = &self.model {
                    command.args(["--model", model]);
                }
                if let Some(effort) = &self.effort {
                    command.args(["--effort", effort]);
                }
            }
            Provider::Codex => {
                command.arg("app-server");
            }
            Provider::Agy => {
                command.arg("acp");
            }
        }
        command.current_dir(&self.cwd);
        command
    }
}

/// 사람의 허락을 기다리는 요청
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub id: String,
    pub title: String,
    pub detail: String,
    /// 되돌리기 어려운 낱말이 있으면 그 낱말. 사람이 직접 입력해야 허용된다.
    pub risk: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Started {
        address: String,
        /// 요청한 모델이 아니라 CLI가 실제로 쓴다고 알린 모델
        model: Option<String>,
    },
    /// 실제로 답한 모델. 안전장치나 한도 때문에 요청한 모델과 다를 수 있다.
    Model(String),
    Working,
    Text(String),
    Usage(Usage),
    /// 앞의 글에 이어지는 조각
    TextPart(String),
    Tool(String),
    Ask(Ask),
    /// 답했거나 필요 없어진 요청
    Settled(String),
    /// 한 차례가 끝나 다음 지시를 기다린다. 일이 제대로 됐다는 뜻은 아니다.
    Idle,
    Error(String),
    /// 시작하지 못해 더 지시할 수 없다. 프로세스도 끝낸다.
    Broken(String),
    Exited(Option<String>),
}

/// 화면이 세션을 조작하는 방법. 테스트에서는 모의 구현을 쓴다.
pub trait Agent {
    fn send(&self, prompt: &str);
    fn answer(&self, ask: &str, allow: bool);
    fn interrupt(&self);
    fn close(&self);
    /// 프로세스가 완전히 끝났는지
    fn closed(&self) -> bool;
}

struct Wire {
    driver: Box<dyn Driver>,
    /// 버리면 CLI의 표준 입력이 닫힌다.
    out: Option<mpsc::Sender<Value>>,
}

impl Wire {
    fn write(&self, messages: Vec<Value>) {
        if let Some(out) = &self.out {
            for message in messages {
                // 받는 쪽이 끝났으면 읽기 스레드가 종료를 알린다.
                out.send(message).ok();
            }
        }
    }
}

pub struct Session {
    wire: Arc<Mutex<Wire>>,
    pid: u32,
    exited: Arc<AtomicBool>,
}

impl Session {
    pub fn start(spec: &Spec, sink: impl Fn(Update) + Send + 'static) -> Result<Self> {
        ensure!(spec.cwd.is_dir(), "폴더가 없음: {}", spec.cwd.display());
        Self::spawn(&mut spec.command(), protocol::driver(spec), sink)
    }

    pub fn spawn(
        command: &mut Command,
        mut driver: Box<dyn Driver>,
        sink: impl Fn(Update) + Send + 'static,
    ) -> Result<Self> {
        let program = command.get_program().to_string_lossy().into_owned();
        for name in PARENT_ENV {
            command.env_remove(name);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // 끝낼 때 에이전트가 띄운 명령까지 함께 끝내려고 묶는다.
        let (mut child, living) =
            living::spawn(command).with_context(|| format!("{program} 실행 불가"))?;
        let mut stdin = child.stdin.take().context("stdin 없음")?;
        let stdout = child.stdout.take().context("stdout 없음")?;
        let stderr = child.stderr.take().context("stderr 없음")?;

        let (out, outgoing) = mpsc::channel::<Value>();
        thread::spawn(move || {
            for message in outgoing {
                if writeln!(stdin, "{message}").is_err() {
                    break;
                }
            }
        });
        let errors = thread::spawn(move || {
            let mut last = VecDeque::new();
            for line in BufReader::new(stderr).lines().map_while(|l| l.ok()) {
                last.push_back(line);
                if last.len() > 3 {
                    last.pop_front();
                }
            }
            Vec::from(last).join("\n")
        });

        let opening = driver.open();
        let wire = Arc::new(Mutex::new(Wire {
            driver,
            out: Some(out),
        }));
        lock(&wire).write(opening);
        let session = Self {
            wire: wire.clone(),
            pid: child.id(),
            exited: Arc::default(),
        };
        let exited = session.exited.clone();
        let pid = session.pid;
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let updates = {
                    let mut wire = lock(&wire);
                    let (replies, updates) = wire.driver.receive(&message);
                    wire.write(replies);
                    updates
                };
                if updates.iter().any(|u| matches!(u, Update::Broken(_))) {
                    lock(&wire).out = None;
                    signal(pid, "-TERM");
                }
                updates.into_iter().for_each(&sink);
            }
            let closed = lock(&wire).out.take().is_none();
            let status = child.wait();
            exited.store(true, Ordering::Release);
            let errors = errors.join().unwrap_or_default();
            drop(living);
            let failed = !closed && !status.is_ok_and(|s| s.success());
            sink(Update::Exited(failed.then(|| {
                format!("{program}가 비정상 종료됨\n{errors}")
                    .trim()
                    .to_owned()
            })));
        });
        Ok(session)
    }
}

impl Agent for Session {
    fn send(&self, prompt: &str) {
        let mut wire = lock(&self.wire);
        let messages = wire.driver.prompt(prompt);
        wire.write(messages);
    }

    fn answer(&self, ask: &str, allow: bool) {
        let mut wire = lock(&self.wire);
        let messages = wire.driver.answer(ask, allow);
        wire.write(messages);
    }

    fn interrupt(&self) {
        let mut wire = lock(&self.wire);
        let messages = wire.driver.interrupt();
        wire.write(messages);
    }

    fn close(&self) {
        lock(&self.wire).out = None;
        if !self.exited.load(Ordering::Acquire) {
            signal(self.pid, "-TERM");
            let (pid, exited) = (self.pid, self.exited.clone());
            thread::spawn(move || {
                thread::sleep(CLOSE_LIMIT);
                if !exited.load(Ordering::Acquire) {
                    signal(pid, "-KILL");
                }
            });
        }
    }

    fn closed(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }
}

const CLOSE_LIMIT: Duration = Duration::from_secs(3);

/// 에이전트와 에이전트가 띄운 명령에 함께 신호를 보낸다.
pub(crate) fn signal(group: u32, signal: &str) {
    Command::new("/bin/kill")
        .args([signal, "--", &format!("-{group}")])
        .stderr(Stdio::null())
        .status()
        .ok();
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

fn lock(wire: &Mutex<Wire>) -> MutexGuard<'_, Wire> {
    wire.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Starting,
    Working,
    Idle,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    You(String),
    Agent(String),
    Tool(String),
    Error(String),
}

/// 세션 하나의 지금 상태. 대화 내용은 메모리에만 두고 저장하지 않는다.
#[derive(Debug, Clone)]
pub struct Record {
    pub spec: Spec,
    pub address: String,
    pub model: Option<String>,
    pub usage: Option<Usage>,
    pub state: State,
    pub lines: Vec<Line>,
    pub asks: VecDeque<Ask>,
}

impl Record {
    /// `address`는 CLI가 세션 ID를 알려주기 전까지 쓰는 임시 주소다.
    pub fn new(spec: Spec, address: String) -> Self {
        let lines = vec![Line::You(spec.prompt.clone())];
        Self {
            spec,
            address,
            model: None,
            usage: None,
            state: State::Starting,
            lines,
            asks: VecDeque::new(),
        }
    }

    pub fn said(&mut self, prompt: &str) {
        self.push(Line::You(prompt.to_owned()));
        self.state = State::Working;
    }

    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Started { address, model } => {
                self.address = address;
                self.model = model.or(self.model.take());
            }
            Update::Working => self.state = State::Working,
            Update::Model(model) => self.model = Some(model),
            Update::Usage(usage) => self.usage = Some(usage),
            Update::Text(text) => self.push(Line::Agent(text)),
            Update::TextPart(part) => match self.lines.last_mut() {
                Some(Line::Agent(text)) => text.push_str(&part),
                _ => self.push(Line::Agent(part)),
            },
            Update::Tool(tool) => self.push(Line::Tool(tool)),
            Update::Ask(ask) => self.asks.push_back(ask),
            Update::Settled(id) => self.asks.retain(|a| a.id != id),
            Update::Idle => {
                self.asks.clear();
                self.state = State::Idle;
            }
            Update::Error(error) => self.push(Line::Error(error)),
            Update::Broken(error) => {
                self.asks.clear();
                self.push(Line::Error(format!("시작하지 못함: {error}")));
                self.state = State::Failed;
            }
            // 시작하지 못한 이유를 이미 적었다.
            Update::Exited(_) if self.state == State::Failed => {}
            Update::Exited(error) => {
                self.asks.clear();
                self.push(Line::Error(error.unwrap_or_else(|| "세션이 끝남".into())));
                self.state = State::Failed;
            }
        }
    }

    /// 오래된 줄부터 지워 `MAX_LINES`를 넘지 않게 한다.
    pub fn push(&mut self, line: Line) {
        self.lines.push(line);
        let extra = self.lines.len().saturating_sub(MAX_LINES);
        self.lines.drain(..extra);
    }

    pub fn working(&self) -> bool {
        matches!(self.state, State::Starting | State::Working)
    }

    pub fn fact(&self) -> Fact {
        let state = match self.state {
            _ if !self.asks.is_empty() => "waiting",
            State::Starting | State::Working => "busy",
            State::Idle => "idle",
            State::Failed => "failed",
        };
        Fact::Node {
            address: self.address.clone(),
            agent: self.spec.provider.name().into(),
            label: self.spec.label(),
            state: state.into(),
            cwd: Some(self.spec.cwd.display().to_string()),
            pid: None,
            model: self.model.clone(),
        }
    }
}

/// 요청한 모델이 답했는지. `opus` 같은 별칭과 `claude-opus-5-6`은 같은 모델로 본다.
pub fn answers_as(asked: &str, answered: &str) -> bool {
    let plain = |name: &str| {
        let name = name.split('[').next().unwrap_or_default();
        name.trim().to_lowercase()
    };
    let (asked, answered) = (plain(asked), plain(answered));
    asked == "default" || answered.contains(&asked) || asked.contains(&answered)
}

/// 되돌리기 어려운 일을 하는 낱말. 목록에 없는 위험한 명령도 있으므로 보조 장치로만 쓴다.
pub fn risk(command: &str) -> Option<String> {
    const WORDS: [&str; 20] = [
        "rm", "rmdir", "unlink", "delete", "drop", "truncate", "sudo", "kill", "pkill", "killall",
        "dd", "mkfs", "push", "deploy", "publish", "login", "logout", "reset", "clean", "pay",
    ];
    command
        .split(|c: char| !c.is_alphanumeric())
        .find(|word| WORDS.contains(&word.to_lowercase().as_str()))
        .map(str::to_owned)
}

/// 입력한 글로 고를 수 있는 폴더. `~`나 `/`로 시작하면 실제 폴더를 찾는다.
pub fn folders(query: &str, known: &[PathBuf], home: &Path) -> Vec<PathBuf> {
    let path = match query.strip_prefix('~') {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(query),
    };
    if !path.is_absolute() {
        let query = query.to_lowercase();
        return known
            .iter()
            .filter(|p| p.to_string_lossy().to_lowercase().contains(&query))
            .cloned()
            .collect();
    }
    let mut found: Vec<PathBuf> = path.is_dir().then(|| path.clone()).into_iter().collect();
    let inside = query.ends_with('/') || query == "~";
    let (parent, prefix) = if inside {
        (Some(path.as_path()), String::new())
    } else {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        (path.parent(), name.to_lowercase())
    };
    let mut children: Vec<PathBuf> = parent
        .and_then(|p| std::fs::read_dir(p).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.starts_with(&prefix) && !name.starts_with('.')
        })
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !found.contains(p))
        .collect();
    children.sort();
    found.extend(children);
    found
}
