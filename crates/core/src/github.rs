//! GitHub의 이슈를 읽고 PR을 만든다. 로그인된 공식 `gh`를 실행하고 로그인 정보는 읽지 않는다.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    provider::command::run_said,
    pull::{Check, CheckState, Said, Seen, State},
};

/// 한 번에 읽는 이슈의 수
const MOST: usize = 50;
/// 세션에 주는 실패 기록의 글자 수
const LOG: usize = 6_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// 맡게 한 라벨
    pub label: String,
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
        let name = label.trim();
        let label = format!("--label={name}");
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
                        label: name.to_owned(),
                    },
                }
            })
            .collect();
        found.sort_by_key(|f| f.issue.number);
        Ok((found, whole))
    }

    /// 이슈가 아직 열려 있고 맡게 한 라벨도 붙어 있는지
    pub fn still_wanted(&self, slug: &str, issue: &Issue) -> Result<bool> {
        #[derive(Deserialize)]
        struct Row {
            state: String,
            labels: Vec<Label>,
        }
        #[derive(Deserialize)]
        struct Label {
            name: String,
        }
        let (number, repo) = (issue.number.to_string(), format!("--repo={slug}"));
        let text = self.run(&["issue", "view", &number, &repo, "--json=state,labels"])?;
        let row: Row = serde_json::from_str(&text).context("gh의 답을 읽지 못함")?;
        let same = |l: &Label| l.name.eq_ignore_ascii_case(&issue.label);
        Ok(row.state == "OPEN" && row.labels.iter().any(same))
    }

    fn api<T: serde::de::DeserializeOwned>(&self, slug: &str, path: &str) -> Result<T> {
        // GitHub Enterprise면 `host/owner/name`이다.
        let (host, name) = match slug.split('/').count() {
            3 => slug.split_once('/').unwrap_or_default(),
            _ => ("github.com", slug),
        };
        let (host, path) = (format!("--hostname={host}"), format!("repos/{name}/{path}"));
        let text = self.run(&["api", &host, &path])?;
        serde_json::from_str(&text).context("gh의 답을 읽지 못함")
    }

    /// PR의 지금 상태. 리뷰는 저장소에 권한이 있는 사람의 것만 읽는다.
    pub fn seen(&self, slug: &str, number: u64) -> Result<Seen> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Row {
            state: String,
            mergeable: String,
            head_ref_oid: String,
            #[serde(default)]
            status_check_rollup: Vec<Rolled>,
        }
        /// GitHub Actions의 검사와 밖의 검사가 한 목록에 섞여 온다.
        #[derive(Default, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        struct Rolled {
            name: String,
            context: String,
            status: String,
            conclusion: String,
            state: String,
            details_url: String,
        }
        let (at, repo) = (number.to_string(), format!("--repo={slug}"));
        let fields = "--json=state,mergeable,headRefOid,statusCheckRollup";
        let text = self.run(&["pr", "view", &at, &repo, fields])?;
        let row: Row = serde_json::from_str(&text).context("gh의 답을 읽지 못함")?;
        let state = match &row.state[..] {
            "MERGED" => State::Merged,
            "CLOSED" => State::Closed,
            _ => State::Open,
        };
        let checks = row.status_check_rollup.into_iter().map(|c| {
            let outside = c.name.is_empty();
            let said = match outside {
                true => &c.state,
                false if c.status != "COMPLETED" => &c.status,
                false => &c.conclusion,
            };
            Check {
                state: match &said[..] {
                    "SUCCESS" | "NEUTRAL" | "SKIPPED" => CheckState::Passed,
                    "FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE" | "CANCELLED"
                    | "ACTION_REQUIRED" | "STALE" => CheckState::Failed,
                    _ => CheckState::Running,
                },
                // 취소됐거나 사람의 허락을 기다리는 것은 코드로 고칠 수 없다.
                job: c
                    .details_url
                    .split_once("/job/")
                    .map(|(_, job)| job.chars().take_while(char::is_ascii_digit).collect())
                    .filter(|job: &String| !job.is_empty())
                    .filter(|_| matches!(&said[..], "FAILURE" | "TIMED_OUT")),
                name: if outside { c.context } else { c.name },
            }
        });
        let checks = checks.collect();
        let reviews = match state {
            State::Open => self.reviews(slug, number)?,
            _ => Vec::new(),
        };
        Ok(Seen {
            state,
            head: row.head_ref_oid,
            clash: match &row.mergeable[..] {
                "MERGEABLE" => Some(false),
                "CONFLICTING" => Some(true),
                _ => None,
            },
            checks,
            reviews,
        })
    }

    /// 누구나 댓글을 달 수 있는 저장소에서 아무 글이나 세션에 맡기지 않는다.
    fn reviews(&self, slug: &str, number: u64) -> Result<Vec<Said>> {
        #[derive(Deserialize)]
        struct Review {
            id: u64,
            #[serde(default)]
            body: Option<String>,
            state: String,
            author_association: String,
        }
        #[derive(Deserialize)]
        struct Comment {
            pull_request_review_id: Option<u64>,
            path: String,
            line: Option<u64>,
            original_line: Option<u64>,
            body: String,
            author_association: String,
        }
        let trusted = |who: &str| matches!(who, "OWNER" | "MEMBER" | "COLLABORATOR");
        let reviews: Vec<Review> =
            self.api(slug, &format!("pulls/{number}/reviews?per_page=100"))?;
        let comments: Vec<Comment> =
            self.api(slug, &format!("pulls/{number}/comments?per_page=100"))?;
        let asks = |r: &Review| matches!(&r.state[..], "CHANGES_REQUESTED" | "COMMENTED");
        let found = reviews
            .into_iter()
            .filter(|r| asks(r) && trusted(&r.author_association));
        let found = found.filter_map(|review| {
            let body = review.body.unwrap_or_default();
            let mut text: Vec<String> =
                Vec::from_iter(Some(body.trim().to_owned()).filter(|body| !body.is_empty()));
            let inside = comments.iter().filter(|c| {
                c.pull_request_review_id == Some(review.id) && trusted(&c.author_association)
            });
            text.extend(inside.map(|c| {
                let line = c.line.or(c.original_line);
                let line = line.map(|l| format!(":{l}")).unwrap_or_default();
                format!("- {}{line}\n{}", c.path, c.body.trim())
            }));
            (!text.is_empty()).then(|| Said {
                id: review.id,
                text: text.join("\n"),
            })
        });
        Ok(found.collect())
    }

    /// 그 브랜치의 마지막 커밋에서도 실패한 검사의 이름
    pub fn failing_at(&self, slug: &str, branch: &str) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Page {
            check_runs: Vec<Ran>,
        }
        #[derive(Deserialize)]
        struct Ran {
            name: String,
            conclusion: Option<String>,
        }
        let page: Page = self.api(slug, &format!("commits/{branch}/check-runs?per_page=100"))?;
        let failed = page
            .check_runs
            .into_iter()
            .filter(|r| matches!(r.conclusion.as_deref(), Some("failure" | "timed_out")));
        Ok(failed.map(|r| r.name).collect())
    }

    /// 실패한 작업의 기록에서 마지막 오류까지
    pub fn failed_log(&self, slug: &str, job: &str) -> Result<String> {
        let repo = format!("--repo={slug}");
        let text = self.run(&["run", "view", &repo, "--job", job, "--log-failed"])?;
        Ok(trim_log(&text))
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

/// 줄마다 붙는 작업 이름과 시각을 떼고, 실패한 뒤의 정리 기록은 버린다.
pub fn trim_log(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| {
            let line = line.splitn(3, '\t').last().unwrap_or(line);
            let line = line.trim_start_matches('\u{feff}');
            match line.split_once(' ') {
                Some((at, rest)) if at.ends_with('Z') && at.contains('T') => rest,
                _ => line,
            }
        })
        .collect();
    let end = lines.iter().rposition(|l| l.starts_with("##[error]"));
    let kept = &lines[..end.map_or(lines.len(), |at| at + 1)];
    let text = crate::leak::redact(&strip(&kept.join("\n"))).0;
    let text = text.trim_end().to_owned();
    let skip = text.chars().count().saturating_sub(LOG);
    match skip {
        0 => text,
        _ => format!(
            "(앞은 줄임)\n{}",
            text.chars().skip(skip).collect::<String>()
        ),
    }
}

/// 터미널의 색 코드를 지운다.
fn strip(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

/// `folder`의 `origin`이 가리키는 GitHub 저장소
pub fn repo_of(folder: &Path) -> Result<String> {
    let url = crate::worktree::origin_url(folder).context("연결된 원격 저장소(origin)가 없음")?;
    slug(&url).context("origin이 GitHub 저장소가 아님")
}
