//! Understands the Markdown that models write.

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(Rich),
    Heading(Rich),
    Code {
        language: String,
        text: String,
    },
    /// Numbered if there is a first number.
    List {
        first: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Table {
        head: Vec<Rich>,
        rows: Vec<Vec<Rich>>,
    },
    Rule,
}

/// Text with styles and links.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rich {
    pub text: String,
    /// In order and without gaps or overlaps.
    pub spans: Vec<(Range<usize>, Emphasis)>,
    pub links: Vec<(Range<usize>, String)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Emphasis {
    pub strong: bool,
    pub italic: bool,
    pub struck: bool,
    pub code: bool,
    pub link: bool,
}

pub fn parse(source: &str) -> Vec<Block> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    Reader {
        events: Parser::new_ext(source, options),
        emphasis: Emphasis::default(),
        link: None,
    }
    .blocks()
}

struct Reader<'a> {
    events: Parser<'a>,
    emphasis: Emphasis,
    /// Where the current link began and where it leads.
    link: Option<(usize, String)>,
}

impl Reader<'_> {
    /// Reads up to the end of the surrounding block.
    fn blocks(&mut self) -> Vec<Block> {
        let mut blocks = Vec::new();
        // Short list items contain text without a paragraph around it.
        let mut loose = Rich::default();
        while let Some(event) = self.events.next() {
            let block = match event {
                Event::Start(Tag::Paragraph) => Block::Text(self.rich()),
                Event::Start(Tag::Heading { .. }) => Block::Heading(self.rich()),
                Event::Start(Tag::CodeBlock(kind)) => self.code(kind),
                Event::Start(Tag::List(first)) => self.list(first),
                Event::Start(Tag::BlockQuote(_)) => Block::Quote(self.blocks()),
                Event::Start(Tag::Table(_)) => self.table(),
                Event::Rule => Block::Rule,
                Event::Start(Tag::HtmlBlock) | Event::End(TagEnd::HtmlBlock) => continue,
                Event::End(
                    TagEnd::Item | TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Table,
                ) => break,
                event => {
                    self.inline(event, &mut loose);
                    continue;
                }
            };
            flush(&mut loose, &mut blocks);
            blocks.push(block);
        }
        flush(&mut loose, &mut blocks);
        blocks
    }

    fn code(&mut self, kind: CodeBlockKind) -> Block {
        let language = match kind {
            CodeBlockKind::Fenced(info) => info.split_whitespace().next().map(str::to_owned),
            CodeBlockKind::Indented => None,
        };
        let mut text = String::new();
        for event in self.events.by_ref() {
            match event {
                Event::Text(piece) => text.push_str(&piece),
                Event::End(TagEnd::CodeBlock) => break,
                _ => {}
            }
        }
        text.truncate(text.trim_end().len());
        Block::Code {
            language: language.unwrap_or_default(),
            text,
        }
    }

    fn list(&mut self, first: Option<u64>) -> Block {
        let mut items = Vec::new();
        while let Some(Event::Start(Tag::Item)) = self.events.next() {
            items.push(self.blocks());
        }
        Block::List { first, items }
    }

    fn table(&mut self) -> Block {
        let mut rows = vec![Vec::new()];
        while let Some(event) = self.events.next() {
            match event {
                Event::Start(Tag::TableCell) => {
                    let cell = self.rich();
                    if let Some(row) = rows.last_mut() {
                        row.push(cell);
                    }
                }
                Event::Start(Tag::TableRow) => rows.push(Vec::new()),
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        let head = rows.remove(0);
        Block::Table { head, rows }
    }

    /// Reads text up to the end of its block.
    fn rich(&mut self) -> Rich {
        let mut rich = Rich::default();
        while let Some(event) = self.events.next() {
            if let Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::TableCell) = event {
                break;
            }
            self.inline(event, &mut rich);
        }
        rich
    }

    fn inline(&mut self, event: Event, rich: &mut Rich) {
        match event {
            Event::Start(Tag::Strong) => self.emphasis.strong = true,
            Event::End(TagEnd::Strong) => self.emphasis.strong = false,
            Event::Start(Tag::Emphasis) => self.emphasis.italic = true,
            Event::End(TagEnd::Emphasis) => self.emphasis.italic = false,
            Event::Start(Tag::Strikethrough) => self.emphasis.struck = true,
            Event::End(TagEnd::Strikethrough) => self.emphasis.struck = false,
            // Models pretend to embed a picture that the chat shows by itself.
            Event::Start(Tag::Image { dest_url, .. }) if dest_url.starts_with("data:") => {
                let _ = self
                    .events
                    .by_ref()
                    .find(|event| matches!(event, Event::End(TagEnd::Image)));
            }
            Event::Html(tag) | Event::InlineHtml(tag) if embeds_data(&tag) => {}
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                self.emphasis.link = true;
                self.link = Some((rich.text.len(), dest_url.into_string()));
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                self.emphasis.link = false;
                if let Some((start, address)) = self.link.take() {
                    rich.links.push((start..rich.text.len(), address));
                }
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                rich.push(&text, self.emphasis);
            }
            Event::Code(text) => rich.push(
                &text,
                Emphasis {
                    code: true,
                    ..self.emphasis
                },
            ),
            Event::SoftBreak => rich.push(" ", self.emphasis),
            Event::HardBreak => rich.push("\n", self.emphasis),
            Event::TaskListMarker(done) => {
                rich.push(if done { "[x] " } else { "[ ] " }, self.emphasis);
            }
            _ => {}
        }
    }
}

fn embeds_data(tag: &str) -> bool {
    let tag = tag.trim_start().to_ascii_lowercase();
    tag.starts_with("<img") && tag.contains("data:")
}

impl Rich {
    fn push(&mut self, text: &str, emphasis: Emphasis) {
        let start = self.text.len();
        self.text.push_str(text);
        match self.spans.last_mut() {
            Some((range, last)) if *last == emphasis => range.end = self.text.len(),
            _ => self.spans.push((start..self.text.len(), emphasis)),
        }
    }
}

fn flush(loose: &mut Rich, blocks: &mut Vec<Block>) {
    if !loose.text.is_empty() {
        blocks.push(Block::Text(std::mem::take(loose)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(block: &Block) -> &str {
        match block {
            Block::Text(rich) | Block::Heading(rich) => &rich.text,
            other => panic!("text was expected, not {other:?}"),
        }
    }

    #[test]
    fn styles_cover_the_text_without_gaps() {
        let blocks = parse("Zażółć **gęślą *jaźń*** `x` [here](https://a.example) 🙂");
        let Block::Text(rich) = &blocks[0] else {
            panic!("text was expected");
        };
        assert_eq!(rich.text, "Zażółć gęślą jaźń x here 🙂");
        let mut end = 0;
        for (range, _) in &rich.spans {
            assert_eq!(range.start, end);
            end = range.end;
        }
        assert_eq!(end, rich.text.len());
        let (range, address) = &rich.links[0];
        assert_eq!(
            (&rich.text[range.clone()], &**address),
            ("here", "https://a.example")
        );
    }

    #[test]
    fn lists_can_contain_code_and_other_lists() {
        let blocks = parse("3. One\n   - Inner\n4. Two\n\n   ```rust\n   fn a() {}\n   ```\n\nEnd");
        let Block::List { first, items } = &blocks[0] else {
            panic!("a list was expected");
        };
        assert_eq!((*first, items.len()), (Some(3), 2));
        assert_eq!(text(&items[0][0]), "One");
        assert!(matches!(&items[0][1], Block::List { first: None, .. }));
        let code = Block::Code {
            language: "rust".into(),
            text: "fn a() {}".into(),
        };
        assert_eq!(items[1][1], code);
        assert_eq!(text(&blocks[1]), "End");
    }

    #[test]
    fn tables_keep_their_rows() {
        let blocks = parse("| A | B |\n|---|---|\n| 1 | **2** |\n| 3 | 4 |\n");
        let Block::Table { head, rows } = &blocks[0] else {
            panic!("a table was expected");
        };
        assert_eq!(
            (&*head[1].text, &*rows[0][1].text, rows.len()),
            ("B", "2", 2)
        );
    }

    #[test]
    fn an_answer_can_be_drawn_at_every_moment() {
        let source =
            "# Ti\n\n> q *a\n\n- [ ] x\n  1. `y\n\n```py\nprint('ż')\n```\n|a|\n|-|\n|b|\n<b>h</b>";
        for (end, _) in source.char_indices() {
            parse(&source[..end]);
        }
        assert!(parse("").is_empty());
    }

    #[test]
    fn embedded_data_is_not_shown() {
        for source in [
            "A cat:\n\n<img src=\"data:image/png;base64,...\" />",
            "A cat:\n\n![cat](data:image/png;base64,AAAA)",
        ] {
            let blocks = parse(source);
            let words: String = blocks.iter().map(text).collect();
            assert_eq!(words, "A cat:");
        }
        assert_eq!(text(&parse("a <b>c</b>")[0]), "a <b>c</b>");
    }
}
