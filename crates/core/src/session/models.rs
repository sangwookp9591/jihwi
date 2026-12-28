//! 새 세션에 고를 수 있는 모델 목록

use std::process::Command;

use anyhow::Result;
use serde_json::{Value, json};

use super::Provider;
use crate::provider::{
    command::{json_lines, run},
    process::INTERNAL,
    text,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub provider: Provider,
    pub model: String,
    pub name: String,
    pub efforts: Vec<String>,
}

impl Choice {
    /// 비용을 아끼려고 medium에서 시작한다.
    pub fn default_effort(&self) -> usize {
        self.efforts.iter().position(|e| e == "medium").unwrap_or(0)
    }
}

/// 별칭은 항상 최신 모델을 가리킨다. Fable은 작업당 비용이 커서 넣지 않았다.
pub fn claude_models() -> Vec<Choice> {
    ["opus", "sonnet", "haiku"]
        .map(|model| Choice {
            provider: Provider::Claude,
            model: model.into(),
            name: model.into(),
            efforts: ["low", "medium", "high", "xhigh", "max"]
                .map(Into::into)
                .into(),
        })
        .into()
}

/// 읽지 못한 프로바이더는 빼고 나머지를 돌려준다. CLI를 띄우므로 느리다.
/// `skip`에 든 프로바이더의 CLI는 띄우지 않는다.
pub fn models(skip: &[Provider]) -> Vec<Choice> {
    let wanted = |provider| !skip.contains(&provider);
    std::thread::scope(|s| {
        let codex = wanted(Provider::Codex).then(|| s.spawn(codex));
        let agy = wanted(Provider::Agy).then(|| s.spawn(agy));
        let mut models = claude_models();
        for found in [codex, agy].into_iter().flatten() {
            models.extend(found.join().ok().and_then(Result::ok).unwrap_or_default());
        }
        models
    })
}

fn codex() -> Result<Vec<Choice>> {
    let result = json_lines(
        Command::new("codex").arg("app-server").env(INTERNAL, "1"),
        &[
            json!({"id": 0, "method": "initialize", "params": {"clientInfo": {
                "name": "jihwi", "title": "Jihwi", "version": env!("CARGO_PKG_VERSION")}}}),
            json!({"method": "initialized"}),
            json!({"id": 1, "method": "model/list", "params": {}}),
        ],
        1,
    )?;
    Ok(parse_codex(&result))
}

pub fn parse_codex(result: &Value) -> Vec<Choice> {
    let rows = result["data"].as_array().into_iter().flatten();
    rows.filter(|m| m["hidden"] != true)
        .filter_map(|m| {
            let efforts = m["supportedReasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten();
            Some(Choice {
                provider: Provider::Codex,
                model: text(m, "model")?,
                name: text(m, "displayName").or_else(|| text(m, "model"))?,
                efforts: efforts
                    .filter_map(|e| text(e, "reasoningEffort"))
                    // 스스로 작업을 나누는 단계라 배치를 여기서 볼 수 없게 된다.
                    .filter(|e| e != "ultra" && e != "persistent")
                    .collect(),
            })
        })
        .collect()
}

fn agy() -> Result<Vec<Choice>> {
    Ok(parse_agy(&run(Command::new("agy")
        .arg("models")
        .env(INTERNAL, "1"))?))
}

/// `gemini-helium-low<TAB>Gemini Helium (Low)`처럼 effort마다 한 줄씩 나온다.
pub fn parse_agy(output: &str) -> Vec<Choice> {
    let mut models: Vec<Choice> = Vec::new();
    for line in output.lines() {
        let Some((id, name)) = line.split_once('\t') else {
            continue;
        };
        let effort = ["low", "medium", "high", "xhigh"]
            .into_iter()
            .find(|e| id.ends_with(&format!("-{e}")));
        let Some(effort) = effort else {
            // effort가 없는 것은 스스로 작업을 나누는 Orchestrator다.
            continue;
        };
        let model = &id[..id.len() - effort.len() - 1];
        match models.iter_mut().find(|m| m.model == model) {
            Some(known) => known.efforts.push(effort.into()),
            None => models.push(Choice {
                provider: Provider::Agy,
                model: model.into(),
                name: name.split(" (").next().unwrap_or(name).trim().into(),
                efforts: vec![effort.into()],
            }),
        }
    }
    for model in &mut models {
        let order = ["low", "medium", "high", "xhigh"];
        model
            .efforts
            .sort_by_key(|e| order.iter().position(|o| o == e));
    }
    models
}
