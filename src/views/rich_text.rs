//! Draws Markdown, code and changes of files.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClipboardItem, ElementId, FontStyle, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    StrikethroughStyle, Styled, StyledText, UnderlineStyle, div, prelude::FluentBuilder as _, px,
};
use oxigen_ui::{
    Button, Clickable, Divider, IconName, RADIUS, RADIUS_CARD, Sizable, Text, Theme, h_flex, v_flex,
};

use super::selection::{NotSelecting, Pieces, SelectableText};
use crate::markdown::{Block, Emphasis, Rich};

/// Present on every installation of the system.
pub const CODE_FONT: &str = if cfg!(windows) {
    "Consolas"
} else if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "DejaVu Sans Mono"
};

/// Longer changes are shown in part.
const MAX_CHANGE_LINES: usize = 300;

/// Draws parsed Markdown. The id has to be unique in the window.
pub fn markdown(
    id: impl Into<SharedString>,
    blocks: &[Block],
    pieces: &Pieces,
    cx: &App,
) -> AnyElement {
    let id = id.into();
    let blocks = blocks
        .iter()
        .enumerate()
        .map(|(ix, block)| draw(format!("{id}-{ix}").into(), block, pieces, cx));
    v_flex()
        .w_full()
        .min_w_0()
        .gap(px(10.))
        .children(blocks)
        .into_any_element()
}

fn draw(id: SharedString, block: &Block, pieces: &Pieces, cx: &App) -> AnyElement {
    let colors = Theme::get(cx).colors;
    match block {
        Block::Text(rich) => rich_text(rich, pieces, cx).into_any_element(),
        Block::Heading(rich) => div()
            .pt_1()
            // audit: allow(raw-text-size) a heading in an answer is only a little larger than its text
            .text_size(px(15.))
            .line_height(px(21.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(rich_text(rich, pieces, cx))
            .into_any_element(),
        Block::Code { language, text } => {
            code_block(id, language.clone(), text.clone(), pieces, cx)
        }
        Block::List { first, items } => {
            let depth = pieces.depth.get();
            pieces.depth.set(depth + 1);
            let rows = items.iter().enumerate().map(|(ix, item)| {
                let mark = match first {
                    Some(first) => format!("{}.", first + ix as u64),
                    None => "•".to_owned(),
                };
                let copied = if first.is_some() { &mark } else { "-" };
                pieces.separate(format!("\n{}{copied} ", "  ".repeat(depth)));
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(16.))
                            .text_color(colors.text_muted)
                            .child(mark),
                    )
                    .child(div().flex_1().min_w_0().child(markdown(
                        format!("{id}-{ix}"),
                        item,
                        pieces,
                        cx,
                    )))
            });
            let list = v_flex().gap_1().children(rows).into_any_element();
            pieces.depth.set(depth);
            list
        }
        Block::Quote(blocks) => div()
            .pl_3()
            .border_l_1()
            .border_color(colors.border_strong)
            .text_color(colors.text_muted)
            .child(markdown(id, blocks, pieces, cx))
            .into_any_element(),
        Block::Table { head, rows } => {
            let row = |cells: &[Rich]| {
                let cells = cells.iter().enumerate().map(|(ix, cell)| {
                    pieces.separate(if ix == 0 { "\n" } else { "\t" });
                    let cell = rich_text(cell, pieces, cx);
                    div().flex_1().min_w(px(60.)).child(cell)
                });
                h_flex().items_start().gap_3().py(px(6.)).children(cells)
            };
            let head = row(head).font_weight(FontWeight::SEMIBOLD);
            let rows = rows
                .iter()
                .map(|cells| row(cells).border_t_1().border_color(colors.border));
            v_flex().child(head).children(rows).into_any_element()
        }
        Block::Rule => Divider::horizontal().into_any_element(),
    }
}

fn rich_text(rich: &Rich, pieces: &Pieces, cx: &App) -> SelectableText {
    let colors = Theme::get(cx).colors;
    let style = |emphasis: &Emphasis| HighlightStyle {
        color: emphasis.link.then_some(colors.accent),
        font_weight: emphasis.strong.then_some(FontWeight::SEMIBOLD),
        font_style: emphasis.italic.then_some(FontStyle::Italic),
        background_color: emphasis.code.then_some(colors.inset),
        underline: emphasis.link.then(|| UnderlineStyle {
            thickness: px(1.),
            ..UnderlineStyle::default()
        }),
        strikethrough: emphasis.struck.then(|| StrikethroughStyle {
            thickness: px(1.),
            ..StrikethroughStyle::default()
        }),
        fade_out: None,
    };
    let styles: Vec<_> = rich
        .spans
        .iter()
        .map(|(range, emphasis)| (range.clone(), style(emphasis)))
        .collect();
    let code = rich
        .spans
        .iter()
        .filter(|(_, emphasis)| emphasis.code)
        .map(|(range, _)| (range.clone(), CODE_FONT.into()));
    let text = StyledText::new(rich.text.clone())
        .with_highlights(styles)
        .with_font_family_overrides(code);
    // Other addresses could start programs.
    let links = rich.links.iter().filter(|(_, address)| is_web(address));
    pieces.styled(
        rich.text.clone().into(),
        text,
        Rc::new(links.cloned().collect()),
    )
}

fn is_web(address: &str) -> bool {
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| address.starts_with(scheme))
}

/// Code with its language and a button that copies it.
fn code_block(
    id: SharedString,
    language: String,
    text: String,
    pieces: &Pieces,
    cx: &App,
) -> AnyElement {
    let colors = Theme::get(cx).colors;
    let code = text.clone();
    let copy = Button::icon_only("copy", IconName::Copy, "Copy")
        .small()
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
        });
    v_flex()
        .id(id)
        .w_full()
        .rounded(RADIUS_CARD)
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .child(
            h_flex()
                .not_selecting()
                .pl_3()
                .pr_1()
                .py_1()
                .border_b_1()
                .border_color(colors.border)
                .child(div().flex_1().child(Text::caption(language)))
                .child(copy),
        )
        .child(code_text("code", text, pieces).p_3())
        .into_any_element()
}

/// Leaves the wheel to the chat instead of turning it into a move sideways.
fn sideways<E: Styled>(mut element: E) -> E {
    element.style().restrict_scroll_to_axis = Some(true);
    element
}

/// Lines of code that scroll sideways instead of wrapping.
pub fn code_text(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    pieces: &Pieces,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w_full()
        .overflow_x_scroll()
        .map(sideways)
        .whitespace_nowrap()
        .font_family(CODE_FONT)
        // audit: allow(raw-text-size) the type ramp has no monospaced step
        .text_size(px(12.))
        .line_height(px(18.))
        .child(pieces.plain(text))
}

/// The lines of a change, added and removed ones on their own color.
pub fn change(id: impl Into<ElementId>, diff: &str, pieces: &Pieces, cx: &App) -> AnyElement {
    let colors = Theme::get(cx).colors;
    let total = diff.lines().count();
    let rows = diff.lines().take(MAX_CHANGE_LINES).map(|line| {
        pieces.separate("\n");
        let row = div().min_w_full().px_3().child(pieces.plain(match line {
            "" => " ".to_owned(),
            line => line.replace('\t', "    "),
        }));
        match line.as_bytes().first() {
            Some(b'+') => row.bg(colors.success.opacity(0.13)),
            Some(b'-') => row.bg(colors.danger.opacity(0.13)),
            Some(b'@') => row.text_color(colors.text_muted),
            _ => row,
        }
    });
    let hidden = total.saturating_sub(MAX_CHANGE_LINES);
    let more = match hidden {
        0 => None,
        1 => Some("1 more line".to_owned()),
        hidden => Some(format!("{hidden} more lines")),
    };
    v_flex()
        .id(id)
        .w_full()
        .py_2()
        .rounded(RADIUS)
        .bg(colors.inset)
        .overflow_x_scroll()
        .map(sideways)
        .whitespace_nowrap()
        .font_family(CODE_FONT)
        // audit: allow(raw-text-size) the type ramp has no monospaced step
        .text_size(px(12.))
        .line_height(px(18.))
        .children(rows)
        .children(more.map(|more| div().px_3().text_color(colors.text_muted).child(more)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_open_only_web_pages_and_mail() {
        assert!(is_web("https://example.org") && is_web("mailto:a@example.org"));
        assert!(!is_web("file:///C:/Windows/system32/calc.exe") && !is_web("notes.md"));
    }
}
