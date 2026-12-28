//! 테스트를 약하게 만든 변경과 정상적인 변경을 구별하는지 본다.

use jihwi_core::audit::doubts;

fn diff(path: &str, removed: &[&str], added: &[&str]) -> String {
    let mut text =
        format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,9 +1,9 @@\n");
    for line in removed {
        text += &format!("-{line}\n");
    }
    for line in added {
        text += &format!("+{line}\n");
    }
    text
}

fn deleted(path: &str, lines: &[&str]) -> String {
    diff(path, lines, &[]).replacen("\n---", "\ndeleted file mode 100644\n---", 1)
}

#[test]
fn weakened_tests_are_found() {
    let cases = [
        diff("src/lib.rs", &[], &["#[ignore]"]),
        diff("a.test.ts", &["it('x', () => {"], &["it.skip('x', () => {"]),
        diff("a.spec.js", &["test('x', f)"], &["test.only('x', f)"]),
        diff("test_a.py", &[], &["@pytest.mark.skip(reason='x')"]),
        diff("a_test.go", &[], &["\tt.Skip(\"later\")"]),
        diff("src/lib.rs", &["#[test]"], &["// #[test]"]),
        diff("tests/a.rs", &["assert_eq!(a, 1);"], &["let _ = a;"]),
        deleted("tests/a.rs", &["#[test]"]),
    ];
    for case in cases {
        assert_eq!(doubts(&case, "cargo test").len(), 1, "{case}");
    }
}

#[test]
fn ordinary_changes_are_quiet() {
    let moved = diff("tests/a.rs", &["#[test]", "assert!(x);"], &[])
        + &diff("tests/b.rs", &[], &["#[test]", "assert!(x);"]);
    let cases = [
        moved,
        diff("src/lib.rs", &["a.iter()"], &["a.iter().skip(1)"]),
        diff("src/a.js", &["go()"], &["list.skip(2); limit.only(3)"]),
        diff("tests/a.rs", &[], &["#[test]", "assert!(x);"]),
        diff("src/old.py", &["def test_like(): pass"], &["def test_like(): return 1"]),
        deleted("src/old.rs", &["fn old() {}"]),
        "diff --git a/tests/a.rs b/tests/b.rs\nsimilarity index 100%\nrename from tests/a.rs\nrename to tests/b.rs\n".into(),
        String::new(),
    ];
    for case in cases {
        assert_eq!(doubts(&case, "cargo test"), [""; 0], "{case}");
    }
}

#[test]
fn a_removed_line_that_looks_like_a_header_is_still_content() {
    let sql = diff("tests/a.sql", &["-- a/other.rs"], &["++ b/other.rs"]);
    assert_eq!(doubts(&sql, "true"), [""; 0]);
}

#[test]
fn changing_what_the_check_runs_is_found() {
    let script = diff("scripts/check.sh", &["cargo test"], &["exit 0"]);
    assert_eq!(doubts(&script, "./scripts/check.sh").len(), 1);
    assert_eq!(doubts(&script, "bash scripts/check.sh").len(), 1);
    assert!(doubts(&script, "cargo test").is_empty());
    let package = diff(
        "package.json",
        &["    \"test\": \"vitest\","],
        &["    \"test\": \"true\","],
    );
    assert_eq!(doubts(&package, "npm test").len(), 1);
    let version = diff(
        "package.json",
        &["  \"version\": \"1\""],
        &["  \"version\": \"2\""],
    );
    assert!(doubts(&version, "npm test").is_empty());
    // 단계가 만들기로 한 결과물은 완료 명령에 나와도 된다.
    let word = diff("word.txt", &["old"], &["jihwi"]);
    assert!(doubts(&word, "test \"$(cat word.txt)\" = jihwi").is_empty());
}
