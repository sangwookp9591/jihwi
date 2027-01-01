//! 앱이 꺼져도 세션을 붙들고 있는 프로세스.
//!
//! 세션마다 `jihwi host <폴더> <이름>`을 하나씩 띄운다. 이 프로세스가 CLI의 부모이고, 앱은 소켓으로
//! 붙었다 떨어진다. 앱이 없는 동안 생긴 일은 모아 두었다가 다시 붙을 때 순서대로 넘긴다.
//!
//! 이름마다 파일이 셋이다. `.json`은 시작할 내용, `.sock`은 붙는 곳, `.end`는 앱이 없을 때
//! 끝난 세션이 남긴 마지막 상태다.

use std::{
    collections::BTreeSet,
    fs::{self, Permissions},
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    living,
    session::{Agent, Grant, Line, Record, Session, Spec, State, Update},
};

/// 앱과 주고받는 말이 바뀌면 올린다. 다르면 붙지 않는다.
const VERSION: u32 = 1;
/// 앱 없이 쉬기만 하는 세션을 붙들고 있는 시간. 지나면 프로세스만 끝내고 대화는 이어 갈 수 있다.
const KEEP: Duration = Duration::from_secs(600);
const START_LIMIT: Duration = Duration::from_secs(10);
const HELLO_LIMIT: Duration = Duration::from_secs(3);

/// 앱이 없는 동안의 일. `base`에 `missed`를 차례로 더하면 지금 상태가 된다.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Back {
    #[serde(default)]
    version: u32,
    pub base: Record,
    pub missed: Vec<Update>,
}

#[derive(Serialize, Deserialize)]
enum Order {
    Send(String),
    Answer {
        id: String,
        allow: bool,
    },
    Reply {
        id: String,
        answers: Vec<Vec<String>>,
    },
    Interrupt,
    Grant(Grant),
    Close,
}

/// 앱을 끄기 전에 적어 두는 세션 하나. 다시 켤 때 이것으로 화면을 되살린다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub host: Option<String>,
    pub address: String,
    pub spec: Spec,
    pub model: Option<String>,
    pub task: String,
    pub auto: bool,
    pub working: bool,
    pub cut: bool,
    pub interrupted: bool,
    /// 세션이 준비되면 보낼 글
    pub waiting: Vec<String>,
    pub handoff: Option<String>,
    /// 여러 세션의 작업에서 맡은 자리: 작업, 자리, 순번
    pub seat: Option<(String, usize, usize)>,
    pub member: Option<String>,
    /// 결과를 넘길 세션의 순서
    pub links: Vec<usize>,
}

pub enum Found {
    Live(Box<dyn Agent>, Back),
    /// 앱이 없는 동안 프로세스가 끝남
    Ended(Back),
    Gone,
}

/// 세션을 붙드는 프로세스들이 쓰는 폴더
#[derive(Clone)]
pub struct Hosts {
    folder: PathBuf,
    program: PathBuf,
    /// 시험에서 가짜 CLI를 찾게 한다.
    pub path: Option<String>,
}

impl Hosts {
    /// `program`은 `host` 명령을 아는 실행 파일이다. 소켓 경로는 104바이트를 넘을 수 없어 짧은 폴더를 쓴다.
    pub fn new(folder: PathBuf, program: PathBuf) -> Result<Self> {
        fs::create_dir_all(&folder)?;
        // 대화와 지시가 들어 있다.
        fs::set_permissions(&folder, Permissions::from_mode(0o700))?;
        Ok(Self {
            folder,
            program,
            path: None,
        })
    }

    /// 앱을 새 버전으로 바꿔도 도는 파일이 바뀌지 않게 복사해 쓴다.
    fn copy(&self) -> Result<PathBuf> {
        let about = fs::metadata(&self.program)?;
        let at = about.modified()?.duration_since(UNIX_EPOCH)?.as_millis();
        let name = format!("jihwi-{at}-{}", about.len());
        let copy = self.folder.join(&name);
        if !copy.exists() {
            for old in fs::read_dir(&self.folder)?.flatten() {
                // 도는 파일은 지워도 끝날 때까지 그대로 읽을 수 있다.
                if old.file_name().to_string_lossy().starts_with("jihwi-") {
                    fs::remove_file(old.path()).ok();
                }
            }
            let fresh = self.folder.join("jihwi.tmp");
            fs::copy(&self.program, &fresh)?;
            fs::rename(&fresh, &copy)?;
        }
        Ok(copy)
    }

    pub fn start(
        &self,
        spec: &Spec,
        sink: impl Fn(Update) + Send + 'static,
    ) -> Result<Box<dyn Agent>> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        ensure!(spec.cwd.is_dir(), "폴더가 없음: {}", spec.cwd.display());
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let id = format!("{now}-{}-{next}", std::process::id());
        write(&self.folder.join(format!("{id}.json")), spec)?;
        let mut command = Command::new(self.copy()?);
        command.arg("host").arg(&self.folder).arg(&id);
        crate::session::own_plan(&mut command);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        // 앱의 프로세스 묶음에 있으면 앱과 함께 끝날 수 있다.
        let mut child = command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("세션을 붙들 프로세스를 띄우지 못함")?;
        let gone = Arc::new(AtomicBool::new(false));
        let seen = gone.clone();
        thread::spawn(move || {
            child.wait().ok();
            seen.store(true, Ordering::Release);
        });
        let (hosted, orders) = Hosted::new(id.clone());
        let done = hosted.done.clone();
        let socket = self.folder.join(format!("{id}.sock"));
        thread::spawn(move || {
            let started = Instant::now();
            let joined = loop {
                match join(&socket) {
                    Ok(joined) => break Ok(joined),
                    Err(e) if gone.load(Ordering::Acquire) || started.elapsed() > START_LIMIT => {
                        break Err(e);
                    }
                    Err(_) => thread::sleep(Duration::from_millis(20)),
                }
            };
            match joined {
                Ok((stream, reader, back)) => {
                    back.missed.into_iter().for_each(&sink);
                    talk(stream, reader, orders, done, sink);
                }
                Err(e) => {
                    done.store(true, Ordering::Release);
                    sink(Update::Broken(format!("{e:#}")));
                }
            }
        });
        Ok(Box::new(hosted))
    }

    /// 앞서 띄운 세션에 다시 붙는다.
    pub fn attach(&self, id: &str, sink: impl Fn(Update) + Send + 'static) -> Found {
        if let Ok((stream, reader, back)) = join(&self.folder.join(format!("{id}.sock"))) {
            let (hosted, orders) = Hosted::new(id.to_owned());
            let done = hosted.done.clone();
            thread::spawn(move || talk(stream, reader, orders, done, sink));
            return Found::Live(Box::new(hosted), back);
        }
        let end = self.folder.join(format!("{id}.end"));
        let found = read::<Back>(&end);
        for kind in ["sock", "json", "end"] {
            fs::remove_file(self.folder.join(format!("{id}.{kind}"))).ok();
        }
        found.map_or(Found::Gone, Found::Ended)
    }

    /// 앱이 적어 두지 못하고 꺼졌어도 남아 있는 세션
    pub fn strays(&self, known: &[Kept]) -> Vec<Kept> {
        let files = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let ids: BTreeSet<String> = files
            .filter_map(|f| {
                let name = f.file_name().into_string().ok()?;
                let (id, kind) = name.rsplit_once('.')?;
                let ours = kind == "sock" || kind == "end";
                (ours && !known.iter().any(|k| k.host.as_deref() == Some(id))).then(|| id.into())
            })
            .collect();
        ids.into_iter()
            .filter_map(|id| {
                let spec: Spec = read(&self.folder.join(format!("{id}.json"))).or_else(|| {
                    let back: Back = read(&self.folder.join(format!("{id}.end")))?;
                    Some(back.base.spec)
                })?;
                Some(Kept {
                    host: Some(id),
                    address: String::new(),
                    task: spec.prompt.clone(),
                    spec,
                    model: None,
                    auto: false,
                    working: false,
                    cut: false,
                    interrupted: false,
                    waiting: Vec::new(),
                    handoff: None,
                    seat: None,
                    member: None,
                    links: Vec::new(),
                })
            })
            .collect()
    }

    pub fn kept(&self) -> Vec<Kept> {
        read(&self.folder.join("open")).unwrap_or_default()
    }

    pub fn keep(&self, kept: &[Kept]) -> Result<()> {
        write(&self.folder.join("open"), &kept)
    }
}

fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let fresh = path.with_extension("tmp");
    fs::write(&fresh, serde_json::to_vec(value)?)?;
    fs::rename(&fresh, path).with_context(|| format!("쓸 수 없음: {}", path.display()))
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn join(socket: &Path) -> Result<(UnixStream, BufReader<UnixStream>, Back)> {
    let stream = UnixStream::connect(socket).context("세션을 붙든 프로세스에 붙지 못함")?;
    stream.set_read_timeout(Some(HELLO_LIMIT))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let back: Back = serde_json::from_str(&line).context("알 수 없는 형식")?;
    ensure!(
        back.version == VERSION,
        "세션을 붙든 프로세스의 버전이 다름"
    );
    stream.set_read_timeout(None)?;
    Ok((stream, reader, back))
}

/// 앱 쪽 손잡이. 버려도 세션은 끝나지 않는다.
struct Hosted {
    id: String,
    orders: mpsc::Sender<Order>,
    done: Arc<AtomicBool>,
}

impl Hosted {
    fn new(id: String) -> (Self, mpsc::Receiver<Order>) {
        let (orders, received) = mpsc::channel();
        let done = Arc::default();
        (Self { id, orders, done }, received)
    }

    fn order(&self, order: Order) {
        // 받는 쪽이 끝났으면 읽는 스레드가 종료를 알린다.
        self.orders.send(order).ok();
    }
}

impl Agent for Hosted {
    fn send(&self, prompt: &str) {
        self.order(Order::Send(prompt.to_owned()));
    }
    fn answer(&self, ask: &str, allow: bool) {
        let id = ask.to_owned();
        self.order(Order::Answer { id, allow });
    }
    fn reply(&self, ask: &str, answers: &[Vec<String>]) {
        let (id, answers) = (ask.to_owned(), answers.to_vec());
        self.order(Order::Reply { id, answers });
    }
    fn interrupt(&self) {
        self.order(Order::Interrupt);
    }
    fn close(&self) {
        self.order(Order::Close);
    }
    fn closed(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    fn host(&self) -> Option<&str> {
        Some(&self.id)
    }
    fn grant(&self, grant: Grant) {
        self.order(Order::Grant(grant));
    }
}

/// 끊길 때까지 지시를 보내고 소식을 받는다.
fn talk(
    mut stream: UnixStream,
    reader: BufReader<UnixStream>,
    orders: mpsc::Receiver<Order>,
    done: Arc<AtomicBool>,
    sink: impl Fn(Update),
) {
    thread::spawn(move || {
        for order in orders {
            let Ok(line) = serde_json::to_string(&order) else {
                continue;
            };
            if writeln!(stream, "{line}").is_err() {
                break;
            }
        }
    });
    let mut exited = false;
    for line in reader.lines().map_while(|l| l.ok()) {
        if let Ok(update) = serde_json::from_str::<Update>(&line) {
            exited |= matches!(update, Update::Exited(_));
            sink(update);
        }
    }
    done.store(true, Ordering::Release);
    if !exited {
        sink(Update::Exited(Some("세션을 붙들던 프로세스가 끝남".into())));
    }
}

struct Hub {
    record: Record,
    base: Record,
    missed: Vec<Update>,
    client: Option<(u32, UnixStream)>,
    /// 앱이 떨어졌거나 마지막으로 무슨 일이 있었던 때
    since: Instant,
    /// CLI가 끝남
    over: bool,
    /// 사람이 끝내라고 함. 남길 것이 없다.
    dismissed: bool,
    /// 쉬는 세션을 치우는 중. 그 끝은 알릴 일이 아니다.
    retired: bool,
}

impl Hub {
    fn leave(&mut self) {
        self.client = None;
        self.base = self.record.clone();
        self.missed.clear();
        self.since = Instant::now();
    }

    fn deliver(&mut self, update: Update) {
        let sent = match &mut self.client {
            Some((_, stream)) => {
                serde_json::to_string(&update).is_ok_and(|line| writeln!(stream, "{line}").is_ok())
            }
            None => false,
        };
        if !sent {
            if self.client.is_some() {
                self.leave();
            }
            match (self.missed.last_mut(), &update) {
                (Some(Update::TextPart(text)), Update::TextPart(more)) => text.push_str(more),
                _ => self.missed.push(update.clone()),
            }
            self.since = Instant::now();
        }
        self.over |= matches!(update, Update::Exited(_));
        self.record.apply(update);
    }
}

fn lock(hub: &Mutex<Hub>) -> MutexGuard<'_, Hub> {
    hub.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `jihwi host`의 본체. 세션이 끝날 때까지 돌아오지 않는다.
pub fn serve(folder: &Path, id: &str) -> Result<()> {
    let keep = std::env::var("JIHWI_HOST_KEEP_MS").ok();
    let keep = keep.and_then(|ms| ms.parse().ok());
    let keep = keep.map_or(KEEP, Duration::from_millis);
    let file = |kind: &str| folder.join(format!("{id}.{kind}"));
    let spec: Spec = read(&file("json")).context("시작할 내용을 읽을 수 없음")?;
    let listener = UnixListener::bind(file("sock"))?;
    let record = Record::new(spec.clone(), String::new());
    let hub = Arc::new(Mutex::new(Hub {
        base: record.clone(),
        record,
        missed: Vec::new(),
        client: None,
        since: Instant::now(),
        over: false,
        dismissed: false,
        retired: false,
    }));
    let session: Arc<OnceLock<Session>> = Arc::default();
    let (heard, answering) = (hub.clone(), session.clone());
    let started = Session::start(&spec, move |update| hear(&heard, &answering, update));
    match started {
        Ok(started) => drop(session.set(started)),
        Err(e) => {
            let mut hub = lock(&hub);
            hub.deliver(Update::Broken(format!("{e:#}")));
            hub.over = true;
        }
    }
    let (joining, ordered) = (hub.clone(), session.clone());
    thread::spawn(move || {
        for (number, stream) in (0..).zip(listener.incoming().flatten()) {
            welcome(&joining, &ordered, number, stream);
        }
    });
    loop {
        thread::sleep(Duration::from_millis(200));
        let mut now = lock(&hub);
        let alone = now.client.is_none() && now.since.elapsed() > keep;
        if now.over {
            // 막 띄운 앱은 아직 붙지 못했을 수 있다.
            let heard = now.client.is_some() || now.dismissed;
            if !heard && now.missed.is_empty() || heard || now.since.elapsed() > START_LIMIT {
                if !heard {
                    save(&file("end"), &now)?;
                }
                break;
            }
        } else if alone && now.record.state == State::Idle && now.record.asks.is_empty() {
            now.retired = true;
            save(&file("end"), &now)?;
            break;
        }
    }
    fs::remove_file(file("sock")).ok();
    fs::remove_file(file("json")).ok();
    if let Some(session) = session.get() {
        session.close();
    }
    living::end_all();
    Ok(())
}

fn save(path: &Path, hub: &Hub) -> Result<()> {
    let back = Back {
        version: VERSION,
        base: hub.base.clone(),
        missed: hub.missed.clone(),
    };
    write(path, &back)
}

fn hear(hub: &Mutex<Hub>, session: &OnceLock<Session>, update: Update) {
    let mut now = lock(hub);
    if now.retired {
        return;
    }
    let spec = &now.record.spec;
    let own = match &update {
        // 앱이 있으면 앱이 정한다.
        Update::Ask(ask) if now.client.is_none() && !spec.read_only => ask
            .harmless(spec.grant.auto(), &spec.cwd)
            .then(|| (ask.id.clone(), ask.title.clone())),
        _ => None,
    };
    let own = own.zip(session.get());
    let Some(((id, title), session)) = own else {
        now.deliver(update);
        return;
    };
    let note = format!("고른 권한 안이라 앱이 허용함: {title}");
    now.deliver(Update::Tool(note));
    drop(now);
    session.answer(&id, true);
}

/// 새로 붙은 앱에 지금까지의 일을 넘기고 지시를 받는다. 앞서 붙은 앱이 있으면 자리를 넘긴다.
fn welcome(
    hub: &Arc<Mutex<Hub>>,
    session: &Arc<OnceLock<Session>>,
    number: u32,
    stream: UnixStream,
) {
    let Ok(reader) = stream.try_clone() else {
        return;
    };
    {
        let mut now = lock(hub);
        if now.retired {
            return;
        }
        if now.client.is_some() {
            now.leave();
        }
        let back = Back {
            version: VERSION,
            base: now.base.clone(),
            missed: now.missed.clone(),
        };
        let mut stream = stream;
        let sent = serde_json::to_string(&back).is_ok_and(|l| writeln!(stream, "{l}").is_ok());
        if !sent {
            return;
        }
        now.missed.clear();
        now.client = Some((number, stream));
    }
    let (hub, session) = (hub.clone(), session.clone());
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(|l| l.ok()) {
            let (Ok(order), Some(session)) = (serde_json::from_str(&line), session.get()) else {
                continue;
            };
            match order {
                Order::Send(text) => {
                    lock(&hub).record.said(&text);
                    session.send(&text);
                }
                Order::Answer { id, allow } => {
                    lock(&hub).record.apply(Update::Settled(id.clone()));
                    session.answer(&id, allow);
                }
                Order::Reply { id, answers } => {
                    lock(&hub).record.replied(&id, &answers);
                    session.reply(&id, &answers);
                }
                Order::Interrupt => session.interrupt(),
                Order::Grant(grant) => lock(&hub).record.spec.grant = grant,
                Order::Close => {
                    lock(&hub).dismissed = true;
                    session.close();
                }
            }
        }
        let mut now = lock(&hub);
        if now.client.as_ref().is_some_and(|(n, _)| *n == number) {
            now.leave();
        }
    });
}

/// 프로세스 없이 화면에만 있는 세션. 메시지를 보내면 앱이 새 프로세스로 잇는다.
pub struct Asleep;

impl Agent for Asleep {
    fn send(&self, _: &str) {}
    fn answer(&self, _: &str, _: bool) {}
    fn reply(&self, _: &str, _: &[Vec<String>]) {}
    fn interrupt(&self) {}
    fn close(&self) {}
    fn closed(&self) -> bool {
        true
    }
}

/// 다시 붙은 세션의 상태를 앱이 마지막으로 알던 데서 시작하게 맞춘다. 뒤이어 `Update`를 차례로 적용한다.
pub fn rewind(back: Back, kept: &Kept) -> (Record, Vec<Update>) {
    let Back {
        mut base, missed, ..
    } = back;
    let mut updates: Vec<Update> = base.asks.drain(..).map(Update::Ask).collect();
    // 끄는 순간에 온 끝은 앱이 보지 못했을 수 있다.
    let ended = match base.state {
        State::Idle => Some(Update::Idle),
        State::Failed => Some(Update::Exited(None)),
        _ => None,
    };
    if kept.working
        && let Some(ended) = ended
    {
        base.state = State::Working;
        updates.push(ended);
    }
    updates.extend(missed);
    if base.address.is_empty() {
        base.address = kept.address.clone();
    }
    if !matches!(base.lines.first(), Some(Line::You(_))) && base.lines.is_empty() {
        base.lines.push(Line::You(kept.spec.prompt.clone()));
    }
    (base, updates)
}
