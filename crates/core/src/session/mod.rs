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
use serde::{Deserialize, Serialize};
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
/// 있으면 로그인한 구독 대신 쓴 만큼 돈을 내는 길로 부르게 하는 값
const PAID_ENV: [&str; 6] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CODEX_API_KEY",
];
/// 세션을 붙드는 프로세스에도 사람이 허락했음을 전한다.
const PAID_OK: &str = "JIHWI_PAID_KEYS";
/// 앱이 설정을 읽어 정한 값. 세션을 붙드는 프로세스는 정하지 않고 물려받은 값을 따른다.
static PAID: Mutex<Option<bool>> = Mutex::new(None);

/// 환경 변수의 키로 부르게 할지. 사람이 설정에서 켠 때만 켠다.
pub fn allow_paid(on: bool) {
    *PAID.lock().unwrap_or_else(PoisonError::into_inner) = Some(on);
}

/// 사람이 허락하지 않았으면 구독으로만 부르게 키를 물려주지 않는다.
pub(crate) fn own_plan(command: &mut Command) -> &mut Command {
    let set = *PAID.lock().unwrap_or_else(PoisonError::into_inner);
    if set.unwrap_or_else(|| std::env::var_os(PAID_OK).is_some()) {
        return command.env(PAID_OK, "1");
    }
    command.env_remove(PAID_OK);
    for name in PAID_ENV {
        command.env_remove(name);
    }
    command
}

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

/// 세션이 묻지 않고 할 수 있는 일의 범위
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grant {
    #[default]
    Ask,
    /// 작업 폴더 안의 파일 수정만
    Edits,
    /// 위험한 낱말이 없는 명령까지
    Commands,
    /// CLI의 승인과 샌드박스를 모두 끈다.
    Full,
}

impl Grant {
    pub const ALL: [Self; 4] = [Self::Ask, Self::Edits, Self::Commands, Self::Full];

    /// 둘 가운데 좁은 쪽
    pub fn least(self, other: Self) -> Self {
        let place = |g: Self| Self::ALL.iter().position(|a| *a == g);
        if place(self) <= place(other) {
            self
        } else {
            other
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ask => "모두 묻기",
            Self::Edits => "수정 허용",
            Self::Commands => "명령까지 허용",
            Self::Full => "모두 허용",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Ask => "파일 수정과 명령을 하나씩 허락합니다",
            Self::Edits => "작업 폴더 안의 파일 수정은 묻지 않습니다",
            Self::Commands => "위험한 낱말이 없는 명령도 묻지 않습니다",
            Self::Full => "승인과 샌드박스를 끕니다. 삭제와 푸시도 묻지 않습니다",
        }
    }

    /// 앱이 대신 받아 줄 범위. `Full`에서도 CLI가 굳이 묻는 것은 위험한 낱말이 있으면 사람에게 넘긴다.
    pub fn auto(self) -> crate::run::Auto {
        use crate::run::Auto;
        match self {
            Self::Ask => Auto::Ask,
            Self::Edits => Auto::Edits,
            Self::Commands | Self::Full => Auto::Commands,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    pub grant: Grant,
    /// claude가 40만이 아니라 1M 토큰까지 압축하지 않고 쓰게 할지
    pub wide: bool,
}

impl Spec {
    /// 승인을 모두 끄고 띄울지. 읽기만 하는 세션은 늘 막아 둔다.
    pub fn unchecked(&self) -> bool {
        self.grant == Grant::Full && !self.read_only
    }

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
                if self.unchecked() {
                    command.arg("--dangerously-skip-permissions");
                } else {
                    // 사용자의 기본값이 무승인이어도 여기서는 묻게 한다.
                    command.args(["--permission-mode", "manual"]);
                }
                // 읽기만 하는 단계는 사람을 기다리지 않는다.
                if self.read_only {
                    command.args(["--disallowedTools", "AskUserQuestion"]);
                }
                match &self.resume {
                    Some(id) => command.args(["--resume", id]),
                    None => command.args(["--name", &self.label()]),
                };
                if self.wide {
                    command.args(["--autocompact", "1M"]);
                }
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
                if self.unchecked() {
                    command.arg("--dangerously-skip-permissions");
                }
            }
        }
        command.current_dir(&self.cwd);
        command
    }
}

/// 사람의 허락을 기다리는 요청
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub id: String,
    pub title: String,
    pub detail: String,
    /// 되돌리기 어려운 낱말이 있으면 그 낱말. 사람이 직접 입력해야 허용된다.
    pub risk: Option<String>,
    pub wants: Wants,
}

/// 허락을 받아 하려는 일. 앱이 대신 허락해도 되는지 판단할 때만 쓴다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wants {
    /// 알 수 없으므로 사람에게 묻는다.
    #[default]
    Other,
    Command,
    /// 읽을 파일. claude는 작업 폴더 밖의 파일만 묻는다.
    Read(String),
    /// 고칠 파일
    Edit(Vec<String>),
    /// 허락이 아니라 사람이 골라 답할 물음
    Choose(Vec<Question>),
}

/// 에이전트가 선택지와 함께 물은 것 하나
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// 답을 돌려줄 때 쓰는 이름
    pub id: String,
    pub text: String,
    pub options: Vec<Pick>,
    /// 여러 개를 고를 수 있는지
    pub many: bool,
    /// 답을 화면과 기록에 남기지 않을지
    pub secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick {
    pub label: String,
    pub about: String,
}

/// 답을 기다리지 않고 차례를 이어 가는 물음의 ID 앞부분
const OPEN: &str = "say:";

/// 물음과 답을 글로 적는다.
fn answered(questions: &[Question], answers: &[Vec<String>], hide: bool) -> String {
    let pairs = questions.iter().zip(answers).map(|(question, answer)| {
        let answer = match hide && question.secret {
            true => "(가림)".to_owned(),
            false => answer.join(", "),
        };
        format!("{}\n→ {answer}", question.text)
    });
    pairs.collect::<Vec<_>>().join("\n\n")
}

impl Ask {
    /// 사람 대신 허락해도 되는지. 고치려는 파일은 모두 `folder` 안에 있어야 한다.
    pub fn harmless(&self, auto: crate::run::Auto, folder: &Path) -> bool {
        use crate::run::Auto;
        if self.risk.is_some() || auto == Auto::Ask {
            return false;
        }
        match &self.wants {
            Wants::Other | Wants::Choose(_) => false,
            // 캡처한 화면을 볼 때마다 묻지 않도록 임시 폴더까지는 읽게 한다.
            Wants::Read(file) => {
                inside(folder, file)
                    || inside(&std::env::temp_dir(), file)
                    || inside(Path::new("/tmp"), file)
            }
            Wants::Command => auto == Auto::Commands || self.only_reads(folder),
            Wants::Edit(files) => !files.is_empty() && files.iter().all(|f| inside(folder, f)),
        }
    }
}

impl Ask {
    /// 폴더 안을 읽기만 하는 명령인지. agy는 `git log`도 묻기 때문에, 이것까지 막으면 조사를 할 수 없다.
    /// 조금이라도 모르겠으면 아니라고 한다.
    pub fn only_reads(&self, folder: &Path) -> bool {
        self.wants == Wants::Command && self.risk.is_none() && only_reads(&self.detail, folder)
    }
}

fn only_reads(command: &str, folder: &Path) -> bool {
    const LONGEST: usize = 1000;
    let command = command.replace("2>/dev/null", "").replace("2>&1", "");
    let odd = |c: char| "$`<>(){}\n\r".contains(c);
    if command.len() > LONGEST || command.contains(odd) {
        return false;
    }
    let command = command.replace("&&", ";").replace('|', ";");
    // 하나만 남은 `&`는 뒤에서 돌리는 명령이다.
    if command.contains('&') {
        return false;
    }
    let mut parts = command.split(';').map(str::trim).filter(|p| !p.is_empty());
    let mut any = false;
    parts.all(|part| {
        any = true;
        // 따옴표와 `\\`로 옵션을 숨기지 못하게 떼고 본다.
        let words = part.split_whitespace();
        let words: Vec<String> = words.map(|w| w.replace(['"', '\'', '\\'], "")).collect();
        let Some((name, args)) = words.split_first() else {
            return false;
        };
        let (denied, args): (&[&str], &[String]) = match name.as_str() {
            "ls" | "cat" | "head" | "wc" | "pwd" | "cd" | "echo" | "nl" | "cut" | "stat" => {
                (&[], args)
            }
            "grep" => (&[], args),
            "tail" => (&["-f", "-F", "--f", "--retry"], args),
            "rg" => (&["--pre", "--hostname-bin"], args),
            "find" => (&["-exec", "-ok", "-delete", "-fprint", "-fls"], args),
            "git" => {
                const READS: [&str; 9] = [
                    "log",
                    "show",
                    "diff",
                    "status",
                    "blame",
                    "ls-files",
                    "grep",
                    "shortlog",
                    "rev-parse",
                ];
                match args.split_first() {
                    Some((sub, rest)) if READS.contains(&sub.as_str()) => {
                        (&["--ou", "--op", "--ext", "--textc", "-O"], rest)
                    }
                    _ => return false,
                }
            }
            _ => return false,
        };
        args.iter()
            .all(|a| !denied.iter().any(|d| a.starts_with(d)) && near(a, folder))
    }) && any
}

/// 명령에 적은 말이 폴더 밖이나 비밀값 파일을 가리키지 않는지
fn near(word: &str, folder: &Path) -> bool {
    let value = match word.strip_prefix('-') {
        Some(option) => option
            .trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-')
            .trim_start_matches('='),
        None => word,
    };
    let up = value == ".." || value.contains("../") || value.ends_with("/..");
    let glob = value.starts_with('.') && value.contains(['*', '?', '[']);
    if up || glob || value.starts_with('~') || value.contains(".env") {
        return false;
    }
    // `HEAD:/x`처럼 저장소 안을 가리키는 말은 `/`로 시작하지 않는다.
    !value.starts_with('/')
        || Path::new(value).starts_with(folder)
        || folder
            .canonicalize()
            .is_ok_and(|real| Path::new(value).starts_with(real))
}

/// 심볼릭 링크를 따라가도 폴더 안인지. git이 쓰는 파일은 훅으로 명령을 실행할 수 있어 뺀다.
fn inside(folder: &Path, file: &str) -> bool {
    use std::path::Component;
    let path = folder.join(file);
    let odd = |c: Component| c == Component::ParentDir || c.as_os_str() == ".git";
    if path.components().any(odd) || path.is_symlink() {
        return false;
    }
    let Ok(folder) = folder.canonicalize() else {
        return false;
    };
    // 새 파일이면 이미 있는 가장 가까운 폴더로 본다.
    let mut real = path.ancestors().skip_while(|p| !p.exists());
    real.next()
        .and_then(|p| p.canonicalize().ok())
        .is_some_and(|p| p.starts_with(&folder))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// 허락하거나 거부한다. 물음을 거부하면 답하지 않고 알아서 정하게 한다.
    fn answer(&self, ask: &str, allow: bool);
    /// 물음마다 고른 것을 차례로 보낸다.
    fn reply(&self, ask: &str, answers: &[Vec<String>]);
    fn interrupt(&self);
    fn close(&self);
    /// 프로세스가 완전히 끝났는지
    fn closed(&self) -> bool;
    /// 앱이 꺼져도 세션을 붙들고 있는 프로세스의 이름
    fn host(&self) -> Option<&str> {
        None
    }
    /// 꺼진 동안 대신 허락할 범위를 바꾼다.
    fn grant(&self, _: Grant) {}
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
        own_plan(command);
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

    fn reply(&self, ask: &str, answers: &[Vec<String>]) {
        let mut wire = lock(&self.wire);
        let messages = wire.driver.reply(ask, answers);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Starting,
    Working,
    Idle,
    /// 하던 중에 프로세스가 사라짐. 메시지를 보내면 같은 대화를 이어 간다.
    Cut,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Line {
    You(String),
    Agent(String),
    Tool(String),
    Error(String),
}

/// 세션 하나의 지금 상태
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
        // 물음에 답하는 대신 다른 말을 했다.
        self.asks.retain(|a| !a.id.starts_with(OPEN));
    }

    /// 물음에 답했다.
    pub fn replied(&mut self, ask: &str, answers: &[Vec<String>]) {
        let found = self.asks.iter().position(|a| a.id == ask);
        let Some(ask) = found.and_then(|at| self.asks.remove(at)) else {
            return;
        };
        if let Wants::Choose(questions) = &ask.wants {
            self.push(Line::You(answered(questions, answers, true)));
        }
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
            State::Cut => "cut",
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

/// 결과를 이 컴퓨터 밖으로 내보내는 명령의 낱말
pub fn outbound(command: &str) -> Option<String> {
    const WORDS: [&str; 4] = ["push", "deploy", "publish", "pay"];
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_grant_turns_the_checks_off() {
        let skips = |provider, grant, read_only| {
            let spec = Spec {
                provider,
                model: None,
                effort: None,
                cwd: std::env::temp_dir(),
                resume: None,
                prompt: String::new(),
                read_only,
                grant,
                wide: false,
            };
            let command = spec.command();
            let mut args = command.get_args();
            args.any(|a| a == "--dangerously-skip-permissions")
        };
        for provider in [Provider::Claude, Provider::Agy] {
            for grant in Grant::ALL {
                assert_eq!(skips(provider, grant, false), grant == Grant::Full);
                assert!(
                    !skips(provider, grant, true),
                    "읽기만 하는 세션은 막아 둔다"
                );
            }
        }
    }

    #[test]
    fn paid_keys_are_not_handed_to_a_cli() {
        let has = |command: &Command, key: &str| {
            let mut all = command.get_envs();
            all.any(|(k, v)| k == key && v.is_none())
        };
        let mut command = Command::new("claude");
        own_plan(&mut command);
        assert!(PAID_ENV.iter().all(|key| has(&command, key)));
        assert!(!has(&command, "CLAUDE_CODE_OAUTH_TOKEN"), "구독 로그인이다");
    }
}
