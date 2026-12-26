//! Draws Markdown, code and changes of files.

use gpui::{
    AnyElement, App, ClipboardItem, ElementId, FontStyle, FontWeight, HighlightStyle,
    InteractiveElement, InteractiveText, IntoElement, ParentElement, RenderOnce, SharedString,
    StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText, UnderlineStyle, Window,
    div, px,
};
use oxigen_ui::{
    Button, Clickable, Divider, IconName, RADIUS, Sizable, Text, Theme, h_flex, v_flex,
};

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
pub fn markdown(id: impl Into<SharedString>, blocks: &[Block], cx: &App) -> AnyElement {
    let id = id.into();
    let blocks = blocks
        .iter()
        .enumerate()
        .map(|(ix, block)| draw(format!("{id}-{ix}").into(), block, cx));
    v_flex()
        .w_full()
        .min_w_0()
        .gap(px(10.))
        .children(blocks)
        .into_any_element()
}

fn draw(id: SharedString, block: &Block, cx: &App) -> AnyElement {
    let colors = Theme::get(cx).colors;
    match block {
        Block::Text(rich) => rich_text(id, rich, cx),
        Block::Heading(rich) => div()
            .pt_1()
            // audit: allow(raw-text-size) a heading in an answer is only a little larger than its text
            .text_size(px(15.))
            .line_height(px(21.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(rich_text(id, rich, cx))
            .into_any_element(),
        Block::Code { language, text } => {
            CodeBlock::new(id, language.clone(), text.clone()).into_any_element()
        }
        Block::List { first, items } => {
            let rows = items.iter().enumerate().map(|(ix, item)| {
                let mark = match first {
                    Some(first) => format!("{}.", first + ix as u64),
                    None => "•".to_owned(),
                };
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(markdown(format!("{id}-{ix}"), item, cx)),
                    )
            });
            v_flex().gap_1().children(rows).into_any_element()
        }
        Block::Quote(blocks) => div()
            .pl_3()
            .border_l_1()
            .border_color(colors.border_strong)
            .text_color(colors.text_muted)
            .child(markdown(id, blocks, cx))
            .into_any_element(),
        Block::Table { head, rows } => {
            let row = |name: String, cells: &[Rich]| {
                let cells = cells.iter().enumerate().map(|(ix, cell)| {
                    div().flex_1().min_w(px(60.)).child(rich_text(
                        format!("{name}-{ix}").into(),
                        cell,
                        cx,
                    ))
                });
                h_flex().items_start().gap_3().py(px(6.)).children(cells)
            };
            let head = row(format!("{id}-head"), head).font_weight(FontWeight::SEMIBOLD);
            let rows = rows.iter().enumerate().map(|(ix, cells)| {
                row(format!("{id}-{ix}"), cells)
                    .border_t_1()
                    .border_color(colors.border)
            });
            v_flex().child(head).children(rows).into_any_element()
        }
        Block::Rule => Divider::horizontal().into_any_element(),
    }
}

fn rich_text(id: SharedString, rich: &Rich, cx: &App) -> AnyElement {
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
    if rich.links.is_empty() {
        return text.into_any_element();
    }
    let (ranges, addresses): (Vec<_>, Vec<_>) = rich.links.iter().cloned().unzip();
    InteractiveText::new(id, text)
        .on_click(ranges, move |ix, _, cx| {
            // Other addresses could start programs.
            if let Some(address) = addresses.get(ix).filter(|address| is_web(address)) {
                cx.open_url(address);
            }
        })
        .into_any_element()
}

fn is_web(address: &str) -> bool {
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| address.starts_with(scheme))
}

/// Code with its language and a button that copies it.
#[derive(IntoElement)]
struct CodeBlock {
    id: SharedString,
    language: String,
    text: String,
}

impl CodeBlock {
    fn new(id: SharedString, language: String, text: String) -> Self {
        Self { id, language, text }
    }
}

impl RenderOnce for CodeBlock {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = Theme::get(cx).colors;
        let code = self.text.clone();
        let copy = Button::icon_only("copy", IconName::Copy, "Copy")
            .small()
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
            });
        v_flex()
            .id(self.id)
            .w_full()
            .rounded(RADIUS)
            .bg(colors.inset)
            .child(
                h_flex()
                    .pl_3()
                    .pr_1()
                    .pt_1()
                    .child(div().flex_1().child(Text::caption(self.language)))
                    .child(copy),
            )
            .child(code_text("code", self.text).px_3().pb_3())
    }
}

/// Lines of code that scroll sideways instead of wrapping.
pub fn code_text(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w_full()
        .overflow_x_scroll()
        .whitespace_nowrap()
        .font_family(CODE_FONT)
        // audit: allow(raw-text-size) the type ramp has no monospaced step
        .text_size(px(12.))
        .line_height(px(18.))
        .child(text.into())
}

/// The lines of a change, added and removed ones on their own color.
pub fn change(id: impl Into<ElementId>, diff: &str, cx: &App) -> AnyElement {
    let colors = Theme::get(cx).colors;
    let total = diff.lines().count();
    let rows = diff.lines().take(MAX_CHANGE_LINES).map(|line| {
        let row = div().min_w_full().px_3().child(match line {
            "" => " ".to_owned(),
            line => line.replace('\t', "    "),
        });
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
