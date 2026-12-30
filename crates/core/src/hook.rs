//! 웹훅을 받는 작은 서버. 이 컴퓨터 안에서만 들을 수 있고, 밖에서 받으려면 사람이 터널을 연다.
//!
//! 보낸 쪽을 확인한 요청만 앱에 넘기고 바로 답한다. Sentry는 1초 안에 답을 받지 못하면 실패로 본다.

use std::{
    collections::HashMap,
    fmt::Write as _,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, PoisonError, RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::workflow::Filter;

/// 밖에서 연결할 주소가 바뀌지 않게 정해 둔다.
pub const PORT: u16 = 47831;
const HEAD_LIMIT: u64 = 16 * 1024;
const BODY_LIMIT: usize = 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(5);
const TOGETHER: usize = 16;

/// 보낸 쪽을 확인하는 방법
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    /// `Authorization: Bearer <토큰>`이나 `X-Jihwi-Token`
    #[default]
    Token,
    /// 받은 본문의 HMAC-SHA256
    Sentry,
    Github,
}

impl Auth {
    pub fn label(self) -> &'static str {
        match self {
            Self::Token => "토큰",
            Self::Sentry => "Sentry 서명",
            Self::Github => "GitHub 서명",
        }
    }

    fn event(self) -> &'static str {
        match self {
            Self::Token => "x-event",
            Self::Sentry => "sentry-hook-resource",
            Self::Github => "x-github-event",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Hook {
    pub auth: Auth,
    pub secret: String,
}

/// 확인을 마친 요청
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub workflow: String,
    /// 같은 요청을 두 번 받아도 한 번만 시작하게 하는 값. 없으면 구별할 수 없다.
    pub id: Option<String>,
    pub event: String,
    pub body: Value,
}

pub type Hooks = Arc<RwLock<HashMap<String, Hook>>>;

/// 놓으면 듣기를 그친다.
pub struct Server {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl Server {
    /// `port`가 0이면 비어 있는 곳을 쓴다.
    pub fn start(
        port: u16,
        hooks: Hooks,
        send: impl Fn(Delivery) -> bool + Send + Sync + 'static,
    ) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .with_context(|| format!("웹훅을 받을 {port}번 포트를 열 수 없음"))?;
        let address = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, send) = (stop.clone(), Arc::new(send));
        thread::spawn(move || {
            let busy = Arc::new(AtomicUsize::new(0));
            for stream in listener.incoming() {
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                let Ok(stream) = stream else {
                    // 파일을 너무 많이 열었을 때 쉬지 않고 되풀이하지 않는다.
                    thread::sleep(Duration::from_millis(100));
                    continue;
                };
                if busy.fetch_add(1, Ordering::AcqRel) >= TOGETHER {
                    busy.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let (hooks, send, busy) = (hooks.clone(), send.clone(), busy.clone());
                thread::spawn(move || {
                    serve(stream, &hooks, &*send).ok();
                    busy.fetch_sub(1, Ordering::AcqRel);
                });
            }
        });
        Ok(Self { address, stop })
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // 기다리던 스레드를 깨워 끝내게 한다.
        TcpStream::connect_timeout(&self.address, Duration::from_millis(200)).ok();
    }
}

/// 조금씩 보내며 자리를 붙잡지 못하게 전체 시간을 센다.
struct Timed {
    stream: TcpStream,
    until: Instant,
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buffer)
    }
}

fn serve(
    stream: TcpStream,
    hooks: &RwLock<HashMap<String, Hook>>,
    send: &dyn Fn(Delivery) -> bool,
) -> Result<()> {
    let mut out = stream.try_clone()?;
    out.set_write_timeout(Some(TIME_LIMIT))?;
    let mut reader = BufReader::new(Timed {
        stream,
        until: Instant::now() + TIME_LIMIT,
    });
    let (code, reason) = answer(&mut reader, &mut out, hooks, send);
    write!(
        out,
        "HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    Ok(())
}

type Reply = (u16, &'static str);
const BAD: Reply = (400, "Bad Request");

fn answer(
    reader: &mut impl BufRead,
    out: &mut impl Write,
    hooks: &RwLock<HashMap<String, Hook>>,
    send: &dyn Fn(Delivery) -> bool,
) -> Reply {
    let Some((method, path, headers)) = head(reader) else {
        return BAD;
    };
    if method != "POST" {
        return (405, "Method Not Allowed");
    }
    let path = path.split('?').next().unwrap_or_default();
    let id = path.strip_prefix("/hook/").unwrap_or_default();
    let hook = hooks.read().unwrap_or_else(PoisonError::into_inner);
    let hook = hook.get(id).cloned();
    if headers
        .get("expect")
        .is_some_and(|e| e.eq_ignore_ascii_case("100-continue"))
    {
        out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok();
    }
    let body = match body(reader, &headers) {
        Ok(body) => body,
        Err(reply) => return reply,
    };
    // 어떤 이름이 있는지 알려주지 않도록 없는 주소와 틀린 비밀값에 같은 답을 한다.
    let Some(hook) = hook.filter(|h| verified(h, &headers, &body)) else {
        return (401, "Unauthorized");
    };
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return BAD;
    };
    let event = headers.get(hook.auth.event()).cloned().unwrap_or_default();
    if hook.auth == Auth::Github && event == "ping" {
        return (200, "OK");
    }
    let id_of = |name: &str| headers.get(name).cloned();
    let delivery = Delivery {
        workflow: id.to_owned(),
        // 서명은 본문만 지키므로 헤더의 번호를 바꿔 다시 보낸 것도 본문으로 알아본다.
        id: match hook.auth {
            Auth::Token => id_of("idempotency-key").or_else(|| id_of("request-id")),
            Auth::Sentry | Auth::Github => Some(hex(&Sha256::digest(&body))),
        },
        event,
        body: value,
    };
    if send(delivery) {
        (202, "Accepted")
    } else {
        (503, "Service Unavailable")
    }
}

type Headers = HashMap<String, String>;

fn head(reader: &mut impl BufRead) -> Option<(String, String, Headers)> {
    let mut limited = reader.take(HEAD_LIMIT);
    let mut line = || {
        let mut line = String::new();
        limited.read_line(&mut line).ok()?;
        line.ends_with('\n').then(|| line.trim_end().to_owned())
    };
    let first = line()?;
    let mut words = first.split(' ');
    let (method, path) = (words.next()?.to_owned(), words.next()?.to_owned());
    let mut headers = Headers::new();
    loop {
        let line = line()?;
        if line.is_empty() {
            return Some((method, path, headers));
        }
        let (name, value) = line.split_once(':')?;
        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
}

fn body(reader: &mut impl BufRead, headers: &Headers) -> Result<Vec<u8>, Reply> {
    const LARGE: Reply = (413, "Content Too Large");
    let mut body = Vec::new();
    // 터널에 따라 길이 대신 조각으로 보낸다.
    if headers
        .get("transfer-encoding")
        .is_some_and(|t| t.eq_ignore_ascii_case("chunked"))
    {
        loop {
            let mut size = String::new();
            reader
                .by_ref()
                .take(64)
                .read_line(&mut size)
                .map_err(|_| BAD)?;
            let size = size.trim().split(';').next().unwrap_or_default();
            let size = usize::from_str_radix(size, 16).map_err(|_| BAD)?;
            if size == 0 {
                return Ok(body);
            }
            if size > BODY_LIMIT - body.len() {
                return Err(LARGE);
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..]).map_err(|_| BAD)?;
            let mut end = [0; 2];
            reader.read_exact(&mut end).map_err(|_| BAD)?;
            if end != *b"\r\n" {
                return Err(BAD);
            }
        }
    }
    let length = headers
        .get("content-length")
        .ok_or((411, "Length Required"))?;
    let length: usize = length.parse().map_err(|_| BAD)?;
    if length > BODY_LIMIT {
        return Err(LARGE);
    }
    body.resize(length, 0);
    reader.read_exact(&mut body).map_err(|_| BAD)?;
    Ok(body)
}

/// 비밀값이 없으면 아무것도 받지 않는다.
fn verified(hook: &Hook, headers: &Headers, body: &[u8]) -> bool {
    if hook.secret.is_empty() {
        return false;
    }
    let header = |name: &str| headers.get(name).map(String::as_str).unwrap_or_default();
    match hook.auth {
        Auth::Token => {
            let bearer = header("authorization").strip_prefix("Bearer ");
            let given = bearer.unwrap_or(header("x-jihwi-token"));
            // 걸린 시간으로 앞 글자를 맞혀 가지 못하게 해시끼리 견준다.
            signed(b"token", given.as_bytes())
                .verify_slice(
                    &signed(b"token", hook.secret.as_bytes())
                        .finalize()
                        .into_bytes(),
                )
                .is_ok()
        }
        Auth::Sentry => signature(hook, header("sentry-hook-signature"), body),
        Auth::Github => header("x-hub-signature-256")
            .strip_prefix("sha256=")
            .is_some_and(|given| signature(hook, given, body)),
    }
}

fn signed(key: &[u8], message: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC은 어떤 길이의 키도 받는다");
    mac.update(message);
    mac
}

fn signature(hook: &Hook, given: &str, body: &[u8]) -> bool {
    let Some(given) = unhex(given) else {
        return false;
    };
    signed(hook.secret.as_bytes(), body)
        .verify_slice(&given)
        .is_ok()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, b| {
        write!(text, "{b:02x}").ok();
        text
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// 짐작할 수 없는 새 토큰
pub fn new_token() -> Result<String> {
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(hex(&bytes))
}

/// `data.event.issue_id`나 `items.0.name`이 가리키는 값
pub fn pick<'a>(body: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(body, |value, name| match value {
        Value::Array(items) => items.get(name.parse::<usize>().ok()?),
        value => value.get(name),
    })
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    }
}

pub fn passes(only: &[Filter], delivery: &Delivery) -> bool {
    only.iter().all(|filter| {
        let value = if filter.path == "@event" {
            Some(delivery.event.clone())
        } else {
            pick(&delivery.body, &filter.path).map(plain)
        };
        value.is_some_and(|v| filter.is.contains(&v))
    })
}

/// 같은 일을 묶는 값. 자리를 정했는데 값이 없으면 없음
pub fn group(key: &str, delivery: &Delivery) -> Option<String> {
    let value = pick(&delivery.body, key)?;
    Some(plain(value)).filter(|v| !v.is_empty() && v != "null")
}

/// 세션이 읽을 글. 에러 알림이면 필요한 것만 뽑고, 아니면 본문 그대로
pub fn digest(delivery: &Delivery) -> String {
    let data = &delivery.body["data"];
    let found = ["event", "error", "issue"].iter().map(|k| &data[*k]);
    let Some(event) = found.into_iter().find(|e| e.is_object()) else {
        return serde_json::to_string_pretty(&delivery.body).unwrap_or_default();
    };
    let mut text = String::new();
    let mut add = |name: &str, value: &Value| {
        let value = plain(value);
        if !value.is_empty() && value != "null" {
            writeln!(text, "{name}: {value}").ok();
        }
    };
    add("규칙", &data["triggered_rule"]);
    for (name, key) in [
        ("제목", "title"),
        ("메시지", "message"),
        ("위치", "culprit"),
        ("수준", "level"),
        ("환경", "environment"),
        ("릴리스", "release"),
        ("이슈", "issue_id"),
        ("주소", "web_url"),
    ] {
        add(name, &event[key]);
    }
    for exception in event["exception"]["values"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let (kind, value) = (plain(&exception["type"]), plain(&exception["value"]));
        writeln!(text, "\n예외 {kind}: {value}").ok();
        let frames = exception["stacktrace"]["frames"].as_array();
        // 가장 안쪽 호출이 끝에 있다.
        for frame in frames.into_iter().flatten().rev().take(12) {
            writeln!(
                text,
                "  {}:{} {}",
                plain(&frame["filename"]),
                plain(&frame["lineno"]),
                plain(&frame["function"]),
            )
            .ok();
        }
    }
    text
}
