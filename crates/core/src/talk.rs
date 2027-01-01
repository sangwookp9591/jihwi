//! 시킨 쪽과 하위 세션이 몇 번 명령하고 몇 번 보고했는지 센다.
//!
//! CLI가 남긴 하위 세션의 기록에서 센다. 위에서 온 지시 하나가 명령이고, 하위 세션이 한 차례를
//! 끝내며 남긴 답이나 위로 보낸 메시지 하나가 보고다. 파일은 늘어난 만큼만 이어 읽는다.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use serde_json::Value;

use crate::{
    model::{Batch, Fact, LinkKind},
    provider::text,
    session::Provider,
    transcript,
};

/// 세션마다 글까지 남겨 둘 최근 소통의 수. 횟수는 모두 센다.
const NOTES: usize = 20;
const NOTE: usize = 300;
/// 한 번에 읽을 양. 남은 것은 다음 주기에 이어 읽는다.
const CHUNK: u64 = 8 * 1024 * 1024;
const AT_ONCE: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// 명령이면 참, 보고면 거짓
    pub order: bool,
    pub at: Option<String>,
    /// 암호화됐거나 글이 없는 것은 비어 있다.
    pub text: String,
}

/// 하위 세션 하나와 그것을 시킨 쪽의 소통
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Talk {
    pub parent: String,
    /// 하위 세션이 끝나도 알아볼 이름
    pub name: Option<String>,
    pub orders: u32,
    pub reports: u32,
    pub last_at: Option<String>,
    /// 오래된 것부터
    pub notes: Vec<Note>,
    /// 기록이 길어 아직 다 세지 못했는지
    pub counting: bool,
}

impl Talk {
    pub fn push(&mut self, note: Note) {
        match note.order {
            true => self.orders += 1,
            false => self.reports += 1,
        }
        self.last_at = note.at.clone().or(self.last_at.take());
        self.notes.push(note);
        if self.notes.len() > NOTES {
            self.notes.remove(0);
        }
    }
}

/// 하위 세션의 주소로 찾는다.
pub type Talks = HashMap<String, Talk>;

#[derive(Debug, Default)]
struct Tape {
    path: Option<PathBuf>,
    read: u64,
    /// Claude는 답 하나를 여러 줄에 나눠 적는다.
    answer: Option<String>,
    /// Codex가 이 세션을 부르는 이름. `/root/검토` 꼴이다.
    seat: Option<String>,
    talk: Talk,
}

static TAPES: Mutex<Option<HashMap<String, Tape>>> = Mutex::new(None);

/// 살아 있는 세션이 부린 하위 세션과의 소통. 끝난 하위 세션도 든다.
pub fn talks(home: &Path, batches: &[Batch]) -> Talks {
    let mut tapes = TAPES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut previous = tapes.take().unwrap_or_default();
    let (mut next, mut found) = (HashMap::new(), Talks::new());
    let mut left = AT_ONCE;
    for batch in batches {
        let Ok(facts) = &batch.facts else { continue };
        let root = batch
            .source
            .strip_prefix("claude:")
            .map_or_else(|| home.join(".claude"), PathBuf::from);
        found.extend(messages(facts));
        let live: HashSet<&str> = facts
            .iter()
            .filter_map(|f| match f {
                Fact::Node { address, .. } => Some(address.as_str()),
                _ => None,
            })
            .collect();
        for fact in facts {
            let Fact::Link { from, to, kind, .. } = fact else {
                continue;
            };
            let Some((provider, id)) = child(to) else {
                continue;
            };
            if *kind != LinkKind::Spawned || !live.contains(from.as_str()) {
                continue;
            }
            let mut tape = previous.remove(to).unwrap_or_default();
            if tape.path.is_none() {
                tape.path = match to.starts_with("claude-sub:") {
                    true => transcript::locate_sub(&root, id),
                    false => transcript::locate(home, &root, provider, id),
                };
                tape.talk.name = tape.path.as_deref().and_then(given_name);
            }
            tape.talk.parent.clone_from(from);
            left -= tape.advance(provider, left.min(CHUNK));
            if tape.path.is_some() {
                found.insert(to.clone(), tape.talk.clone());
            }
            next.insert(to.clone(), tape);
        }
    }
    *tapes = Some(next);
    found
}

fn child(address: &str) -> Option<(Provider, &str)> {
    address
        .strip_prefix("claude-sub:")
        .map(|id| (Provider::Claude, id))
        .or_else(|| crate::control::session_id(address))
}

/// 하위 에이전트를 띄울 때 적은 이름
fn given_name(path: &Path) -> Option<String> {
    let meta = std::fs::read_to_string(path.with_extension("meta.json")).ok()?;
    let meta: Value = serde_json::from_str(&meta).ok()?;
    text(&meta, "description").or_else(|| text(&meta, "agentType"))
}

impl Tape {
    /// 새로 늘어난 줄을 읽고 읽은 양을 돌려준다.
    fn advance(&mut self, provider: Provider, most: u64) -> u64 {
        let Some(path) = &self.path else { return 0 };
        let size = std::fs::metadata(path).map_or(0, |m| m.len());
        if size < self.read {
            // 파일이 새로 쓰였으면 처음부터 센다.
            self.read = 0;
            self.answer = None;
            self.seat = None;
            self.talk = Talk {
                parent: std::mem::take(&mut self.talk.parent),
                name: self.talk.name.take(),
                ..Talk::default()
            };
        }
        let mut bytes = Vec::new();
        let opened = File::open(path).and_then(|mut file| {
            file.seek(SeekFrom::Start(self.read))?;
            file.take(most).read_to_end(&mut bytes)
        });
        if opened.is_err() {
            return 0;
        }
        // 쓰는 중인 마지막 줄은 다음에 읽는다.
        let whole = bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |at| at + 1);
        let whole = match whole {
            // 한 줄이 읽은 양보다 길면 그 줄은 건너뛴다. 그림이 든 줄이다.
            0 if bytes.len() as u64 == CHUNK => bytes.len(),
            whole => whole,
        };
        for line in bytes[..whole].split(|b| *b == b'\n') {
            if let Ok(record) = serde_json::from_slice(line) {
                self.hear(provider, &record);
            }
        }
        self.read += whole as u64;
        self.talk.counting = size > self.read && bytes.len() as u64 == most;
        bytes.len() as u64
    }

    fn hear(&mut self, provider: Provider, record: &Value) {
        if let Some(note) = match provider {
            Provider::Claude => claude(record, &mut self.answer),
            Provider::Codex => codex(record, &mut self.seat, &mut self.talk),
            Provider::Agy => agy(record, &self.talk.parent),
        } {
            self.talk.push(note);
        }
    }
}

/// 기록 전체에서 센다.
pub fn count(provider: Provider, parent: &str, records: &[Value]) -> Talk {
    let mut tape = Tape::default();
    tape.talk.parent = parent.to_owned();
    for record in records {
        tape.hear(provider, record);
    }
    tape.talk
}

fn note(order: bool, at: Option<String>, said: &str) -> Note {
    let (said, _) = crate::leak::redact(said.trim());
    let said = said.trim_end().to_owned();
    let text = match said.char_indices().nth(NOTE) {
        Some((cut, _)) => format!("{}…", &said[..cut]),
        None => said,
    };
    Note { order, at, text }
}

fn joined(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    let parts = content.as_array().into_iter().flatten();
    let parts: Vec<&str> = parts.filter_map(|p| p["text"].as_str()).collect();
    parts.join("\n")
}

fn claude(m: &Value, answer: &mut Option<String>) -> Option<Note> {
    let (message, at) = (&m["message"], text(m, "timestamp"));
    let said = joined(&message["content"]);
    match m["type"].as_str()? {
        "user" if m["isMeta"] != true && m["isCompactSummary"] != true => {
            // CLI가 끼워 넣은 알림과 도구의 결과는 명령이 아니다.
            let told = !said.trim().is_empty() && !said.starts_with("<system-reminder");
            told.then(|| note(true, at, &said))
        }
        "assistant" if message["stop_reason"] == "end_turn" => {
            let id = text(message, "id");
            if said.trim().is_empty() || (id.is_some() && *answer == id) {
                return None;
            }
            *answer = id;
            Some(note(false, at, &said))
        }
        _ => None,
    }
}

fn codex(m: &Value, seat: &mut Option<String>, talk: &mut Talk) -> Option<Note> {
    let (payload, at) = (&m["payload"], text(m, "timestamp"));
    // 뒤에 또 나오는 것은 갈라져 나온 위쪽 세션의 것이다.
    if m["type"] == "session_meta" && seat.is_none() {
        *seat = text(payload, "agent_path");
        talk.name = text(payload, "agent_nickname");
    }
    // 갈라져 나올 때 물려받은 위쪽의 대화는 이 세션이 들은 말이 아니다.
    if m["metadata"]["inherited_user_message"] == true {
        return None;
    }
    match payload["type"].as_str()? {
        // 답은 `task_complete`로 세므로 위에서 아래로 온 것만 본다.
        "agent_message" if m["type"] == "response_item" => {
            // 이 세션이 제 하위 세션에 보낸 말도 같은 꼴로 남는다.
            let mine = seat.is_some() && payload["recipient"].as_str() == seat.as_deref();
            mine.then(|| note(true, at, &joined(&payload["content"])))
        }
        "item_completed" if payload["item"]["type"] == "UserMessage" => {
            Some(note(true, at, &joined(&payload["item"]["content"])))
        }
        "task_complete" if talk.orders > 0 => {
            let said = text(payload, "last_agent_message").unwrap_or_default();
            Some(note(false, at, &said))
        }
        _ => None,
    }
}

fn agy(m: &Value, parent: &str) -> Option<Note> {
    let parent = parent.strip_prefix("agy:").unwrap_or(parent);
    let at = text(m, "created_at");
    let content = m["content"].as_str().unwrap_or_default();
    match m["type"].as_str()? {
        "SYSTEM_MESSAGE" if content.contains(&format!("sender={parent} ")) => {
            let said = content.split_once(" content=").map_or(content, |(_, s)| s);
            let said = said.split("</SYSTEM_MESSAGE>").next().unwrap_or(said);
            Some(note(true, at, said))
        }
        "PLANNER_RESPONSE" => {
            let calls = m["tool_calls"].as_array()?;
            let sent = calls.iter().find(|call| {
                let to = call["args"]["Recipient"].as_str().unwrap_or_default();
                call["name"] == "send_message" && to.trim_matches('"') == parent
            })?;
            let said = sent["args"]["Message"].as_str().unwrap_or_default();
            Some(note(false, at, said.trim_matches('"')))
        }
        _ => None,
    }
}

/// Orca의 작업자와 조정자가 주고받은 메시지
pub fn messages(facts: &[Fact]) -> Talks {
    let mut alias: HashMap<&str, &str> = HashMap::new();
    for fact in facts {
        if let Fact::Alias { address, target } = fact {
            alias.insert(address, target);
        }
    }
    // 터미널 안의 세션으로 한 번 더 이어지기도 한다.
    let real = |address: &str| {
        let mut at = address;
        for _ in 0..4 {
            match alias.get(at).copied() {
                Some(next) => at = next,
                None => break,
            }
        }
        at.to_owned()
    };
    let links = || {
        facts.iter().filter_map(|fact| match fact {
            Fact::Link {
                from, to, kind, at, ..
            } => Some((from.as_str(), to.as_str(), *kind, at)),
            _ => None,
        })
    };
    let mut heads: HashMap<&str, HashSet<String>> = HashMap::new();
    for (from, to, kind, _) in links() {
        if kind == LinkKind::Coordinates && to.starts_with("run:") {
            heads.entry(to).or_default().insert(real(from));
        }
    }
    let mut talks = Talks::new();
    let mut pairs: HashMap<(String, String), String> = HashMap::new();
    for (run, worker, kind, _) in links() {
        let Some(heads) = heads.get(run).filter(|_| kind == LinkKind::Spawned) else {
            continue;
        };
        for head in heads {
            let worker = real(worker);
            pairs.insert((head.clone(), worker.clone()), worker.clone());
            pairs.insert((run.to_owned(), worker.clone()), worker.clone());
            let talk = talks.entry(worker).or_default();
            talk.parent.clone_from(head);
        }
    }
    for (from, to, kind, at) in links() {
        if !matches!(kind, LinkKind::Messaged | LinkKind::Asks) {
            continue;
        }
        let (from, to) = (real(from), real(to));
        let down = pairs.get(&(from.clone(), to.clone())).map(|w| (w, true));
        let Some((worker, order)) = down.or_else(|| pairs.get(&(to, from)).map(|w| (w, false)))
        else {
            continue;
        };
        if let Some(talk) = talks.get_mut(worker) {
            talk.push(note(order, at.clone(), ""));
        }
    }
    talks.retain(|_, talk| talk.orders + talk.reports > 0);
    talks
}
