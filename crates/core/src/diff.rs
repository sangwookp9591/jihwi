//! `git diff`의 출력을 파일·줄 단위로 구조화한다.
//!
//! 합치기, PR 만들기, 세션 변경 확인 화면에서 색과 줄 번호가 있는 코드 diff를 그릴 때 쓴다.

use serde::{Deserialize, Serialize};

/// 한 번에 읽을 최대 파일 수
pub const MAX_FILES: usize = 40;
/// 파일 하나당 최대 줄 수
pub const MAX_LINES_PER_FILE: usize = 300;
/// 전체 최대 줄 수
pub const MAX_TOTAL_LINES: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffLineKind {
    Context,
    Add,
    Del,
    Hunk,
    Meta,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
    pub truncated: bool,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffBundle {
    pub files: Vec<FileDiff>,
    pub total_added: usize,
    pub total_removed: usize,
    /// 상한을 넘어 생략한 파일 수
    pub truncated_files: usize,
}

impl DiffBundle {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.truncated_files == 0
    }

    pub fn summary_line(&self) -> String {
        let count = self.files.len() + self.truncated_files;
        format!(
            "파일 {count}개 · +{} -{}",
            self.total_added, self.total_removed
        )
    }
}

/// 표준 unified diff(`git diff --no-color --src-prefix=a/ --dst-prefix=b/`)를 파싱한다.
pub fn parse_unified_diff(raw: &str) -> DiffBundle {
    let mut bundle = DiffBundle::default();
    let mut current: Option<FileDiff> = None;
    let mut old_line: u32 = 0;
    let mut new_line: u32 = 0;
    let mut total_lines: usize = 0;
    let mut in_hunk = false;

    let flush = |bundle: &mut DiffBundle, file: Option<FileDiff>| {
        if let Some(file) = file {
            bundle.total_added += file.added;
            bundle.total_removed += file.removed;
            if bundle.files.len() < MAX_FILES {
                bundle.files.push(file);
            } else {
                bundle.truncated_files += 1;
            }
        }
    };

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut bundle, current.take());
            in_hunk = false;
            old_line = 0;
            new_line = 0;
            let path = parse_git_header_path(rest);
            current = Some(FileDiff {
                path,
                added: 0,
                removed: 0,
                binary: false,
                truncated: false,
                lines: Vec::new(),
            });
            continue;
        }
        let Some(file) = current.as_mut() else {
            continue;
        };
        if let Some(to) = line.strip_prefix("rename to ") {
            file.path = to.trim().to_owned();
            continue;
        }
        if line.starts_with("Binary files ") || line == "GIT binary patch" {
            file.binary = true;
            in_hunk = false;
            continue;
        }
        if !in_hunk {
            if let Some(new_path) = line.strip_prefix("+++ ") {
                let cleaned = strip_prefix_path(new_path);
                if cleaned != "/dev/null" && !cleaned.is_empty() {
                    file.path = cleaned.to_owned();
                }
                continue;
            }
            if line.starts_with("--- ")
                || line.starts_with("index ")
                || line.starts_with("new file mode")
                || line.starts_with("deleted file mode")
                || line.starts_with("old mode")
                || line.starts_with("new mode")
                || line.starts_with("similarity index")
                || line.starts_with("rename from ")
            {
                continue;
            }
        }
        if line.starts_with("@@ ") {
            in_hunk = true;
            if let Some((o, n)) = parse_hunk_starts(line) {
                old_line = o;
                new_line = n;
            }
            push_line(
                file,
                &mut total_lines,
                DiffLine {
                    kind: DiffLineKind::Hunk,
                    old_no: None,
                    new_no: None,
                    text: line.to_owned(),
                },
            );
            continue;
        }
        if !in_hunk {
            continue;
        }
        if let Some(body) = line.strip_prefix('+') {
            file.added += 1;
            let no = new_line;
            new_line = new_line.saturating_add(1);
            push_line(
                file,
                &mut total_lines,
                DiffLine {
                    kind: DiffLineKind::Add,
                    old_no: None,
                    new_no: Some(no),
                    text: body.to_owned(),
                },
            );
        } else if let Some(body) = line.strip_prefix('-') {
            file.removed += 1;
            let no = old_line;
            old_line = old_line.saturating_add(1);
            push_line(
                file,
                &mut total_lines,
                DiffLine {
                    kind: DiffLineKind::Del,
                    old_no: Some(no),
                    new_no: None,
                    text: body.to_owned(),
                },
            );
        } else if let Some(body) = line.strip_prefix(' ') {
            let (o, n) = (old_line, new_line);
            old_line = old_line.saturating_add(1);
            new_line = new_line.saturating_add(1);
            push_line(
                file,
                &mut total_lines,
                DiffLine {
                    kind: DiffLineKind::Context,
                    old_no: Some(o),
                    new_no: Some(n),
                    text: body.to_owned(),
                },
            );
        } else if line.starts_with('\\') {
            push_line(
                file,
                &mut total_lines,
                DiffLine {
                    kind: DiffLineKind::Meta,
                    old_no: None,
                    new_no: None,
                    text: line.to_owned(),
                },
            );
        }
    }
    flush(&mut bundle, current.take());
    bundle
}

fn push_line(file: &mut FileDiff, total_lines: &mut usize, line: DiffLine) {
    if file.lines.len() >= MAX_LINES_PER_FILE || *total_lines >= MAX_TOTAL_LINES {
        file.truncated = true;
        return;
    }
    file.lines.push(line);
    *total_lines += 1;
}

fn parse_git_header_path(rest: &str) -> String {
    if let Some((_, right)) = rest.rsplit_once(" b/") {
        return right.trim_matches('"').to_owned();
    }
    rest.split_whitespace()
        .last()
        .map(strip_prefix_path)
        .unwrap_or_default()
        .to_owned()
}

fn strip_prefix_path(raw: &str) -> &str {
    let trimmed = raw.trim().trim_matches('"');
    trimmed
        .strip_prefix("b/")
        .or_else(|| trimmed.strip_prefix("a/"))
        .unwrap_or(trimmed)
}

fn parse_hunk_starts(header: &str) -> Option<(u32, u32)> {
    let inner = header.strip_prefix("@@ ")?;
    let (range_part, _) = inner.split_once(" @@")?;
    let mut parts = range_part.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let old_start = old.split(',').next()?.parse::<u32>().ok()?;
    let new_start = new.split(',').next()?.parse::<u32>().ok()?;
    Some((old_start, new_start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_file_unified_diff_with_line_numbers() {
        let raw = "\
diff --git a/src/cart.rs b/src/cart.rs
index 111..222 100644
--- a/src/cart.rs
+++ b/src/cart.rs
@@ -1,3 +1,4 @@
 pub fn total() -> u32 {
-    0
+    let discount = 10;
+    100 - discount
 }
diff --git a/assets/logo.png b/assets/logo.png
Binary files a/assets/logo.png and b/assets/logo.png differ
";
        let bundle = parse_unified_diff(raw);
        assert_eq!(bundle.files.len(), 2);
        assert_eq!(bundle.total_added, 2);
        assert_eq!(bundle.total_removed, 1);
        assert_eq!(bundle.summary_line(), "파일 2개 · +2 -1");

        let cart = &bundle.files[0];
        assert_eq!(cart.path, "src/cart.rs");
        assert_eq!(cart.added, 2);
        assert_eq!(cart.removed, 1);
        assert!(!cart.binary);
        assert_eq!(cart.lines.len(), 6);
        assert_eq!(cart.lines[0].kind, DiffLineKind::Hunk);
        assert_eq!(cart.lines[1].old_no, Some(1));
        assert_eq!(cart.lines[1].new_no, Some(1));
        assert_eq!(cart.lines[2].kind, DiffLineKind::Del);
        assert_eq!(cart.lines[2].old_no, Some(2));
        assert_eq!(cart.lines[2].new_no, None);
        assert_eq!(cart.lines[3].kind, DiffLineKind::Add);
        assert_eq!(cart.lines[3].old_no, None);
        assert_eq!(cart.lines[3].new_no, Some(2));
        assert_eq!(cart.lines[4].new_no, Some(3));
        assert_eq!(cart.lines[5].old_no, Some(3));
        assert_eq!(cart.lines[5].new_no, Some(4));

        let img = &bundle.files[1];
        assert_eq!(img.path, "assets/logo.png");
        assert!(img.binary);
    }

    #[test]
    fn handles_new_deleted_renamed_and_korean_paths() {
        let raw = "\
diff --git a/문서/옛.md b/문서/새 이름.md
similarity index 90%
rename from 문서/옛.md
rename to 문서/새 이름.md
--- a/문서/옛.md
+++ b/문서/새 이름.md
@@ -1 +1 @@
-옛 글
+새 글
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-사라짐
";
        let bundle = parse_unified_diff(raw);
        assert_eq!(bundle.files.len(), 2);
        assert_eq!(bundle.files[0].path, "문서/새 이름.md");
        assert_eq!(bundle.files[1].path, "gone.txt");
        assert_eq!(bundle.files[1].removed, 1);
    }

    #[test]
    fn caps_large_diffs_without_panicking() {
        let mut raw = String::from(
            "diff --git a/big.rs b/big.rs\n--- a/big.rs\n+++ b/big.rs\n@@ -0,0 +1,500 @@\n",
        );
        for i in 0..500 {
            raw.push_str(&format!("+let x{i} = {i};\n"));
        }
        let bundle = parse_unified_diff(&raw);
        assert_eq!(bundle.files.len(), 1);
        assert_eq!(bundle.files[0].added, 500);
        assert!(bundle.files[0].truncated);
        assert_eq!(bundle.files[0].lines.len(), MAX_LINES_PER_FILE);
    }

    #[test]
    fn empty_diff_is_empty() {
        let bundle = parse_unified_diff("");
        assert!(bundle.is_empty());
    }
}
