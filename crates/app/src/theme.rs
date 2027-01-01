//! 값의 근거는 docs/DESIGN.md에 있다.

use gpui::{Hsla, WindowAppearance, rgb};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub background: u32,
    pub panel: u32,
    /// 왼쪽 메뉴의 바탕
    pub sidebar: u32,
    /// 카드와 영역의 옅은 경계
    pub border: u32,
    /// 켜진 스위치
    pub accent: u32,
    pub done: u32,
    pub selection: u32,
    pub line: u32,
    pub text: u32,
    pub muted: u32,
    pub message: u32,
    pub attention: u32,
    /// 실패와 되돌릴 수 없는 일
    pub danger: u32,
    pub active: u32,
    /// 워크플로우의 단계 종류. 파란색(`message`)은 고치는 단계다.
    pub find: u32,
    pub choose: u32,
    pub command: u32,
}

pub const DARK: Theme = Theme {
    background: 0x131416,
    panel: 0x1b1c1f,
    sidebar: 0x0e0f10,
    border: 0x2a2c31,
    accent: 0x4c74e8,
    done: 0x15221a,
    selection: 0x25282e,
    line: 0x4a4e57,
    text: 0xe8e9eb,
    muted: 0x9a9da5,
    message: 0x7aa2f7,
    attention: 0xf5b342,
    danger: 0xf87171,
    active: 0x4ade80,
    find: 0xb8a1f8,
    choose: 0xf08fb8,
    command: 0x4fc7c9,
};

pub const LIGHT: Theme = Theme {
    background: 0xfdfdfd,
    panel: 0xffffff,
    sidebar: 0xf6f6f7,
    border: 0xe4e5e8,
    accent: 0x2a4fd0,
    done: 0xe8f5ec,
    selection: 0xe9ebee,
    line: 0xb4b8bf,
    text: 0x1b1c1f,
    muted: 0x5a5e66,
    message: 0x2f5fd0,
    attention: 0x925400,
    danger: 0xb42318,
    active: 0x116b32,
    find: 0x6a3dc2,
    choose: 0xa62a62,
    command: 0x0a656a,
};

impl Theme {
    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => DARK,
            WindowAppearance::Light | WindowAppearance::VibrantLight => LIGHT,
        }
    }
}

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// 세션 상태를 화면에서 구분하는 단위. 색과 모양을 함께 바꾼다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Attention,
    Active,
    Idle,
    Unknown,
}

pub fn tone(state: &str) -> Tone {
    match state {
        "waiting" | "blocked" => Tone::Attention,
        "busy" | "active" | "active?" | "working" | "running" | "canceling" => Tone::Active,
        "idle" => Tone::Idle,
        _ => Tone::Unknown,
    }
}

pub fn state_label(state: &str) -> &str {
    match state {
        "waiting" | "blocked" => "답을 기다림",
        "busy" | "active" | "working" | "running" => "작업 중",
        "active?" => "작업 중으로 추정",
        "idle" => "쉬는 중",
        "cut" => "멈춤, ↩로 이어 하기",
        "canceling" => "중단하는 중",
        "run" => "작업 묶음",
        "open" | "connected" => "열려 있음",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(hex: u32) -> f64 {
        let channel = |shift: u32| {
            let c = f64::from((hex >> shift) & 0xff) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_in_both_themes() {
        for theme in [DARK, LIGHT] {
            for surface in [
                theme.background,
                theme.panel,
                theme.sidebar,
                theme.done,
                theme.selection,
            ] {
                for ink in [
                    theme.text,
                    theme.muted,
                    theme.message,
                    theme.attention,
                    theme.danger,
                    theme.active,
                    theme.find,
                    theme.choose,
                    theme.command,
                ] {
                    let ratio = contrast(ink, surface);
                    assert!(ratio >= 4.5, "{ink:06x} on {surface:06x}: {ratio:.2}");
                }
            }
        }
    }
}
