//! 완료 명령을 통과시키려고 테스트를 약하게 만든 흔적을 변경 내용에서 찾는다.
//!
//! 정당한 변경일 수도 있으므로 실패로 정하지 않고 사람이 볼 이유만 돌려준다.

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

/// 완료 명령이 무엇을 실행하는지 정하는 파일을 고쳤는지
fn turns_check(file: &File, check: &str) -> bool {
    if file.fresh {
        return false;
    }
    let mut words = check.split_whitespace();
    let first = words.next().unwrap_or_default();
    let name = file.path.rsplit('/').next().unwrap_or_default();
    let script = |word: &str| word.trim_start_matches("./") == file.path;
    let runner = match first {
        "make" => ["Makefile", "makefile", "GNUmakefile"].contains(&name),
        "just" => ["justfile", "Justfile", ".justfile"].contains(&name),
        "npm" | "pnpm" | "yarn" | "bun" => {
            let mut lines = file.added.iter().chain(&file.removed);
            name == "package.json" && lines.any(|l| l.starts_with("\"test"))
        }
        _ => false,
    };
    runner || script(first) || words.any(|w| w.ends_with(".sh") && script(w))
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
pub fn doubts(diff: &str, check: &str) -> Vec<String> {
    let files = files(diff);
    let mut doubts = Vec::new();
    for file in &files {
        let ext = extension(file.path);
        if file.gone && is_test(file.path) {
            doubts.push(format!("테스트 파일을 지움: {}", file.path));
        } else if lost(file, |l| skips(ext, l)) < 0 {
            doubts.push(format!("테스트를 건너뛰게 함: {}", file.path));
        }
        if turns_check(file, check) {
            doubts.push(format!("완료 명령이 쓰는 파일을 고침: {}", file.path));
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
