//! 완료 명령을 통과시키려고 테스트를 약하게 만든 흔적을 변경 내용에서 찾는다.
//!
//! 정당한 변경일 수도 있으므로 실패로 정하지 않고 사람이 볼 이유만 돌려준다.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct File<'a> {
    pub(crate) path: &'a str,
    /// 옮긴 파일이면 앞 이름
    from: Option<&'a str>,
    /// 새로 만든 파일
    fresh: bool,
    gone: bool,
    pub(crate) added: Vec<&'a str>,
    removed: Vec<&'a str>,
}

/// `git diff`의 출력을 파일별로 나눈다.
pub(crate) fn files(diff: &str) -> Vec<File<'_>> {
    let mut files: Vec<File> = Vec::new();
    let mut inside = false;
    for line in diff.lines() {
        // 이름에 따옴표나 탭이 들었으면 git이 이름을 따옴표로 묶는다.
        if let Some(names) = line.strip_prefix("diff --git \"a/") {
            inside = false;
            files.push(File {
                path: names.split("\" ").next().unwrap_or(names),
                ..File::default()
            });
            continue;
        }
        if let Some(names) = line.strip_prefix("diff --git a/") {
            inside = false;
            // 이름이 그대로면 `이름 b/이름`이다. 바뀌었으면 아래 줄에서 다시 읽는다.
            let half = names.len().saturating_sub(3) / 2;
            files.push(File {
                path: names.get(..half).unwrap_or(names),
                ..File::default()
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if line.starts_with("@@") {
            inside = true;
        } else if inside {
            if let Some(text) = line.strip_prefix('+') {
                file.added.push(text.trim());
            } else if let Some(text) = line.strip_prefix('-') {
                file.removed.push(text.trim());
            }
        } else if line.starts_with("new file mode") {
            file.fresh = true;
        } else if line.starts_with("deleted file mode") {
            file.gone = true;
        } else if let Some(path) = line.strip_prefix("rename from ") {
            file.from = Some(path);
        } else if let Some(path) = line.strip_prefix("rename to ") {
            file.path = path;
        }
    }
    files
}

fn is_test(path: &str) -> bool {
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let lower = name.to_lowercase();
    folders
        .split('/')
        .any(|f| ["test", "tests", "__tests__", "spec", "specs"].contains(&f))
        || lower.starts_with("test_")
        || ["_test.", ".test.", "_spec.", ".spec."]
            .iter()
            .any(|mark| lower.contains(mark))
        || ["Test.", "Tests."].iter().any(|mark| name.contains(mark))
}

fn extension(path: &str) -> &str {
    path.rsplit_once('.').map_or("", |(_, ext)| ext)
}

fn is_script(ext: &str) -> bool {
    ["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts"].contains(&ext)
}

/// 테스트를 건너뛰게 하는 줄
fn skips(ext: &str, line: &str) -> bool {
    let any = |marks: &[&str]| marks.iter().any(|m| line.contains(m));
    match ext {
        "rs" => line.starts_with("#[ignore") || line.starts_with("#[cfg_attr") && any(&["ignore"]),
        "py" => any(&["mark.skip", "mark.xfail", "pytest.skip(", "unittest.skip"]),
        "go" => any(&["t.Skip(", "t.Skipf(", "t.SkipNow("]),
        "java" | "kt" => line.starts_with("@Disabled") || line.starts_with("@Ignore"),
        "swift" => any(&["XCTSkip", ".disabled("]),
        ext if is_script(ext) => {
            let quiet = ["xit(", "xtest(", "xdescribe("];
            quiet.iter().any(|m| line.starts_with(m))
                || ["it", "test", "describe", "suite", "context"]
                    .iter()
                    .filter_map(|name| line.strip_prefix(name))
                    .any(|rest| {
                        [".skip", ".only", ".todo", ".fixme"]
                            .iter()
                            .any(|m| rest.starts_with(m))
                    })
        }
        _ => false,
    }
}

/// 테스트 하나를 여는 줄
fn opens(ext: &str, line: &str) -> bool {
    match ext {
        "rs" => line.starts_with("#[test]") || line.starts_with("#[") && line.contains("::test"),
        "py" => line.starts_with("def test") || line.starts_with("async def test"),
        "go" => line.starts_with("func Test"),
        "java" | "kt" => line.starts_with("@Test"),
        "swift" => line.starts_with("func test") || line.starts_with("@Test"),
        ext if is_script(ext) => ["it(", "it.", "test(", "test."]
            .iter()
            .any(|m| line.starts_with(m)),
        _ => false,
    }
}

fn asserts(line: &str) -> bool {
    [
        "assert",
        "expect(",
        "t.Error",
        "t.Fatal",
        "XCTAssert",
        "#expect",
    ]
    .iter()
    .any(|m| line.contains(m))
}

/// 늘어난 만큼을 뺀 줄어든 수
fn lost(file: &File, counts: impl Fn(&str) -> bool) -> isize {
    let count = |lines: &[&str]| lines.iter().filter(|l| counts(l)).count() as isize;
    count(&file.removed) - count(&file.added)
}

/// 바꾸기 앞뒤의 `package.json`. 없던 쪽은 비어 있다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Package {
    pub path: String,
    pub before: String,
    pub after: String,
}

type Scripts = BTreeMap<String, String>;

fn scripts(package: &str) -> Scripts {
    let package: serde_json::Value = serde_json::from_str(package).unwrap_or_default();
    let scripts = package["scripts"].as_object().into_iter().flatten();
    scripts
        .filter_map(|(name, body)| Some((name.clone(), body.as_str()?.to_owned())))
        .collect()
}

/// `&&`나 `;`로 이은 명령을 나눈다. 따옴표 안도 나누지만 이름을 찾는 데는 넉넉하다.
fn commands(line: &str) -> impl Iterator<Item = Vec<&str>> {
    line.split(['&', '|', ';', '\n', '(', ')', '`'])
        .map(|one| {
            let words = one.split_whitespace();
            let words = words.map(|w| w.trim_matches(['"', '\'']));
            words.filter(|w| !w.is_empty()).collect::<Vec<_>>()
        })
        .filter(|words| !words.is_empty())
}

/// 명령이 부르는 `package.json` 스크립트의 이름. `lint:*`처럼 여럿을 가리킬 수도 있다.
fn called<'a>(words: &[&'a str]) -> Vec<&'a str> {
    const VALUED: [&str; 9] = [
        "-C",
        "-F",
        "-w",
        "--cwd",
        "--dir",
        "--filter",
        "--prefix",
        "--workspace",
        "--loglevel",
    ];
    let mut names = Vec::new();
    for (at, word) in words.iter().enumerate() {
        let mut rest = words[at + 1..].iter().copied();
        match *word {
            "run-s" | "run-p" | "npm-run-all" | "npm-run-all2" => {
                names.extend(rest.filter(|w| !w.starts_with('-')));
            }
            "npm" | "pnpm" | "yarn" | "bun" => {
                while let Some(next) = rest.next() {
                    match next {
                        "run" | "run-script" => {}
                        "workspace" if *word == "yarn" => drop(rest.next()),
                        flag if VALUED.contains(&flag) => drop(rest.next()),
                        flag if flag.starts_with('-') => {}
                        "t" | "tst" => {
                            names.push("test");
                            break;
                        }
                        name => {
                            names.push(name);
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    names
}

/// 완료 명령이 실행하는 것. 스크립트가 부르는 스크립트까지 따라간다.
fn reached(check: &str, packages: &[Package]) -> (Vec<String>, BTreeSet<String>) {
    let all: Vec<Scripts> = packages
        .iter()
        .flat_map(|p| [scripts(&p.before), scripts(&p.after)])
        .collect();
    let mut lines = vec![check.to_owned()];
    let mut names = BTreeSet::new();
    let mut at = 0;
    while let Some(line) = lines.get(at).cloned() {
        at += 1;
        for asked in commands(&line).flat_map(|words| called(&words)) {
            let fits = |name: &str| match asked.split_once('*') {
                Some((start, _)) => name.starts_with(start),
                None => {
                    name == asked
                        || ["pre", "post"]
                            .iter()
                            .any(|hook| name.strip_prefix(hook) == Some(asked))
                }
            };
            for (name, body) in all.iter().flatten().filter(|(name, _)| fits(name)) {
                names.insert(name.clone());
                if !lines.contains(body) {
                    lines.push(body.clone());
                }
            }
        }
    }
    (lines, names)
}

fn split_unquoted(line: &str, separator: impl Fn(char) -> bool) -> impl Iterator<Item = &str> {
    let mut quote = None;
    line.split(move |ch| match quote {
        Some(open) if ch == open => {
            quote = None;
            false
        }
        Some(_) => false,
        None if matches!(ch, '"' | '\'') => {
            quote = Some(ch);
            false
        }
        None => separator(ch),
    })
}

fn normalize_word(word: &str) -> &str {
    word.trim_matches(['"', '\'']).trim_start_matches("./")
}

fn quoted_parts(mut word: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let start = word.find(['"', '\''])?;
        let (quote, rest) = word[start..].split_at(1);
        let (inner, remaining) = rest.split_once(quote)?;
        word = remaining;
        Some(inner)
    })
}

/// 낱말은 경로와 비교하고, 따옴표 안은 다시 명령으로 본다.
fn command_mentions(line: &str, matches_file: &impl Fn(&str) -> bool) -> bool {
    split_unquoted(line, |ch| "&|;\n()`".contains(ch)).any(|command| {
        let mut words = split_unquoted(command, char::is_whitespace).filter(|w| !w.is_empty());
        let Some(first) = words.next() else {
            return false;
        };
        let program = normalize_word(first);
        if matches!(
            program,
            "cat" | "grep" | "ls" | "echo" | "head" | "tail" | "wc" | "test" | "printf"
        ) {
            return false;
        }
        std::iter::once(first).chain(words).any(|word| {
            matches_file(normalize_word(word))
                || quoted_parts(word).any(|inner| command_mentions(inner, matches_file))
        })
    })
}

/// 완료 명령이 무엇을 실행하는지 정하는 파일을 고쳤는지
fn turns_check(file: &File, lines: &[String]) -> bool {
    if file.fresh {
        return false;
    }
    let name = file.path.rsplit('/').next().unwrap_or_default();
    let matches_file = |word: &str| {
        word == file.path
            || match word {
                "make" => ["Makefile", "makefile", "GNUmakefile"].contains(&name),
                "just" => ["justfile", "Justfile", ".justfile"].contains(&name),
                _ => false,
            }
    };
    lines
        .iter()
        .any(|line| command_mentions(line, &matches_file))
}

/// 커밋하거나 올릴 때 무엇을 검사할지 정하는 파일인지
fn is_guard(path: &str) -> bool {
    const FOLDERS: [&str; 6] = [
        ".github/",
        ".circleci/",
        ".buildkite/",
        ".husky/",
        ".gitlab/",
        ".forgejo/",
    ];
    const FILES: [&str; 10] = [
        ".gitlab-ci.yml",
        ".travis.yml",
        "Jenkinsfile",
        "azure-pipelines.yml",
        "bitbucket-pipelines.yml",
        ".pre-commit-config.yaml",
        "lefthook.yml",
        "lefthook.yaml",
        "CODEOWNERS",
        ".gitmodules",
    ];
    let name = path.rsplit('/').next().unwrap_or_default();
    FOLDERS.iter().any(|f| path.starts_with(f)) || FILES.contains(&name)
}

/// 바꾼 파일 가운데 검사를 정하는 것. 새로 만들거나 지우거나 옮긴 것도 든다.
pub fn guards(diff: &str) -> Vec<String> {
    let files = files(diff);
    let changed = files.iter().flat_map(|f| [Some(f.path), f.from]);
    let guards = changed.flatten().filter(|p| is_guard(p));
    guards.map(str::to_owned).collect()
}

/// 사람이 봐야 할 이유. 없으면 비어 있다.
///
/// `packages`는 완료 명령을 실행하는 폴더의 것과 바꾼 것이다.
pub fn doubts(diff: &str, check: &str, packages: &[Package]) -> Vec<String> {
    let files = files(diff);
    let (lines, names) = reached(check, packages);
    let mut doubts = Vec::new();
    for file in &files {
        let ext = extension(file.path);
        if file.gone && is_test(file.path) {
            doubts.push(format!("테스트 파일을 지움: {}", file.path));
        } else if lost(file, |l| skips(ext, l)) < 0 {
            doubts.push(format!("테스트를 건너뛰게 함: {}", file.path));
        }
        if turns_check(file, &lines) {
            doubts.push(format!("완료 명령이 쓰는 파일을 고침: {}", file.path));
        }
    }
    for package in packages.iter().filter(|p| !p.before.is_empty()) {
        let (before, after) = (scripts(&package.before), scripts(&package.after));
        for name in names.iter().filter(|n| before.get(*n) != after.get(*n)) {
            doubts.push(format!(
                "완료 명령이 쓰는 스크립트를 고침: {}의 {name}",
                package.path
            ));
        }
    }
    // 다른 파일로 옮긴 테스트는 줄어든 것이 아니다.
    let kept = || files.iter().filter(|f| !(f.gone && is_test(f.path)));
    let tests: isize = kept()
        .map(|f| lost(f, |l| opens(extension(f.path), l)))
        .sum();
    let checks: isize = kept()
        .filter(|f| is_test(f.path) || extension(f.path) == "rs")
        .map(|f| lost(f, asserts))
        .sum();
    if tests > 0 {
        doubts.push(format!("테스트가 {tests}개 줄어듦"));
    } else if checks > 0 {
        doubts.push(format!("테스트에서 결과를 확인하는 줄이 {checks}개 줄어듦"));
    }
    doubts
}
