//! 허락을 묻는 명령이 폴더 안을 읽기만 하는지, 사람이 정한 완료 명령인지 가린다. 셸이 읽는 대로
//! 나누어 보고, 조금이라도 모르겠으면 아니라고 한다.

use std::path::Path;

const LONGEST: usize = 2000;

pub(super) fn only_reads(command: &str, folder: &Path) -> bool {
    parts(command).is_some_and(|parts| parts.iter().all(|words| reads(words, folder)))
}

/// 읽기와 완료 명령으로만 된 명령인지. 완료 명령은 앱이 어차피 그대로 실행하므로 다시 묻지 않는다.
pub(super) fn fits_check(command: &str, check: &str, folder: &Path) -> bool {
    let (Some(asked), Some(check)) = (parts(command), parts(check)) else {
        return false;
    };
    let fits = |words: &Vec<String>| check.contains(words) || reads(words, folder);
    asked.iter().all(fits)
}

/// 이어 쓴 명령을 하나씩 나눈다. codex처럼 셸로 감싼 것은 벗긴다.
fn parts(command: &str) -> Option<Vec<Vec<String>>> {
    const SHELLS: [&str; 6] = ["/bin/zsh", "/bin/bash", "/bin/sh", "zsh", "bash", "sh"];
    let found = split(command)?;
    if let [words] = &found[..]
        && let [shell, option, script] = &words[..]
        && SHELLS.contains(&shell.as_str())
        && ["-c", "-lc"].contains(&option.as_str())
    {
        return split(script);
    }
    Some(found)
}

/// 셸의 따옴표 규칙대로 나눈다. 값을 바꿔 넣거나 파일로 보내거나 뒤에서 돌리는 것이 있으면 `None`.
fn split(command: &str) -> Option<Vec<Vec<String>>> {
    if command.len() > LONGEST || command.contains('\r') {
        return None;
    }
    let (mut all, mut words) = (Vec::new(), Vec::new());
    let mut word: Option<String> = None;
    let mut rest = command;
    while let Some(c) = rest.chars().next() {
        // 낱말의 처음에 홀로 선 것만 본다. `2>&1a`는 파일에 쓴다.
        if word.is_none()
            && let Some(after) = ["2>/dev/null", "2>&1"]
                .iter()
                .find_map(|quiet| rest.strip_prefix(quiet))
            && after.chars().next().is_none_or(|c| " \t\n;|&".contains(c))
        {
            rest = after;
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            ' ' | '\t' => words.extend(word.take()),
            '\n' | ';' | '|' | '&' => {
                let twice = rest.strip_prefix(c);
                match (c, twice) {
                    // 하나만 남은 `&`는 뒤에서 돌리거나 파일로 보내는 것이다.
                    ('&', None) => return None,
                    ('&' | '|', Some(after)) => rest = after,
                    _ => {}
                }
                words.extend(word.take());
                all.push(std::mem::take(&mut words));
            }
            '\'' => {
                let (inside, after) = rest.split_once('\'')?;
                word.get_or_insert_default().push_str(inside);
                rest = after;
            }
            '"' => {
                let word = word.get_or_insert_default();
                let mut chars = rest.char_indices();
                loop {
                    match chars.next()? {
                        (at, '"') => {
                            rest = &rest[at + 1..];
                            break;
                        }
                        (_, '$' | '`') => return None,
                        (_, '\\') => match chars.next()?.1 {
                            '\n' => return None,
                            c if "\"\\$`".contains(c) => word.push(c),
                            c => word.extend(['\\', c]),
                        },
                        (_, c) => word.push(c),
                    }
                }
            }
            '\\' => {
                let c = rest.chars().next().filter(|c| *c != '\n')?;
                word.get_or_insert_default().push(c);
                rest = &rest[c.len_utf8()..];
            }
            '$' | '`' | '<' | '>' | '(' | ')' | '{' | '}' => return None,
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    all.push(words);
    all.retain(|words| !words.is_empty());
    (!all.is_empty()).then_some(all)
}

fn reads(words: &[String], folder: &Path) -> bool {
    let Some((name, args)) = words.split_first() else {
        return false;
    };
    let (denied, args): (&[&str], &[String]) = match name.as_str() {
        "ls" | "cat" | "head" | "wc" | "pwd" | "cd" | "echo" | "nl" | "cut" | "stat" | "grep" => {
            (&[], args)
        }
        // 줄을 골라 보이는 것만. `sed`의 다른 명령은 파일을 고치거나 쓸 수 있다.
        "sed" => match args {
            [option, lines, files @ ..] if option == "-n" && shows_lines(lines) => (&["-"], files),
            _ => return false,
        },
        // 프로그램이 어디 있는지만 찾는다. `-v`가 없으면 그 프로그램을 실행한다.
        "command" => match args {
            [option, names @ ..] if option == "-v" => (&["-"], names),
            _ => return false,
        },
        "tail" => (&["-f", "-F", "--f", "--retry"], args),
        "rg" => (&["--pre", "--hostname-bin"], args),
        "find" => (&["-exec", "-ok", "-delete", "-fprint", "-fls"], args),
        "git" => {
            const READS: [&str; 9] = [
                "log",
                "show",
                "diff",
                "status",
                "blame",
                "ls-files",
                "grep",
                "shortlog",
                "rev-parse",
            ];
            match args.split_first() {
                Some((sub, rest)) if READS.contains(&sub.as_str()) => {
                    (&["--ou", "--op", "--ext", "--textc", "-O"], rest)
                }
                _ => return false,
            }
        }
        _ => return false,
    };
    args.iter()
        .all(|a| !denied.iter().any(|d| a.starts_with(d)) && near(a, folder))
}

/// `1,80p`나 `1,80p;120,$p`처럼 보일 줄만 적은 것인지
fn shows_lines(script: &str) -> bool {
    script.split(';').all(|one| {
        one.trim().strip_suffix('p').is_some_and(|lines| {
            !lines.is_empty()
                && lines
                    .chars()
                    .all(|c| c.is_ascii_digit() || ",$".contains(c))
        })
    })
}

/// 명령에 적은 말이 폴더 밖이나 비밀값 파일을 가리키지 않는지
fn near(word: &str, folder: &Path) -> bool {
    let value = match word.strip_prefix('-') {
        Some(option) => option
            .trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-')
            .trim_start_matches('='),
        None => word,
    };
    let up = value == ".." || value.contains("../") || value.ends_with("/..");
    let glob = value.starts_with('.') && value.contains(['*', '?', '[']);
    if up || glob || value.starts_with('~') || value.contains(".env") {
        return false;
    }
    // `HEAD:/x`처럼 저장소 안을 가리키는 말은 `/`로 시작하지 않는다.
    !value.starts_with('/')
        || Path::new(value).starts_with(folder)
        || folder
            .canonicalize()
            .is_ok_and(|real| Path::new(value).starts_with(real))
}
