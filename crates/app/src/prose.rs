//! 에이전트의 답을 읽기 좋게 그린다. 제목, 목록, 표, 굵은 글씨, 링크만 다룬다.
//!
//! `**확인함:**은`처럼 조사가 바로 붙는 굵은 글씨를 CommonMark 해석기는 풀지 않아서 직접 읽는다.
//! 짝이 맞지 않거나 모르는 표시는 글자 그대로 둔다.

use std::ops::Range;

use gpui::{
    AnyElement, Div, FontStyle, FontWeight, HighlightStyle, InteractiveText, SharedString,
    StrikethroughStyle, StyledText, UnderlineStyle, div, prelude::*, px, relative,
};

use crate::{
    theme::{Theme, color},
    work::MONO,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Block {
    Head(usize, String),
    Text(String),
    Item {
        depth: usize,
        mark: String,
        text: String,
    },
    Quote(String),
    Rule,
    Table {
        head: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Code {
        lang: String,
        code: String,
    },
}

pub(crate) fn parse(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    // 앞줄에 이어지는 글인지. 빈 줄이 있으면 새 덩어리다.
    let mut open = false;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let bare = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some(lang) = bare.strip_prefix("```") {
            let mut code = Vec::new();
            for line in lines.by_ref() {
                if line.trim_start().starts_with("```") {
                    break;
                }
                // 목록 안에 들여 쓴 만큼만 당긴다.
                let blank = line.len() - line.trim_start().len();
                code.push(&line[blank.min(indent)..]);
            }
            blocks.push(Block::Code {
                lang: lang.trim().to_owned(),
                code: code.join("\n"),
            });
            open = false;
            continue;
        }
        if bare.is_empty() {
            open = false;
            continue;
        }
        if bare.contains('|') && lines.peek().is_some_and(|next| divides(next)) {
            lines.next();
            let head = cells(bare);
            let mut rows = Vec::new();
            while let Some(row) = lines.next_if(|l| l.contains('|') && !l.trim().is_empty()) {
                let mut row = cells(row);
                row.resize(head.len(), String::new());
                rows.push(row);
            }
            blocks.push(Block::Table { head, rows });
            open = false;
            continue;
        }
        if let Some(block) = single(bare, indent) {
            open = matches!(block, Block::Item { .. } | Block::Quote(_));
            match (blocks.last_mut(), block) {
                (Some(Block::Quote(old)), Block::Quote(new)) => *old += &format!("\n{new}"),
                (_, block) => blocks.push(block),
            }
            continue;
        }
        match blocks.last_mut() {
            Some(Block::Text(old) | Block::Item { text: old, .. } | Block::Quote(old)) if open => {
                *old += &format!("\n{bare}");
            }
            _ => blocks.push(Block::Text(bare.to_owned())),
        }
        open = true;
    }
    blocks
}

/// 한 줄로 뜻이 정해지는 것
fn single(line: &str, indent: usize) -> Option<Block> {
    let level = line.chars().take_while(|c| *c == '#').count();
    if let (1..=6, Some(text)) = (level, line[level..].strip_prefix(' ')) {
        return Some(Block::Head(level, text.trim().to_owned()));
    }
    let marks: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    let same = |mark: char| marks.chars().all(|c| c == mark);
    if marks.len() >= 3 && ['-', '*', '_'].into_iter().any(same) {
        return Some(Block::Rule);
    }
    if let Some(text) = line.strip_prefix('>') {
        return Some(Block::Quote(text.trim().to_owned()));
    }
    let item = |mark: String, text: &str| Block::Item {
        depth: (indent / 2).min(4),
        mark,
        text: text.trim().to_owned(),
    };
    for bullet in ["- ", "* ", "+ ", "• "] {
        let Some(text) = line.strip_prefix(bullet) else {
            continue;
        };
        let done = ["[x] ", "[X] "].iter().find_map(|b| text.strip_prefix(b));
        return Some(match (done, text.strip_prefix("[ ] ")) {
            (Some(text), _) => item("☑".into(), text),
            (_, Some(text)) => item("☐".into(), text),
            _ => item("•".into(), text),
        });
    }
    let count = line.chars().take_while(char::is_ascii_digit).count();
    let (number, rest) = line.split_at(count);
    let rest = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "));
    match rest {
        Some(text) if (1..=3).contains(&count) => Some(item(format!("{number}."), text)),
        _ => None,
    }
}

/// 표의 머리와 몸을 나누는 줄인지
fn divides(line: &str) -> bool {
    line.contains('|')
        && line.contains('-')
        && line
            .trim()
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// 백틱 안의 `|`와 `\|`는 칸을 나누지 않는다.
fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let mut cells = vec![String::new()];
    let mut code = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let cell = cells.last_mut().expect("늘 하나는 있다");
        match c {
            '\\' if chars.peek() == Some(&'|') => cell.extend(chars.next()),
            '|' if !code => cells.push(String::new()),
            _ => {
                code ^= c == '`';
                cell.push(c);
            }
        }
    }
    if cells.last().is_some_and(|c| c.trim().is_empty()) && cells.len() > 1 {
        cells.pop();
    }
    cells.iter().map(|c| c.trim().to_owned()).collect()
}

/// 표시를 걷어 낸 글과 꾸밀 자리
#[derive(Debug, Default)]
struct Inline {
    text: String,
    marks: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, String)>,
}

impl Inline {
    fn push(&mut self, text: &str, style: HighlightStyle) {
        let from = self.text.len();
        self.text.push_str(text);
        if style != HighlightStyle::default() && !text.is_empty() {
            self.marks.push((from..self.text.len(), style));
        }
    }

    fn read(&mut self, text: &str, style: HighlightStyle, theme: Theme) {
        let mut rest = text;
        let mut plain = 0;
        // 바로 앞 글자. 낱말 가운데의 `*`와 `_`는 표시가 아니다.
        let mut before: Option<char> = None;
        while let Some(c) = rest[plain..].chars().next() {
            let here = &rest[plain..];
            let found = self.span(here, before);
            let Some((span, used)) = found else {
                before = Some(c);
                plain += c.len_utf8();
                continue;
            };
            self.push(&rest[..plain], style);
            match span {
                Span::Plain(text) => self.push(text, style),
                Span::Code(text) => self.push(
                    text,
                    HighlightStyle {
                        background_color: Some(color(theme.selection)),
                        ..style
                    },
                ),
                Span::Strong(text) => {
                    let style = HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..style
                    };
                    self.read(text, style, theme);
                }
                Span::Slant(text) => {
                    let style = HighlightStyle {
                        font_style: Some(FontStyle::Italic),
                        ..style
                    };
                    self.read(text, style, theme);
                }
                Span::Gone(text) => {
                    let style = HighlightStyle {
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: None,
                        }),
                        ..style
                    };
                    self.read(text, style, theme);
                }
                Span::Link(label, url) => {
                    let from = self.text.len();
                    let web = url.starts_with("https://") || url.starts_with("http://");
                    let style = HighlightStyle {
                        color: web.then(|| color(theme.message)).or(style.color),
                        underline: web.then(|| UnderlineStyle {
                            thickness: px(1.0),
                            ..UnderlineStyle::default()
                        }),
                        ..style
                    };
                    self.read_label(label, style, theme);
                    if web {
                        self.links.push((from..self.text.len(), url.to_owned()));
                    } else if !url.ends_with(label.trim_matches('`')) {
                        // 열 수 없는 주소는 글로라도 남긴다.
                        self.push(&format!(" ({url})"), style);
                    }
                }
            }
            before = rest[plain..plain + used].chars().next_back();
            rest = &rest[plain + used..];
            plain = 0;
        }
        self.push(rest, style);
    }

    /// 주소를 그대로 적은 링크를 다시 링크로 읽지 않는다.
    fn read_label(&mut self, label: &str, style: HighlightStyle, theme: Theme) {
        match label.contains("://") {
            true => self.push(label, style),
            false => self.read(label, style, theme),
        }
    }

    /// 여기서 시작하는 표시와 그 길이(바이트)
    fn span<'a>(&self, here: &'a str, before: Option<char>) -> Option<(Span<'a>, usize)> {
        let line = here.split('\n').next().unwrap_or_default();
        let inner = |mark: &str| {
            let rest = line.strip_prefix(mark)?;
            let end = rest.find(mark)?;
            let text = &rest[..end];
            let tight = !text.is_empty() && text.trim() == text;
            tight.then_some((text, end + 2 * mark.len()))
        };
        let apart = !before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '*' | '_' | '/'));
        // 뒤에 조사가 붙는 것은 받고 영문과 숫자가 붙는 것은 받지 않는다.
        let ends = |used: usize| {
            let next = line[used..].chars().next();
            !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '*' || c == '_')
        };
        match line.chars().next()? {
            '\\' => {
                let mark = line[1..].chars().next()?;
                mark.is_ascii_punctuation()
                    .then_some((Span::Plain(&line[1..2]), 2))
            }
            '`' => {
                let (text, used) = inner("``").or_else(|| inner("`"))?;
                Some((Span::Code(text), used))
            }
            '*' if line.starts_with("**") => {
                let (text, used) = inner("**")?;
                Some((Span::Strong(text), used))
            }
            '_' if line.starts_with("__") && apart => {
                let (text, used) = inner("__")?;
                ends(used).then_some((Span::Strong(text), used))
            }
            '~' => {
                let (text, used) = inner("~~")?;
                Some((Span::Gone(text), used))
            }
            mark @ ('*' | '_') if apart => {
                let (text, used) = inner(if mark == '*' { "*" } else { "_" })?;
                ends(used).then_some((Span::Slant(text), used))
            }
            '[' => {
                let (label, rest) = line[1..].split_once("](")?;
                let (url, _) = rest.split_once(')')?;
                let sound = !label.is_empty() && !label.contains('[') && !url.is_empty();
                let used = 1 + label.len() + 2 + url.len() + 1;
                sound.then_some((Span::Link(label, url), used))
            }
            'h' if apart && (line.starts_with("https://") || line.starts_with("http://")) => {
                let odd = |c: char| !c.is_ascii_graphic() || "<>\"`|)]*".contains(c);
                let end = line.find(odd).unwrap_or(line.len());
                let url = line[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
                (!url.ends_with("//")).then_some((Span::Link(url, url), url.len()))
            }
            _ => None,
        }
    }
}

enum Span<'a> {
    Plain(&'a str),
    Code(&'a str),
    Strong(&'a str),
    Slant(&'a str),
    Gone(&'a str),
    Link(&'a str, &'a str),
}

fn inline(id: SharedString, text: &str, theme: Theme) -> AnyElement {
    let mut made = Inline::default();
    made.read(text, HighlightStyle::default(), theme);
    let styled = StyledText::new(made.text).with_highlights(made.marks);
    if made.links.is_empty() {
        return styled.into_any_element();
    }
    let (spots, urls): (Vec<_>, Vec<_>) = made.links.into_iter().unzip();
    InteractiveText::new(id, styled)
        .on_click(spots, move |at, _, cx| cx.open_url(&urls[at]))
        .into_any_element()
}

/// `copy`는 코드 칸의 머리에 놓을 단추를 만든다.
pub(crate) fn render(
    id: &str,
    text: &str,
    theme: Theme,
    mut copy: impl FnMut(usize, &str) -> Option<AnyElement>,
) -> Div {
    let blocks = parse(text);
    let muted = color(theme.muted);
    let mut before: Option<Block> = None;
    let mut made: Vec<AnyElement> = Vec::new();
    for (at, block) in blocks.into_iter().enumerate() {
        // 목록의 줄끼리는 붙이고, 제목은 앞의 글과 띄워 어디에 딸렸는지 보이게 한다.
        let space = match (&before, &block) {
            (None, _) => 0.0,
            (Some(Block::Item { .. }), Block::Item { .. }) => 4.0,
            (Some(Block::Head(..)), _) => 6.0,
            (_, Block::Head(1 | 2, _)) => 18.0,
            (_, Block::Head(..)) => 14.0,
            _ => 10.0,
        };
        let name = |part: String| SharedString::from(format!("{id}-{at}-{part}"));
        let body = match &block {
            Block::Head(level, text) => div()
                .font_weight(FontWeight::SEMIBOLD)
                .when(*level <= 2, |el| {
                    el.text_size(px(16.0)).line_height(px(24.0))
                })
                .child(inline(name("head".into()), text, theme))
                .into_any_element(),
            Block::Text(text) => div()
                .child(inline(name("text".into()), text, theme))
                .into_any_element(),
            Block::Item { depth, mark, text } => div()
                .pl(px(*depth as f32 * 18.0))
                .flex()
                .items_start()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_none()
                        .min_w(px(14.0))
                        .text_color(muted)
                        .child(mark.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(inline(name("item".into()), text, theme)),
                )
                .into_any_element(),
            Block::Quote(text) => div()
                .pl(px(12.0))
                .border_l_2()
                .border_color(color(theme.line))
                .text_color(muted)
                .child(inline(name("quote".into()), text, theme))
                .into_any_element(),
            Block::Rule => div().h(px(1.0)).bg(color(theme.border)).into_any_element(),
            Block::Table { head, rows } => table(&name("table".into()), head, rows, theme),
            Block::Code { lang, code } => {
                let label = if lang.is_empty() { "code" } else { lang };
                div()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(color(theme.line))
                    .bg(color(theme.background))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .border_b_1()
                            .border_color(color(theme.selection))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.0))
                            .text_color(muted)
                            .child(label.to_owned())
                            .children(copy(at, code)),
                    )
                    .child(
                        div()
                            .p(px(10.0))
                            .font_family(MONO)
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .child(highlight_code(lang, code, theme)),
                    )
                    .into_any_element()
            }
        };
        made.push(div().mt(px(space)).child(body).into_any_element());
        before = Some(block);
    }
    div().min_w_0().flex().flex_col().children(made)
}

/// 코드 블록의 언어에 맞춰 최소한의 문법 강조를 입힌다.
/// 색은 모두 대비 4.5:1 이상으로 검증된 `Theme` 토큰만 쓴다.
fn highlight_code(lang: &str, code: &str, theme: Theme) -> StyledText {
    let marks = code_highlights(lang, code, theme);
    StyledText::new(code.to_owned()).with_highlights(marks)
}

fn code_highlights(lang: &str, code: &str, theme: Theme) -> Vec<(Range<usize>, HighlightStyle)> {
    let lang = lang.trim().to_ascii_lowercase();
    let kw_style = HighlightStyle {
        color: Some(color(theme.find)),
        font_weight: Some(FontWeight::MEDIUM),
        ..HighlightStyle::default()
    };
    let type_style = HighlightStyle {
        color: Some(color(theme.command)),
        ..HighlightStyle::default()
    };
    let str_style = HighlightStyle {
        color: Some(color(theme.active)),
        ..HighlightStyle::default()
    };
    let num_style = HighlightStyle {
        color: Some(color(theme.attention)),
        ..HighlightStyle::default()
    };
    let comment_style = HighlightStyle {
        color: Some(color(theme.muted)),
        font_style: Some(FontStyle::Italic),
        ..HighlightStyle::default()
    };

    if matches!(lang.as_str(), "diff" | "patch") {
        let mut marks = Vec::new();
        let mut offset = 0;
        for segment in code.split_inclusive('\n') {
            let trimmed = segment.trim_end_matches(['\r', '\n']);
            let end = offset + trimmed.len();
            if end > offset {
                let style = if trimmed.starts_with("@@") {
                    Some(HighlightStyle {
                        color: Some(color(theme.message)),
                        ..HighlightStyle::default()
                    })
                } else if trimmed.starts_with('+') && !trimmed.starts_with("+++") {
                    Some(HighlightStyle {
                        color: Some(color(theme.active)),
                        ..HighlightStyle::default()
                    })
                } else if trimmed.starts_with('-') && !trimmed.starts_with("---") {
                    Some(HighlightStyle {
                        color: Some(color(theme.danger)),
                        ..HighlightStyle::default()
                    })
                } else {
                    None
                };
                if let Some(style) = style {
                    marks.push((offset..end, style));
                }
            }
            offset += segment.len();
        }
        return marks;
    }

    let is_sql = lang == "sql";
    let hash_comment = matches!(
        lang.as_str(),
        "py" | "python" | "sh" | "bash" | "zsh" | "shell" | "toml" | "yaml" | "yml" | "ruby" | "rb"
    );
    let slash_comment = !is_sql && !hash_comment;
    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut marks = Vec::new();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        // 줄 주석: `//`, `--` (SQL), `#` (py/sh/toml/yaml)
        if (slash_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
            || (is_sql && b == b'-' && i + 1 < len && bytes[i + 1] == b'-')
            || (hash_comment && b == b'#')
        {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            marks.push((start..i, comment_style));
            continue;
        }
        // 블록 주석: `/* ... */`
        if slash_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            marks.push((start..i, comment_style));
            continue;
        }
        // 문자열 리터럴 (`"`, `'`, `` ` ``). Rust 라이프타임 `'a`는 문자열로 잡지 않는다.
        if b == b'"' || b == b'`' || (b == b'\'' && !is_rust_lifetime(&lang, bytes, i)) {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' && quote != b'`' {
                    break;
                }
                i += 1;
            }
            marks.push((start..i, str_style));
            continue;
        }
        // 숫자 리터럴
        if b.is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            marks.push((start..i, num_style));
            continue;
        }
        // 식별자 · 키워드 · 타입
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &code[start..i];
            if is_keyword(&lang, word) {
                marks.push((start..i, kw_style));
            } else if is_type_token(&lang, word) {
                marks.push((start..i, type_style));
            } else if i < len && bytes[i] == b'!' && matches!(lang.as_str(), "rs" | "rust") {
                i += 1;
                marks.push((start..i, type_style));
            }
            continue;
        }
        // UTF-8 문자 경계를 안전하게 넘긴다.
        let ch_len = code[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    marks
}

fn is_rust_lifetime(lang: &str, bytes: &[u8], i: usize) -> bool {
    if !matches!(lang, "rs" | "rust" | "") {
        return false;
    }
    if i + 1 >= bytes.len() || !bytes[i + 1].is_ascii_alphabetic() {
        return false;
    }
    // `'x'` 문자 리터럴이면 라이프타임이 아니다.
    bytes.get(i + 2) != Some(&b'\'')
}

fn is_keyword(lang: &str, word: &str) -> bool {
    match lang {
        "sql" => matches!(
            word.to_ascii_uppercase().as_str(),
            "SELECT"
                | "FROM"
                | "WHERE"
                | "CREATE"
                | "TABLE"
                | "PRIMARY"
                | "KEY"
                | "FOREIGN"
                | "REFERENCES"
                | "NOT"
                | "NULL"
                | "DEFAULT"
                | "UNIQUE"
                | "INDEX"
                | "INSERT"
                | "INTO"
                | "VALUES"
                | "UPDATE"
                | "SET"
                | "DELETE"
                | "DROP"
                | "ALTER"
                | "ADD"
                | "JOIN"
                | "LEFT"
                | "RIGHT"
                | "INNER"
                | "ON"
                | "AND"
                | "OR"
                | "AS"
                | "ORDER"
                | "GROUP"
                | "BY"
                | "LIMIT"
                | "IF"
                | "EXISTS"
        ),
        "rs" | "rust" => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "for"
                | "in"
                | "while"
                | "loop"
                | "if"
                | "else"
                | "match"
                | "return"
                | "use"
                | "mod"
                | "crate"
                | "self"
                | "Self"
                | "super"
                | "async"
                | "await"
                | "move"
                | "const"
                | "static"
                | "type"
                | "where"
                | "ref"
                | "true"
                | "false"
                | "break"
                | "continue"
        ),
        "ts" | "tsx" | "js" | "jsx" | "typescript" | "javascript" => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "import"
                | "export"
                | "from"
                | "default"
                | "async"
                | "await"
                | "type"
                | "interface"
                | "class"
                | "extends"
                | "implements"
                | "new"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "true"
                | "false"
                | "null"
                | "undefined"
        ),
        "py" | "python" => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "async"
                | "await"
                | "yield"
                | "lambda"
                | "pass"
                | "break"
                | "continue"
                | "and"
                | "or"
                | "not"
                | "is"
                | "True"
                | "False"
                | "None"
        ),
        "sh" | "bash" | "zsh" | "shell" => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "export"
                | "local"
                | "return"
                | "exit"
                | "set"
                | "true"
                | "false"
        ),
        "json" | "toml" | "yaml" | "yml" => matches!(word, "true" | "false" | "null"),
        _ => matches!(
            word,
            "fn" | "func"
                | "function"
                | "def"
                | "class"
                | "struct"
                | "enum"
                | "let"
                | "const"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "match"
                | "switch"
                | "import"
                | "export"
                | "use"
                | "pub"
                | "async"
                | "await"
                | "true"
                | "false"
                | "null"
                | "nil"
        ),
    }
}

fn is_type_token(lang: &str, word: &str) -> bool {
    if lang == "sql" {
        return matches!(
            word.to_ascii_uppercase().as_str(),
            "TEXT"
                | "INT"
                | "INTEGER"
                | "BIGINT"
                | "BOOLEAN"
                | "REAL"
                | "BLOB"
                | "VARCHAR"
                | "TIMESTAMP"
        );
    }
    if matches!(lang, "rs" | "rust")
        && matches!(
            word,
            "bool"
                | "char"
                | "str"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "isize"
                | "f32"
                | "f64"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
        )
    {
        return true;
    }
    let mut chars = word.chars();
    let first = chars.next().is_some_and(|c| c.is_ascii_uppercase());
    let has_lower = chars.any(|c| c.is_ascii_lowercase());
    first && has_lower
}

/// 칸의 폭은 그 줄에서 가장 긴 글에 맞춰 나눈다. 넘치는 글은 칸 안에서 줄을 바꾼다.
fn table(id: &str, head: &[String], rows: &[Vec<String>], theme: Theme) -> AnyElement {
    let long = |at: usize| {
        let all = rows.iter().filter_map(|r| r.get(at)).chain(head.get(at));
        let most = all.map(|c| c.chars().count()).max().unwrap_or(0);
        most.clamp(8, 48) as f32
    };
    let widths: Vec<f32> = (0..head.len()).map(long).collect();
    let whole: f32 = widths.iter().sum();
    let line = |at: usize, cells: &[String], top: bool| {
        let cells = cells.iter().zip(&widths).enumerate();
        let cells = cells.map(|(i, (cell, width))| {
            div()
                .flex_none()
                .w(relative(width / whole))
                .min_w_0()
                .px(px(10.0))
                .py(px(6.0))
                .when(i > 0, |el| {
                    el.border_l_1().border_color(color(theme.border))
                })
                .child(inline(format!("{id}-{at}-{i}").into(), cell, theme))
        });
        div()
            .flex()
            .when(top, |el| {
                el.bg(color(theme.selection))
                    .rounded_t(px(7.0))
                    .font_weight(FontWeight::MEDIUM)
            })
            .when(!top, |el| el.border_t_1().border_color(color(theme.border)))
            .children(cells.collect::<Vec<_>>())
    };
    div()
        .rounded(px(8.0))
        .border_1()
        .border_color(color(theme.border))
        .overflow_hidden()
        .text_size(px(12.5))
        .line_height(px(19.0))
        .child(line(0, head, true))
        .children(rows.iter().enumerate().map(|(i, r)| line(i + 1, r, false)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::DARK;

    fn plain(text: &str) -> Inline {
        let mut made = Inline::default();
        made.read(text, HighlightStyle::default(), DARK);
        made
    }

    fn marked(text: &str) -> Vec<String> {
        let made = plain(text);
        let marks = made.marks.iter();
        marks.map(|(at, _)| made.text[at.clone()].into()).collect()
    }

    fn item(depth: usize, mark: &str, text: &str) -> Block {
        Block::Item {
            depth,
            mark: mark.into(),
            text: text.into(),
        }
    }

    #[test]
    fn an_answer_is_split_into_blocks() {
        let text = "첫 줄\n둘째 줄\n\n## 결과\n- 하나\n  이어짐\n  - 안쪽\n1. 차례\n- [x] 함\n- [ ] 안 함\n\n> 인용\n> 둘\n---\n#태그";
        assert_eq!(
            parse(text),
            [
                Block::Text("첫 줄\n둘째 줄".into()),
                Block::Head(2, "결과".into()),
                item(0, "•", "하나\n이어짐"),
                item(1, "•", "안쪽"),
                item(0, "1.", "차례"),
                item(0, "☑", "함"),
                item(0, "☐", "안 함"),
                Block::Quote("인용\n둘".into()),
                Block::Rule,
                Block::Text("#태그".into()),
            ]
        );
    }

    #[test]
    fn tables_keep_bars_inside_code() {
        let text = "| 기준 | 방법 |\n|---|:--:|\n| 1. 열림 | `a | b` 실행 |\n| 짧음 |\n뒤의 글";
        let row = |a: &str, b: &str| vec![a.to_owned(), b.to_owned()];
        assert_eq!(
            parse(text),
            [
                Block::Table {
                    head: row("기준", "방법"),
                    rows: vec![row("1. 열림", "`a | b` 실행"), row("짧음", "")],
                },
                Block::Text("뒤의 글".into()),
            ]
        );
        // 나누는 줄이 없으면 표가 아니다.
        assert_eq!(parse("a | b"), [Block::Text("a | b".into())]);
    }

    #[test]
    fn code_keeps_its_text_even_when_not_closed() {
        let code = |lang: &str, code: &str| Block::Code {
            lang: lang.into(),
            code: code.into(),
        };
        assert_eq!(
            parse("설명\n```rust\nfn main() {}\n\n# 아님\n```\n끝\n  ```sh\n    echo hi"),
            [
                Block::Text("설명".into()),
                code("rust", "fn main() {}\n\n# 아님"),
                Block::Text("끝".into()),
                code("sh", "  echo hi"),
            ]
        );
    }

    #[test]
    fn marks_go_away_and_korean_endings_stay() {
        let made = plain("**확인함:**은 `check.sh`로 *직접* 봤고 ~~틀림~~ **`a`와 b**");
        assert_eq!(made.text, "확인함:은 check.sh로 직접 봤고 틀림 a와 b");
        assert_eq!(
            marked("**확인함:**은 `check.sh`로 *직접* 봤고"),
            ["확인함:", "check.sh", "직접"]
        );
    }

    #[test]
    fn what_is_not_a_mark_is_left_alone() {
        for text in [
            "2 * 3 * 4",
            "a*b*c",
            "snake_case_name",
            "**닫지 않음",
            "**",
            "`",
            "glob src/**/*.rs",
            "[대괄호] 뒤의 글",
            "~/Projects",
            "끝 \\",
            "** 띄움 **",
        ] {
            let made = plain(text);
            assert_eq!(made.text, text);
            assert!(made.marks.is_empty(), "{text}");
        }
        assert_eq!(plain("\\*별\\*").text, "*별*");
    }

    #[test]
    fn only_web_links_can_be_opened() {
        let made = plain(
            "[문서](https://a.dev/x)와 https://b.dev/y?z=1. 그리고 [열기](javascript:x), [main.rs](src/main.rs)",
        );
        assert_eq!(
            made.text,
            "문서와 https://b.dev/y?z=1. 그리고 열기 (javascript:x), main.rs"
        );
        let urls: Vec<_> = made.links.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(urls, ["https://a.dev/x", "https://b.dev/y?z=1"]);
        assert_eq!(&made.text[made.links[0].0.clone()], "문서");
    }

    #[test]
    fn marks_never_overlap_or_split_a_letter() {
        let text = "**가 `나` [다](https://a.dev) *라*** 마 😀**바**\n끝 __사__";
        for end in text.char_indices().map(|(i, _)| i) {
            let made = plain(&text[..end]);
            let mut last = 0;
            for (at, _) in &made.marks {
                assert!(at.start >= last && made.text.is_char_boundary(at.end));
                last = at.end;
            }
            parse(&text[..end]);
        }
    }

    #[test]
    fn code_highlights_cover_sql_rust_diff_and_utf8_safely() {
        let sql = "CREATE TABLE idempotency_keys (key TEXT PRIMARY KEY, count INT); -- 한글 주석";
        let marks = code_highlights("sql", sql, DARK);
        let tokens: Vec<&str> = marks.iter().map(|(r, _)| &sql[r.clone()]).collect();
        assert!(tokens.contains(&"CREATE"));
        assert!(tokens.contains(&"TABLE"));
        assert!(tokens.contains(&"TEXT"));
        assert!(tokens.contains(&"-- 한글 주석"));

        let rust = "pub fn total<'a>(n: u32) -> Option<String> { // 계산\n    println!(\"{n}\");\n    Some(\"가나다\".into())\n}";
        let marks = code_highlights("rust", rust, DARK);
        let mut last = 0;
        for (r, _) in &marks {
            assert!(r.start >= last && r.start < r.end);
            assert!(rust.is_char_boundary(r.start) && rust.is_char_boundary(r.end));
            last = r.end;
        }
        let tokens: Vec<&str> = marks.iter().map(|(r, _)| &rust[r.clone()]).collect();
        assert!(tokens.contains(&"pub"));
        assert!(tokens.contains(&"fn"));
        assert!(tokens.contains(&"Option"));
        assert!(tokens.contains(&"println!"));
        assert!(tokens.contains(&"\"가나다\""));

        let diff = "@@ -1,2 +1,2 @@\n-old\n+new";
        let diff_marks = code_highlights("diff", diff, DARK);
        assert_eq!(diff_marks.len(), 3);
    }
}
