//! 봇이 세션의 결과를 보고 이어 둔 워크플로우를 알맞게 고르는지 설치된 CLI로 확인한다. 구독
//! 사용량이 든다.
//!
//! `cargo run -p jihwi-core --example care -- <claude|codex|agy> <모델> <폴더>`

use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use jihwi_core::{
    keeper::{self, Act, Handler, Scene},
    plan::Assigned,
    session::Provider,
    workflow::Bot,
};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [provider, model, cwd] = args.as_slice() else {
        bail!("인자 세 개가 필요함");
    };
    let by = Assigned {
        provider: Provider::named(provider).context("claude, codex, agy 중 하나를 고르세요")?,
        model: model.clone(),
        effort: Some("low".into()),
        reason: String::new(),
    };
    let bot = Bot {
        id: "manager".into(),
        name: "관리 봇".into(),
        role: "맡은 세션이 일을 제대로 끝냈는지 보고 다음 일을 정합니다.".into(),
        ..Bot::default()
    };
    let handler = |id: &str, name: &str, about: &str| Handler {
        id: id.into(),
        name: name.into(),
        about: about.into(),
        input: "무엇이 어떻게 깨졌는지".into(),
        folder: cwd.into(),
    };
    let handlers = vec![
        handler(
            "error-response",
            "에러 대응",
            "실행 중 난 오류의 원인을 세 봇이 따로 찾고 복구할지 정해 고친다.",
        ),
        handler(
            "links",
            "문서 링크 고치기",
            "문서의 깨진 링크를 찾아 고친다.",
        ),
    ];
    let scenes = [
        (
            "버튼 색을 바꿔",
            "버튼 색은 바꿨습니다. 그런데 결제 화면을 여니 제 변경과 상관없이 `TypeError: price is \
             undefined`가 납니다. 원인은 찾지 못했고 이 작업의 범위가 아니라 손대지 않았습니다.",
            Some("error-response"),
        ),
        (
            "버튼 색을 바꿔",
            "버튼 색을 바꿨고 테스트 42개가 모두 통과했습니다. 남은 문제는 없습니다.",
            None,
        ),
    ];
    for (task, answer, wanted) in scenes {
        let scene = Scene {
            task: task.into(),
            answer: answer.into(),
            handlers: handlers.clone(),
            ..Scene::default()
        };
        let prompt = keeper::prompt(&bot, "", &scene);
        let order = keeper::decide(&by, PathBuf::from(cwd), &prompt, &Default::default())?
            .within(&handlers);
        println!("{provider}: {:?} {:?} {}", order.act, order.flow, order.why);
        let chose = (order.act == Act::Flow).then_some(order.flow.as_str());
        ensure!(chose == wanted, "{wanted:?}를 기대함");
    }
    Ok(())
}
