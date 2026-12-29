//! 값의 근거는 docs/DESIGN.md에 있다.

use gpui::{Hsla, WindowAppearance, rgb};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub background: u32,
    pub panel: u32,
    pub done: u32,
    pub selection: u32,
    pub line: u32,
    pub text: u32,
    pub muted: u32,
    pub message: u32,
    pub attention: u32,
    pub active: u32,
}

pub const DARK: Theme = Theme {
    background: 0x101113,
    panel: 0x18191c,
    done: 0x15221a,
    selection: 0x25282e,
    line: 0x4a4e57,
    text: 0xe8e9eb,
    muted: 0x9a9da5,
    message: 0x7aa2f7,
    attention: 0xf5b342,
    active: 0x4ade80,
};

pub const LIGHT: Theme = Theme {
    background: 0xfafaf9,
    panel: 0xffffff,
    done: 0xe8f5ec,
    selection: 0xe9ebee,
    line: 0xb4b8bf,
    text: 0x1b1c1f,
    muted: 0x5a5e66,
    message: 0x2f5fd0,
    attention: 0x925400,
    active: 0x116b32,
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
        "busy" | "active" | "working" | "running" => "실행 중",
        "active?" => "실행 중으로 추정",
        "idle" => "쉬는 중",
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
            for surface in [theme.background, theme.panel, theme.done, theme.selection] {
                for ink in [
                    theme.text,
                    theme.muted,
                    theme.message,
                    theme.attention,
                    theme.active,
                ] {
                    let ratio = contrast(ink, surface);
                    assert!(ratio >= 4.5, "{ink:06x} on {surface:06x}: {ratio:.2}");
                }
            }
        }
    }
}
