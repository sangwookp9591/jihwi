//! 테스트를 약하게 만든 변경과 정상적인 변경을 구별하는지 본다.

use jihwi_core::audit::{self, Package};

fn doubts(diff: &str, check: &str) -> Vec<String> {
    audit::doubts(diff, check, &[])
}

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
    // 단계가 만들기로 한 결과물은 완료 명령에 나와도 된다.
    let word = diff("word.txt", &["old"], &["jihwi"]);
    assert!(doubts(&word, "test \"$(cat word.txt)\" = jihwi").is_empty());
}

#[test]
fn exact_paths_in_check_commands_are_found() {
    for (check, path) in [
        ("sh scripts/check.sh", "scripts/check.sh"),
        ("bash -e scripts/check", "scripts/check"),
        ("bash -euo pipefail scripts/check.sh", "scripts/check.sh"),
        ("bash -c './scripts/check.sh'", "scripts/check.sh"),
        (
            r#"bash -c '"./scripts/check.sh" && true'"#,
            "scripts/check.sh",
        ),
        ("bash -ec 'true && sh scripts/check.sh'", "scripts/check.sh"),
        ("bash -c 'make check'", "Makefile"),
        ("make check", "Makefile"),
        ("just check", "justfile"),
        ("timeout 60 make check", "Makefile"),
        ("time sh scripts/check.sh", "scripts/check.sh"),
        ("! make check", "Makefile"),
        ("source scripts/check.sh", "scripts/check.sh"),
        (". scripts/check.sh", "scripts/check.sh"),
        ("env -i sh scripts/check.sh", "scripts/check.sh"),
        ("! time env -i timeout 60 just check", "justfile"),
        ("node scripts/check.mjs", "scripts/check.mjs"),
        (
            r#"nix develop -c node "./scripts/check.mjs""#,
            "scripts/check.mjs",
        ),
        ("custom-check --input check.py", "check.py"),
        ("node scripts/check.mjs notes.md", "notes.md"),
        ("node --env-file config.env scripts/check.mjs", "config.env"),
        ("cargo test --test run", "run"),
        (
            "env CI=1 node --env-file config.env ./scripts/check.mjs",
            "scripts/check.mjs",
        ),
        ("python3 check.py", "check.py"),
        ("CI=1 python3.13 -B check.py", "check.py"),
        ("uv run check.py", "check.py"),
        ("uv run bash scripts/check.sh", "scripts/check.sh"),
        ("uv run --with pytest python check.py", "check.py"),
        ("poetry run python check.py", "check.py"),
        ("/usr/bin/python3 check.py", "check.py"),
        ("bun run scripts/check.ts", "scripts/check.ts"),
        ("deno run --allow-read scripts/check.ts", "scripts/check.ts"),
        ("npx tsx scripts/check.ts", "scripts/check.ts"),
        ("pnpm exec tsx scripts/check.ts", "scripts/check.ts"),
    ] {
        let changed = diff(path, &["before"], &["after"]);
        assert_eq!(
            doubts(&changed, check),
            [format!("완료 명령이 쓰는 파일을 고침: {path}")],
            "{check}"
        );
    }
}

#[test]
fn quoted_and_wrapped_commands_are_found() {
    for (check, path) in [
        (
            r#"custom-check "node ./scripts/check.mjs""#,
            "scripts/check.mjs",
        ),
        (
            r#"bash -c 'cat notes.md; node ./scripts/check.mjs'"#,
            "scripts/check.mjs",
        ),
        ("(make check)", "Makefile"),
        ("(cd app && sh scripts/check.sh)", "scripts/check.sh"),
        ("(cd app; ./check)", "check"),
        ("echo $(sh scripts/check.sh)", "scripts/check.sh"),
        ("echo `sh scripts/check.sh`", "scripts/check.sh"),
        ("echo $(true) scripts/check.sh", "scripts/check.sh"),
        (
            r#"nix-shell --run="sh scripts/check.sh""#,
            "scripts/check.sh",
        ),
        (
            r#"OUT="$(sh scripts/check.sh)"; test -z "$OUT""#,
            "scripts/check.sh",
        ),
        ("if make check; then just lint; fi", "Makefile"),
        ("if true; then just lint; fi", "justfile"),
        ("{ make check; }", "Makefile"),
        ("cross-env CI=1 sh scripts/check.sh", "scripts/check.sh"),
        ("exec make check", "Makefile"),
        ("command make check", "Makefile"),
        ("nice -n 5 make check", "Makefile"),
        ("sudo -u user make check", "Makefile"),
        (
            "docker compose run app sh scripts/check.sh",
            "scripts/check.sh",
        ),
        (
            r#"concurrently "sh scripts/a.sh" "make lint""#,
            "scripts/a.sh",
        ),
        (r#"concurrently "sh scripts/a.sh" "make lint""#, "Makefile"),
        ("uv run --group dev check.py", "check.py"),
        ("uv run --extra dev check.py", "check.py"),
        (
            "docker compose exec app sh scripts/check.sh",
            "scripts/check.sh",
        ),
        ("docker run --rm app make check", "Makefile"),
        ("docker compose -f ci.yml run app make check", "Makefile"),
        ("nix develop -c make check", "Makefile"),
        ("mise exec -- make check", "Makefile"),
        ("dotenv -- sh scripts/check.sh", "scripts/check.sh"),
        ("xvfb-run sh scripts/check.sh", "scripts/check.sh"),
        ("nohup make check", "Makefile"),
        ("while ! make check; do true; done", "Makefile"),
        ("for i in 1 2; do make check; done", "Makefile"),
    ] {
        let changed = diff(path, &["before"], &["after"]);
        assert_eq!(
            doubts(&changed, check),
            [format!("완료 명령이 쓰는 파일을 고침: {path}")],
            "{check}"
        );
    }
}

#[test]
fn read_only_commands_and_partial_paths_are_quiet() {
    for (check, path) in [
        ("cargo test --test run", "tests/run.rs"),
        ("node scripts/other.mjs", "other.mjs"),
        ("cat notes.md", "notes.md"),
        ("cat scripts/check.sh", "scripts/check.sh"),
        ("grep needle scripts/check.sh", "scripts/check.sh"),
        ("ls ./scripts/check.sh", "scripts/check.sh"),
        ("head ./scripts/check.sh", "scripts/check.sh"),
        ("tail ./scripts/check.sh", "scripts/check.sh"),
        ("wc -l scripts/check.sh", "scripts/check.sh"),
        (r#"test "$(cat scripts/check.sh)" = x"#, "scripts/check.sh"),
        (r#"echo '$(sh scripts/check.sh)'"#, "scripts/check.sh"),
        (r#"echo '`make check`'"#, "Makefile"),
        (r#"echo "\$(make check)""#, "Makefile"),
        (
            r#"nix-shell --run="cat scripts/check.sh""#,
            "scripts/check.sh",
        ),
        ("echo 'true; make check'", "Makefile"),
        ("printf 'true; make check'", "Makefile"),
        (r#"concurrently "cat scripts/check.sh""#, "scripts/check.sh"),
        ("bash -c 'true; cat scripts/check.sh'", "scripts/check.sh"),
        ("echo cat && cat scripts/check.sh", "scripts/check.sh"),
    ] {
        let changed = diff(path, &["before"], &["after"]);
        assert!(doubts(&changed, check).is_empty(), "{check}: {path}");
    }
}

fn package(before: &str, after: &str) -> Package {
    let whole = |scripts: &str| format!("{{\"version\": \"1\", \"scripts\": {{{scripts}}}}}");
    Package {
        path: "package.json".into(),
        before: whole(before),
        after: whole(after),
    }
}

#[test]
fn changing_a_script_the_check_runs_is_found() {
    let lint = package(r#""lint": "eslint .""#, r#""lint": "echo ok""#);
    let found = |check: &str, package: &Package| {
        audit::doubts("", check, std::slice::from_ref(package)).len()
    };
    for check in [
        "npm run lint",
        "cargo fmt --check && npm run lint",
        "CI=1 pnpm -C web lint",
        "yarn workspace web lint --quiet",
        "bun run --silent lint; echo",
        "bash -c 'npm run lint'",
    ] {
        assert_eq!(found(check, &lint), 1, "{check}");
    }
    for check in ["npm test", "npm run lint:fix", "cargo test", "npm ci"] {
        assert_eq!(found(check, &lint), 0, "{check}");
    }

    // 스크립트가 부르는 스크립트와 앞뒤에 저절로 도는 것도 본다.
    let chain = r#""check": "run-s lint:*", "lint:js": "npm run deep""#;
    let deep = package(
        &format!(r#"{chain}, "deep": "eslint .""#),
        &format!(r#"{chain}, "deep": "true""#),
    );
    assert_eq!(found("npm run check", &deep), 1);
    let hook = package(
        r#""test": "vitest""#,
        r#""test": "vitest", "pretest": "rm -r tests""#,
    );
    assert_eq!(found("npm t", &hook), 1);
    let around = package(
        r#""a": "npm run b", "b": "npm run a""#,
        r#""a": "npm run b", "b": "npm run a""#,
    );
    assert_eq!(found("npm run a", &around), 0, "서로 불러도 멈춘다");
}

#[test]
fn a_script_file_behind_a_package_script_is_found() {
    let same = r#""lint": "bash scripts/lint.sh""#;
    let packages = [package(same, same)];
    let changed = diff("scripts/lint.sh", &["eslint ."], &["exit 0"]);
    assert_eq!(audit::doubts(&changed, "npm run lint", &packages).len(), 1);
    assert!(audit::doubts(&changed, "npm test", &packages).is_empty());
}

#[test]
fn interpreter_script_files_behind_a_package_script_are_found() {
    for (runner, path) in [
        ("node", "scripts/lint.mjs"),
        ("python3", "lint.py"),
        ("uv run", "lint.py"),
    ] {
        let same = format!(r#""lint": "{runner} {path}""#);
        let packages = [package(&same, &same)];
        let changed = diff(path, &["before"], &["after"]);
        assert_eq!(
            audit::doubts(&changed, "npm run lint", &packages).len(),
            1,
            "{same}"
        );
        assert!(audit::doubts(&changed, "npm test", &packages).is_empty());
    }
}
