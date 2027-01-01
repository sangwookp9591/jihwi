//! 변경에 비밀값이 들었는지 본다. 값은 결과에 적지 않는다.
//!
//! 코드에는 `token: String`처럼 이름만 비슷한 줄이 많다. 정해진 꼴의 열쇠와, 비밀 이름에
//! 바로 적어 넣은 긴 값만 찾는다. 목록에 없는 꼴은 놓칠 수 있으므로 보조 장치로만 쓴다.

use std::collections::BTreeSet;

use crate::audit;

const NAMES: [&str; 7] = [
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "private_key",
];
/// 따옴표 없이 값을 적는 설정 파일
const PLAIN: [&str; 7] = ["env", "ini", "properties", "yml", "yaml", "toml", "conf"];
const SAMPLES: [&str; 11] = [
    "example",
    "placeholder",
    "changeme",
    "change-me",
    "xxxx",
    "your",
    "dummy",
    "sample",
    "fake",
    "test",
    "0123456789",
];
const HIDDEN: &str = "[비밀값처럼 보여 뺀 줄]";

/// 정해진 꼴의 열쇠면 그 종류
fn known(line: &str) -> Option<&'static str> {
    if opens_key(line) {
        return Some("개인 열쇠");
    }
    let words = line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    words.into_iter().find_map(|word| {
        // 이름과 낱말 사이의 `-`로 이어진 긴 글과 헷갈리지 않게 한다.
        let run = word.split(['_', '-']).map(str::len).max().unwrap_or(0);
        let digit = word.bytes().any(|b| b.is_ascii_digit());
        let long = |mark: &str, least: usize| {
            let rest = word.strip_prefix(mark);
            digit && run >= 20 && rest.is_some_and(|r| r.len() >= least)
        };
        let upper = || {
            word.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        if word.len() == 20 && (word.starts_with("AKIA") || word.starts_with("ASIA")) && upper() {
            Some("AWS 열쇠")
        } else if ["ghp_", "gho_", "ghs_", "ghu_", "github_pat_"]
            .iter()
            .any(|m| long(m, 30))
        {
            Some("GitHub 토큰")
        } else if ["xoxb-", "xoxp-", "xoxa-"].iter().any(|m| long(m, 20)) {
            Some("Slack 토큰")
        } else if [
            "sk-", "sk_live_", "rk_live_", "glpat-", "npm_", "hf_", "AIza",
        ]
        .iter()
        .any(|m| long(m, 20))
        {
            Some("API 키")
        } else {
            None
        }
    })
}

fn opens_key(line: &str) -> bool {
    line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----")
}

/// `이름 = "값"`처럼 비밀 이름에 긴 값을 바로 적었는지
fn given(line: &str, plain: bool) -> bool {
    let low = line.to_ascii_lowercase();
    NAMES.iter().any(|name| {
        low.match_indices(name).any(|(at, _)| {
            // 이름의 나머지(`token_prod`, `"token"`)를 지나 `:`나 `=`를 찾는다.
            let rest = &line[at + name.len()..];
            let rest = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
            let rest = rest.trim_start_matches(['"', '\'', ' ']);
            let Some(value) = rest.strip_prefix([':', '=']) else {
                return false;
            };
            let value = value.trim_start_matches(['=', '>', ' ']);
            let quote = value
                .chars()
                .next()
                .filter(|c| ['"', '\'', '`'].contains(c));
            let value = match quote {
                Some(quote) => value[1..].split(quote).next().unwrap_or_default(),
                None if plain => value.split_whitespace().next().unwrap_or_default(),
                None => return false,
            };
            let low = value.to_ascii_lowercase();
            value.len() >= 16
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-./+=".contains(&b))
                && value.bytes().any(|b| b.is_ascii_digit())
                && value.bytes().any(|b| b.is_ascii_alphabetic())
                && !SAMPLES.iter().any(|s| low.contains(s))
        })
    })
}

fn plain(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    let ext = name.rsplit('.').next().unwrap_or_default();
    name.starts_with(".env") || PLAIN.contains(&ext)
}

fn kind(path: &str, line: &str) -> Option<&'static str> {
    known(line).or_else(|| given(line, plain(path)).then_some("비밀 이름에 적은 값"))
}

/// 더한 줄에 비밀값이 든 파일과 그 종류
pub fn leaks(diff: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    for file in audit::files(diff) {
        for line in &file.added {
            if let Some(kind) = kind(file.path, line) {
                found.insert(format!("비밀값처럼 보임({kind}): {}", file.path));
            }
        }
    }
    found.into_iter().collect()
}

/// 다른 모델에 보내기 전에 비밀값이 든 줄을 뺀다. 지운 줄과 그대로인 줄도 본다.
pub fn redact(diff: &str) -> (String, bool) {
    let (mut text, mut hid, mut key) = (String::with_capacity(diff.len()), false, false);
    let mut path = "";
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            key = false;
        }
        if let Some(name) = line.strip_prefix("+++ b/") {
            path = name;
        }
        let hide = key || kind(path, line).is_some();
        key = (key || opens_key(line)) && !line.contains("-----END ");
        if hide {
            hid = true;
            // 더한 줄인지 지운 줄인지는 남긴다.
            text.extend(line.chars().next().filter(|c| ['+', '-', ' '].contains(c)));
            text += HIDDEN;
        } else {
            text += line;
        }
        text.push('\n');
    }
    (text, hid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(path: &str, lines: &[&str]) -> String {
        let body: String = lines.iter().map(|l| format!("+{l}\n")).collect();
        format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n{body}"
        )
    }

    /// 저장소를 훑는 도구가 진짜로 알지 않게 나눠 적는다.
    fn key(mark: &str) -> String {
        format!("{mark}{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8")
    }

    #[test]
    fn real_looking_values_are_found_without_showing_them() {
        let aws = format!("id = {}{}", "AKIA", "IOSFODNN7ABCDEFG");
        for (path, line) in [
            ("a.rs", format!("let k = \"{}\";", key("sk-"))),
            ("a.rs", key("ghp_")),
            ("a.rs", aws),
            ("a.ts", "const apiKey = 'q8Zk2LmP0vXw93Ht';".into()),
            (".env", "DB_PASSWORD=q8Zk2LmP0vXw93Ht".into()),
            ("a.pem", format!("-----BEGIN {} PRIVATE KEY-----", "RSA")),
        ] {
            let found = leaks(&add(path, &[&line]));
            assert_eq!(found.len(), 1, "{line}");
            assert!(found[0].ends_with(path) && !found[0].contains("q8Zk"));
        }
    }

    #[test]
    fn code_about_secrets_is_not_a_secret() {
        for line in [
            "let token: String = read_token_from_keychain2();",
            "password = process.env.DB_PASSWORD",
            "token: \"your-token-goes-here-1234\",",
            "<div class=\"sk-loading-spinner-with-long-name-2\">",
            "const secret = \"짧은 값\";",
            "assert!(looks_secret(\"sk-abc123\"));",
        ] {
            assert!(leaks(&add("a.ts", &[line])).is_empty(), "{line}");
        }
    }

    #[test]
    fn values_are_hidden_before_another_model_sees_them() {
        let begin = format!("-----BEGIN {} KEY-----", "PRIVATE");
        let end = format!("-----END {} KEY-----", "PRIVATE");
        let diff = add("a.pem", &["앞", &begin, "MIIEvQ", &end, "뒤"]);
        let (text, hid) = redact(&diff);
        assert!(hid && !text.contains("MIIEvQ") && !text.contains("BEGIN"));
        assert!(text.contains("+앞\n") && text.contains("+뒤\n"));
        let plain = add("a.rs", &["fn main() {}"]);
        assert_eq!(redact(&plain), (plain, false));
    }
}
