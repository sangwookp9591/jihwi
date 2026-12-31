//! 입력줄 아래에 뜨는 한 줄. 급한 정도에 따라 색이 다르다.

use std::ops::Deref;

use crate::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    /// 한 일이나 하는 중인 일
    Info,
    /// 사람이 고르거나 고쳐야 할 것
    Need,
    /// 하지 못한 일
    Failed,
}

#[derive(Debug, Clone)]
pub(crate) struct Alert {
    text: String,
    level: Level,
}

impl Alert {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            level: Level::Info,
        }
    }

    pub fn failed(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            level: Level::Failed,
        }
    }

    /// 급한 정도는 그대로 두고 글만 바꾼다.
    pub fn reword(self, text: String) -> Self {
        Self { text, ..self }
    }

    /// 규칙에 걸린 것은 사람이 고칠 일이고, 파일이나 DB의 오류는 실패다.
    pub fn from_error(e: &anyhow::Error) -> Self {
        let text = format!("{e:#}");
        let told = e.is::<String>() || e.is::<&'static str>();
        match told && e.chain().count() == 1 {
            true => text.into(),
            false => Self::failed(text),
        }
    }

    pub fn ink(&self, theme: Theme) -> u32 {
        match self.level {
            Level::Info => theme.muted,
            Level::Need => theme.attention,
            Level::Failed => theme.danger,
        }
    }
}

impl From<String> for Alert {
    fn from(text: String) -> Self {
        Self {
            text,
            level: Level::Need,
        }
    }
}

impl From<&str> for Alert {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl Deref for Alert {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context as _, anyhow};

    use super::*;

    #[test]
    fn a_broken_rule_is_not_a_failure() {
        let level = |e: anyhow::Error| Alert::from_error(&e).level;
        let name = "이름";
        assert_eq!(level(anyhow!("이름을 적으세요")), Level::Need);
        assert_eq!(level(anyhow!("{name}이 겹침")), Level::Need);
        let io = || std::io::Error::other("디스크 오류");
        assert_eq!(level(io().into()), Level::Failed);
        let wrapped = Err::<(), _>(io()).context("저장하지 못함").unwrap_err();
        assert_eq!(level(wrapped), Level::Failed);
    }
}
