//! 설치된 CLI가 워크플로우를 고칠 수 있게 MCP 서버와 스킬을 연결하고 해제한다. 설정 파일을 직접 고치지
//! 않고 각 CLI의 명령을 쓴다.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, Result};

use crate::{
    provider::command::{run, run_lenient},
    session::Provider,
    workflow::editing_skill,
};

const NAME: &str = "jihwi";
/// Claude Code와 Codex가 사용자의 스킬을 읽는 곳
const SKILLS: [&str; 2] = [".claude/skills", ".agents/skills"];

fn cli(provider: Provider, args: &[&str]) -> Command {
    let mut command = Command::new(provider.name());
    command.args(args);
    command
}

pub fn skill_files(home: &Path) -> Vec<PathBuf> {
    let files = SKILLS.map(|s| home.join(s).join("jihwi-workflows/SKILL.md"));
    files.into()
}

/// 설치된 CLI와 이미 연결했는지
pub fn status() -> Vec<(Provider, bool)> {
    let look = |provider| {
        run(&mut cli(provider, &["--version"])).ok()?;
        let on = match provider {
            Provider::Agy => run_lenient(&mut cli(provider, &["mcp", "list"]))
                .is_ok_and(|text| text.split_whitespace().any(|w| w.trim_matches(':') == NAME)),
            _ => run(&mut cli(provider, &["mcp", "get", NAME])).is_ok(),
        };
        Some((provider, on))
    };
    std::thread::scope(|scope| {
        let looks = Provider::ALL.map(|p| scope.spawn(move || look(p)));
        let found = looks.into_iter().filter_map(|l| l.join().ok().flatten());
        found.collect()
    })
}

/// 연결할 때 실행할 명령. 화면에 그대로 보여 준다.
pub fn words(provider: Provider, program: &str) -> Vec<String> {
    let args: &[&str] = match provider {
        Provider::Claude => &["mcp", "add", "--scope", "user", NAME, "--", program, "mcp"],
        Provider::Codex => &["mcp", "add", NAME, "--", program, "mcp"],
        Provider::Agy => &["mcp", "add", NAME, program, "mcp"],
    };
    args.iter().map(|a| (*a).to_owned()).collect()
}

pub fn connect(providers: &[Provider], program: &str, home: &Path) -> Result<()> {
    for file in skill_files(home) {
        std::fs::create_dir_all(file.parent().context("스킬 폴더가 없음")?)?;
        std::fs::write(&file, editing_skill())?;
    }
    for provider in providers {
        let mut command = Command::new(provider.name());
        run(command.args(words(*provider, program)))
            .with_context(|| format!("{}에 연결하지 못함", provider.name()))?;
    }
    Ok(())
}

pub fn disconnect(providers: &[Provider], home: &Path) -> Result<()> {
    for file in skill_files(home).into_iter().filter(|f| f.exists()) {
        std::fs::remove_file(&file)?;
        // 사용자가 넣은 파일이 있으면 폴더는 남는다.
        file.parent().map(std::fs::remove_dir);
    }
    for provider in providers {
        run(&mut cli(*provider, &["mcp", "remove", NAME]))
            .with_context(|| format!("{}의 연결을 끊지 못함", provider.name()))?;
    }
    Ok(())
}
