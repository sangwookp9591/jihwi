//! GitHub의 이슈를 읽고 PR을 만든다. 로그인된 공식 `gh`를 실행하고 로그인 정보는 읽지 않는다.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::provider::command::run_said;

/// 한 번에 읽는 이슈의 수
const MOST: usize = 50;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub url: String,
}

/// 읽은 이슈 하나. 글은 밖에서 온 것이라 지시로 쓰지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub issue: Issue,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Gh(pub PathBuf);

impl Default for Gh {
    fn default() -> Self {
        Self("gh".into())
    }
}

/// 원격 주소가 가리키는 저장소. 예: `owner/name`. GitHub Enterprise면 앞에 주소가 붙는다.
pub fn slug(url: &str) -> Option<String> {
    let rest = url.trim().trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (host, path) = match rest.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        None => rest.split_once(':')?,
    };
    let host = host.rsplit('@').next()?.split(':').next()?;
    let fits = |part: &str| {
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        !part.is_empty() && !part.starts_with('-') && part.chars().all(plain)
    };
    let (owner, name) = path.split_once('/')?;
    (host.contains('.') && fits(host) && fits(owner) && fits(name)).then(|| match host {
        "github.com" | "ssh.github.com" => format!("{owner}/{name}"),
        _ => format!("{host}/{owner}/{name}"),
    })
}

/// 라벨은 저장소에 권한이 있는 사람만 붙이므로, 어느 이슈를 맡길지 정하는 허락이 된다.
pub fn check_label(label: &str) -> Result<()> {
    ensure!(!label.trim().is_empty(), "이슈에 붙일 라벨이 없음");
    // gh는 쉼표를 라벨 여러 개로 읽는다.
    ensure!(
        !label.contains([',', '\n']),
        "라벨에 쉼표와 줄바꿈은 쓸 수 없음"
    );
    Ok(())
}

impl Gh {
    fn run(&self, args: &[&str]) -> Result<String> {
        let mut command = Command::new(&self.0);
        command
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1");
        match run_said(&mut command) {
            Ok((true, out, _)) => Ok(out),
            Ok((false, _, said)) if said.contains("gh auth login") => {
                bail!("gh에 로그인하지 않음. 터미널에서 gh auth login을 실행하세요")
            }
            Ok((false, _, said)) => bail!("gh: {}", said.trim()),
            Err(e) => Err(e).context("GitHub CLI(gh)를 실행하지 못함. 설치했는지 확인하세요"),
        }
    }

    /// 라벨이 붙은 열린 이슈를 번호가 작은 것부터. 다 읽지 못했으면 둘째가 false
    pub fn issues(&self, slug: &str, label: &str) -> Result<(Vec<Found>, bool)> {
        #[derive(Deserialize)]
        struct Row {
            number: u64,
            title: String,
            url: String,
            #[serde(default)]
            body: String,
            author: Option<Author>,
        }
        #[derive(Deserialize)]
        struct Author {
            #[serde(default)]
            login: String,
        }
        check_label(label)?;
        let label = format!("--label={}", label.trim());
        let most = format!("--limit={MOST}");
        let repo = format!("--repo={slug}");
        let fields = "--json=number,title,url,body,author";
        let text = self.run(&[
            "issue",
            "list",
            &repo,
            "--state=open",
            &label,
            &most,
            fields,
        ])?;
        let rows: Vec<Row> = serde_json::from_str(&text).context("gh의 답을 읽지 못함")?;
        let whole = rows.len() < MOST;
        let mut found: Vec<Found> = rows
            .into_iter()
            .map(|row| {
                let author = row.author.map(|a| a.login).unwrap_or_default();
                let head = format!("GitHub 이슈 #{}: {}", row.number, row.title);
                Found {
                    text: format!(
                        "{head}\n작성자: {author}\n{}\n\n{}",
                        row.url,
                        row.body.trim()
                    ),
                    issue: Issue {
                        number: row.number,
                        title: row.title,
                        url: row.url,
                    },
                }
            })
            .collect();
        found.sort_by_key(|f| f.issue.number);
        Ok((found, whole))
    }

    /// 이미 올린 브랜치로 PR을 만들고 주소를 돌려준다. 같은 브랜치의 열린 PR이 있으면 그 주소다.
    pub fn pull(
        &self,
        slug: &str,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
    ) -> Result<String> {
        let repo = format!("--repo={slug}");
        let from = format!("--head={head}");
        // 올린 뒤 답을 받지 못했다가 다시 눌러도 둘을 만들지 않는다.
        let list = ["pr", "list", &repo, &from, "--state=open"];
        let open = self.run(&[&list[..], &["--json=url", "--jq=.[0].url // \"\""]].concat())?;
        if !open.trim().is_empty() {
            return Ok(open.trim().to_owned());
        }
        let onto = format!("--base={base}");
        let (title, body) = (format!("--title={title}"), format!("--body={body}"));
        let said = self.run(&["pr", "create", &repo, &from, &onto, &title, &body])?;
        let url = said.lines().rev().map(str::trim);
        let url = url.into_iter().find(|l| l.starts_with("https://"));
        Ok(url.context("PR의 주소를 읽지 못함")?.to_owned())
    }
}

/// `folder`의 `origin`이 가리키는 GitHub 저장소
pub fn repo_of(folder: &Path) -> Result<String> {
    let url = crate::worktree::origin_url(folder).context("연결된 원격 저장소(origin)가 없음")?;
    slug(&url).context("origin이 GitHub 저장소가 아님")
}
