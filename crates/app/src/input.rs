//! 한 줄 입력. 한글처럼 조합하는 문자를 지원한다.
//!
//! GPUI 0.3.0의 `examples/input.rs`(Apache-2.0, Zed Industries)를 고쳐 썼다.
//! 라이선스 전문은 `licenses/GPUI-LICENSE-APACHE`에 있다.

use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    IndentAdjustment, KeyBinding, LayoutId, LineFragment, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine, SharedString, Style,
    TextRun, TruncateFrom, UTF16Selection, UnderlineStyle, Window, actions, div, fill, point,
    prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::{Theme, color};

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Newline,
        Paste,
        Cut,
        Copy
    ]
);

const MAX_VISIBLE_LINES: usize = 6;

pub fn bind(cx: &mut App) {
    let context = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("cmd-a", SelectAll, context),
        KeyBinding::new("shift-enter", Newline, context),
        KeyBinding::new("cmd-v", Paste, context),
        KeyBinding::new("cmd-c", Copy, context),
        KeyBinding::new("cmd-x", Cut, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
    ]);
}

fn line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push(start..idx);
            start = idx + 1;
        }
    }
    ranges.push(start..text.len());
    ranges
}

fn line_for_offset(ranges: &[Range<usize>], offset: usize) -> usize {
    ranges
        .iter()
        // 폭이 모자라 나눈 자리는 두 줄에 걸치므로 뒷줄로 본다.
        .rposition(|r| offset >= r.start)
        .unwrap_or(0)
}

/// 폭에 맞춰 나눈 줄. 여러 줄을 받지 않는 칸이면 줄바꿈 글자를 따로 보지 않는다.
fn wrapped(
    text: &str,
    multiline: bool,
    font: gpui::Font,
    size: Pixels,
    width: Pixels,
    window: &Window,
) -> Vec<Range<usize>> {
    let hard = match multiline {
        true => line_ranges(text),
        false => std::iter::once(0..text.len()).collect(),
    };
    if width <= size {
        return hard;
    }
    let mut wrapper = window.text_system().line_wrapper(font, size);
    let mut lines = Vec::with_capacity(hard.len());
    for line in hard {
        let mut from = line.start;
        let part = [LineFragment::text(&text[line.clone()])];
        for stop in wrapper.wrap_line(&part, width, IndentAdjustment::NoIndent) {
            let to = line.start + stop.ix;
            if to > from {
                lines.push(from..to);
                from = to;
            }
        }
        lines.push(from..line.end);
    }
    lines
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    theme: Theme,
    show_cursor: bool,
    multiline: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_lines: Vec<(Range<usize>, ShapedLine)>,
    last_line_height: Pixels,
    /// 폭에 맞춰 나눈 줄의 수
    rows: usize,
    /// 보이는 첫 줄. 커서가 밖으로 나갈 때만 움직인다.
    first_row: usize,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
}

impl TextInput {
    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            cx.propagate();
            return;
        }
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            cx.propagate();
            return;
        }
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            let ranges = line_ranges(&self.content);
            let idx = line_for_offset(&ranges, self.cursor_offset());
            self.move_to(ranges[idx].start, window, cx);
        } else {
            self.move_to(0, window, cx);
        }
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            let ranges = line_ranges(&self.content);
            let idx = line_for_offset(&ranges, self.cursor_offset());
            self.move_to(ranges[idx].end, window, cx);
        } else {
            self.move_to(self.content.len(), window, cx);
        }
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                window.play_system_bell();
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;

        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let normalized = if self.multiline {
                text.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                text.replace("\r\n", " ").replace(['\r', '\n'], " ")
            };
            self.replace_text_in_range(None, &normalized, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() || self.last_lines.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds.as_ref() else {
            return 0;
        };
        if position.y < bounds.top() {
            return self.last_lines.first().map_or(0, |(r, _)| r.start);
        }
        if position.y > bounds.bottom() {
            return self
                .last_lines
                .last()
                .map_or(self.content.len(), |(r, _)| self.end_of(r));
        }
        let line_h = f32::from(self.last_line_height).max(1.0);
        let row = ((f32::from(position.y - bounds.top()) / line_h).floor() as isize)
            .clamp(0, self.last_lines.len().saturating_sub(1) as isize) as usize;
        let (range, line) = &self.last_lines[row];
        (range.start + line.closest_index_for_x(position.x - bounds.left())).min(self.end_of(range))
    }

    /// 줄에서 커서를 둘 수 있는 끝. 폭 때문에 나눈 줄의 끝은 다음 줄의 처음이므로 한 글자 앞이다.
    fn end_of(&self, range: &Range<usize>) -> usize {
        let rest = self.content.get(range.end..).unwrap_or_default();
        let split = !rest.is_empty() && !rest.starts_with('\n');
        let line = self.content.get(range.clone()).unwrap_or_default();
        match line.grapheme_indices(true).next_back() {
            Some((at, _)) if split => range.start + at,
            _ => range.end,
        }
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: "".into(),
            theme: crate::theme::DARK,
            show_cursor: true,
            multiline: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_line_height: px(24.0),
            rows: 1,
            first_row: 0,
            last_bounds: None,
            is_selecting: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn line_count(&self) -> usize {
        let hard = match self.multiline {
            true => self.content.split('\n').count(),
            false => 1,
        };
        // 비운 뒤 다시 그리기 전에는 예전 줄 수가 남아 있다.
        match self.content.is_empty() {
            true => 1,
            false => hard.max(self.rows),
        }
    }

    /// 그리기 직전에 부모가 부르므로 다시 그리기를 요청하지 않는다.
    pub fn dress(&mut self, placeholder: String, theme: Theme) {
        self.placeholder = placeholder.into();
        self.theme = theme;
    }

    /// 읽기 전용 입력줄에서는 커서를 숨긴다.
    pub fn set_show_cursor(&mut self, show: bool) {
        self.show_cursor = show;
    }

    pub fn set_multiline(&mut self, multiline: bool) {
        self.multiline = multiline;
    }

    pub fn set_text(&mut self, text: &str, window: &Window, cx: &mut Context<Self>) {
        self.clear(window, cx);
        self.content = text.to_owned().into();
        self.selected_range = text.len()..text.len();
    }

    pub fn clear(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_lines.clear();
        self.is_selecting = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;

        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.last_lines.is_empty() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        let (row, (line_range, line)) = self
            .last_lines
            .iter()
            .enumerate()
            .rfind(|(_, (r, _))| range.start >= r.start && range.start <= r.end)?;
        let top = bounds.top() + self.last_line_height * row as f32;
        let bottom = top + self.last_line_height;
        let start = range.start.saturating_sub(line_range.start);
        let end = range
            .end
            .min(line_range.end)
            .saturating_sub(line_range.start);
        Some(Bounds::from_corners(
            point(bounds.left() + line.x_for_index(start), top),
            point(bounds.left() + line.x_for_index(end), bottom),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        if self.last_lines.is_empty() {
            return None;
        }
        let line_h = f32::from(self.last_line_height).max(1.0);
        let row = ((f32::from(line_point.y) / line_h).floor() as isize)
            .clamp(0, self.last_lines.len().saturating_sub(1) as isize) as usize;
        let (range, line) = &self.last_lines[row];
        let utf8_index = range.start + line.closest_index_for_x(line_point.x);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<(Range<usize>, ShapedLine)>,
    line_height: Pixels,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    rows: usize,
    first_row: usize,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let input = self.input.read(cx);
        let (content, multiline) = (input.content.clone(), input.multiline);
        let text = window.text_style();
        let size = text.font_size.to_pixels(window.rem_size());
        let line = window.line_height();
        let layout = window.request_measured_layout(style, move |known, space, window, _| {
            let width = known.width.or(match space.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let count = width.map_or(1, |width| {
                wrapped(&content, multiline, text.font(), size, width, window).len()
            });
            gpui::size(
                width.unwrap_or_default(),
                line * count.clamp(1, MAX_VISIBLE_LINES) as f32,
            )
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor_offset = input.cursor_offset();
        let show_cursor = input.show_cursor;
        let first_row = input.first_row;
        let multiline = input.multiline;
        let marked_range = input.marked_range.clone();
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let text_color = if content.is_empty() {
            color(input.theme.muted)
        } else {
            style.color
        };
        let display_text = if content.is_empty() {
            input.placeholder.clone()
        } else {
            content.clone()
        };
        let theme_message = input.theme.message;
        let theme_text = input.theme.text;

        let all_ranges = if !content.is_empty() {
            wrapped(
                &display_text,
                multiline,
                style.font(),
                font_size,
                bounds.size.width,
                window,
            )
        } else {
            std::iter::once(0..display_text.len()).collect()
        };
        let cursor_line = if content.is_empty() {
            0
        } else {
            line_for_offset(&all_ranges, cursor_offset)
        };
        let visible_count = all_ranges.len().min(MAX_VISIBLE_LINES);
        let first_line = first_row
            .max((cursor_line + 1).saturating_sub(visible_count))
            .min(cursor_line)
            .min(all_ranges.len().saturating_sub(visible_count));
        let visible_ranges = &all_ranges[first_line..first_line + visible_count];

        let mut lines = Vec::with_capacity(visible_ranges.len());
        let mut selections = Vec::new();
        let mut cursor = None;

        for (row, range) in visible_ranges.iter().enumerate() {
            let text_slice: SharedString = display_text[range.clone()].to_owned().into();
            let base_run = TextRun {
                len: text_slice.len(),
                font: style.font(),
                color: text_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = if let Some(marked) = marked_range.as_ref()
                && !content.is_empty()
                && marked.start < range.end
                && marked.end > range.start
            {
                let m_start = marked.start.max(range.start) - range.start;
                let m_end = marked.end.min(range.end) - range.start;
                vec![
                    TextRun {
                        len: m_start,
                        ..base_run.clone()
                    },
                    TextRun {
                        len: m_end - m_start,
                        underline: Some(UnderlineStyle {
                            color: Some(base_run.color),
                            thickness: px(1.0),
                            wavy: false,
                        }),
                        ..base_run.clone()
                    },
                    TextRun {
                        len: text_slice.len() - m_end,
                        ..base_run
                    },
                ]
                .into_iter()
                .filter(|r| r.len > 0)
                .collect()
            } else {
                vec![base_run]
            };
            // 안내 글은 줄을 바꾸지 않으므로 칸보다 길면 끝을 줄인다.
            let (text_slice, runs) = match content.is_empty() {
                true => {
                    let mut wrapper = window.text_system().line_wrapper(style.font(), font_size);
                    let width = bounds.size.width;
                    let (text, runs) =
                        wrapper.truncate_line(text_slice, width, "…", &runs, TruncateFrom::End);
                    (text, runs.into_owned())
                }
                false => (text_slice, runs),
            };

            let shaped = window
                .text_system()
                .shape_line(text_slice, font_size, &runs, None);
            let top = bounds.top() + line_height * row as f32;
            let bottom = top + line_height;

            if !selected_range.is_empty() && !content.is_empty() {
                let s_start = selected_range.start.max(range.start);
                let s_end = selected_range.end.min(range.end);
                if s_start < s_end
                    || (s_start == s_end
                        && selected_range.start <= range.start
                        && selected_range.end >= range.end)
                {
                    let x1 = shaped.x_for_index(s_start.saturating_sub(range.start));
                    let x2 = shaped.x_for_index(s_end.saturating_sub(range.start));
                    let width_end = if x2 == x1 { x1 + px(6.0) } else { x2 };
                    selections.push(fill(
                        Bounds::from_corners(
                            point(bounds.left() + x1, top),
                            point(bounds.left() + width_end, bottom),
                        ),
                        color(theme_message).opacity(0.3),
                    ));
                }
            } else if show_cursor && (first_line + row == cursor_line) {
                let local_cursor = if content.is_empty() {
                    0
                } else {
                    cursor_offset.saturating_sub(range.start).min(range.len())
                };
                let cursor_pos = shaped.x_for_index(local_cursor);
                cursor = Some(fill(
                    Bounds::new(
                        point(bounds.left() + cursor_pos, top),
                        size(px(1.5), bottom - top),
                    ),
                    color(theme_text),
                ));
            }
            lines.push((range.clone(), shaped));
        }

        PrepaintState {
            lines,
            line_height,
            cursor,
            selections,
            rows: all_ranges.len(),
            first_row: first_line,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        for selection in prepaint.selections.drain(..) {
            window.paint_quad(selection);
        }
        let line_height = prepaint.line_height;
        let lines = std::mem::take(&mut prepaint.lines);
        for (row, (_, line)) in lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + line_height * row as f32);
            line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx)
                .unwrap();
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        let rows = prepaint.rows;
        let first_row = prepaint.first_row;
        self.input.update(cx, |input, cx| {
            // 입력줄만큼 자리를 비우는 바깥이 새 높이로 다시 그리게 한다.
            // 그리는 중에는 알려도 다시 그리지 않으므로 끝난 뒤로 미룬다.
            if std::mem::replace(&mut input.rows, rows) != rows {
                let input = cx.entity();
                cx.defer(move |cx| input.update(cx, |_, cx| cx.notify()));
            }
            input.first_row = first_row;
            input.last_lines = lines;
            input.last_line_height = line_height;
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .w_full()
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    async fn a_long_placeholder_stays_inside_the_field(cx: &mut TestAppContext) {
        cx.update(bind);
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    gpui::AppContext::new(cx, |cx| {
                        let mut input = TextInput::new(cx);
                        input.placeholder = "이슈 번호와 내용을 적습니다. ".repeat(40).into();
                        input
                    })
                })
            })
            .await
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |input, _, _| {
                let width = input.last_bounds.unwrap().size.width;
                let line = &input.last_lines[0].1;
                assert!(line.width() <= width, "{:?} > {width:?}", line.width());
                assert!(line.text.ends_with('…'), "{}", line.text);
            })
            .unwrap();
    }

    #[gpui::test]
    async fn multiline_korean_ime_composes_and_reports_line_bounds(cx: &mut TestAppContext) {
        cx.update(bind);
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    gpui::AppContext::new(cx, |cx| {
                        let mut input = TextInput::new(cx);
                        input.set_multiline(true);
                        input
                    })
                })
            })
            .await
            .unwrap();
        let entity = window.root(cx).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let handle = entity.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();

        entity.update_in(&mut cx, |input, window, cx| {
            input.replace_and_mark_text_in_range(None, "ㅎ", None, window, cx);
            assert_eq!(input.text(), "ㅎ");
            assert_eq!(input.marked_text_range(window, cx), Some(0..1));
            input.replace_and_mark_text_in_range(None, "한", None, window, cx);
            assert_eq!(input.text(), "한");
            input.replace_text_in_range(None, "한글", window, cx);
            assert_eq!(input.text(), "한글");
            assert_eq!(input.marked_text_range(window, cx), None);
        });
        cx.run_until_parked();

        entity.update_in(&mut cx, |input, window, cx| {
            input.replace_text_in_range(None, "\n", window, cx);
            input.replace_and_mark_text_in_range(None, "테", None, window, cx);
            assert_eq!(input.text(), "한글\n테");
            assert_eq!(input.line_count(), 2);
            assert_eq!(input.marked_text_range(window, cx), Some(3..4));
        });
        cx.run_until_parked();

        let (bounds, line1, line2) = entity.update_in(&mut cx, |input, window, cx| {
            let bounds = input.last_bounds.unwrap();
            let line1 = input.bounds_for_range(0..2, bounds, window, cx);
            let line2 = input.bounds_for_range(3..4, bounds, window, cx);
            (bounds, line1, line2)
        });
        assert!(line1.is_some(), "line 1 bounds missing");
        assert!(line2.is_some(), "line 2 bounds missing");
        assert!(
            line2.unwrap().origin.y > line1.unwrap().origin.y,
            "line 2 IME bounds should sit below line 1: bounds={bounds:?} line1={line1:?} line2={line2:?}"
        );

        entity.update_in(&mut cx, |input, window, cx| {
            input.replace_text_in_range(None, "테스트", window, cx);
            assert_eq!(input.text(), "한글\n테스트");
            assert_eq!(input.marked_text_range(window, cx), None);
            input.home(&Home, window, cx);
            assert_eq!(input.cursor_offset(), "한글\n".len());
            input.end(&End, window, cx);
            assert_eq!(input.cursor_offset(), "한글\n테스트".len());
        });
    }

    #[gpui::test]
    async fn a_long_line_folds_to_the_width(cx: &mut TestAppContext) {
        cx.update(bind);
        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    gpui::AppContext::new(cx, TextInput::new)
                })
            })
            .await
            .unwrap();
        let entity = window.root(cx).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let long = "긴 지침을 적는다 ".repeat(60);
        entity.update_in(&mut cx, |input, window, cx| {
            input.set_text(&long, window, cx)
        });
        cx.run_until_parked();
        entity.update_in(&mut cx, |input, window, cx| {
            let bounds = input.last_bounds.unwrap();
            assert!(input.line_count() > 1);
            assert_eq!(
                input.last_lines.last().unwrap().0.end,
                long.len(),
                "커서가 있는 끝이 보인다"
            );
            for (range, line) in &input.last_lines {
                assert!(line.width() <= bounds.size.width + px(8.0), "{range:?}");
            }
            // 나눈 자리는 다음 줄의 처음이다.
            let next = input.last_lines[1].0.start;
            let at = input.offset_to_utf16(next);
            let spot = input.bounds_for_range(at..at, bounds, window, cx).unwrap();
            assert_eq!(spot.left(), bounds.left());
        });
    }
}
