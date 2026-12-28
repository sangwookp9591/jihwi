use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LinkKind {
    Spawned,
    Messaged,
    /// 아직 답을 받지 못한 질문
    Asks,
    Coordinates,
    /// Jihwi에서 사람이 만든 연결. 한쪽의 결과를 다른 쪽에 넘긴다.
    Relays,
}

/// 화면의 실선(Confirmed)과 점선(Inferred)을 결정한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Certainty {
    Confirmed,
    Inferred,
}

/// 수집기가 관측한 사실 하나. 주소는 `claude:<id>`, `run:<id>`, `dispatch:<id>` 같은 문자열이다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Fact {
    Node {
        address: String,
        agent: String,
        label: String,
        state: String,
        cwd: Option<String>,
        pid: Option<u32>,
        model: Option<String>,
    },
    /// `address`는 `target`의 다른 이름이다.
    Alias { address: String, target: String },
    Link {
        /// 원본 기록의 ID. 같은 두 노드 사이의 여러 메시지를 구분한다.
        id: String,
        from: String,
        to: String,
        kind: LinkKind,
        certainty: Certainty,
        evidence: String,
        at: Option<String>,
    },
}

impl Fact {
    pub fn key(&self) -> String {
        match self {
            Fact::Node { address, .. } => format!("node/{address}"),
            Fact::Alias { address, .. } => format!("alias/{address}"),
            Fact::Link { id, .. } => format!("link/{id}"),
        }
    }
}

/// 수집기 하나의 결과. 실패한 수집기의 세션을 "종료됨"으로 오판하지 않도록 오류를 보존한다.
pub struct Batch {
    pub source: String,
    pub facts: anyhow::Result<Vec<Fact>>,
}

/// 기록에 적힌 시각이 지금부터 몇 초 전인지
pub fn age_seconds(at: &str) -> Option<i64> {
    let at: jiff::Timestamp = at.parse().ok()?;
    Some(jiff::Timestamp::now().as_second() - at.as_second())
}

pub fn ago(at: &str) -> Option<String> {
    age_seconds(at).map(age_text)
}

/// 1970년부터 센 초로 적힌 시각
pub fn ago_at(second: i64) -> String {
    age_text(jiff::Timestamp::now().as_second() - second)
}

fn age_text(age: i64) -> String {
    match age {
        ..60 => "방금".into(),
        60..3600 => format!("{}분 전", age / 60),
        3600..86400 => format!("{}시간 전", age / 3600),
        _ => format!("{}일 전", age / 86400),
    }
}
