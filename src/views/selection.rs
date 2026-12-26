//! Selecting text across the messages of a chat.
//!
//! A message consists of many pieces of text, and only the visible messages
//! are drawn. Each piece therefore reports its text when it is created and its
//! place on the screen when it is painted.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::Rc,
};

use gpui::{
    App, Bounds, CursorStyle, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, InteractiveElement, LayoutId, MouseButton, Pixels, Point, SharedString,
    StyledText, TextLayout, Window, fill, point, px,
};
use oxigen_ui::Theme;

/// A position in the text of the chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Spot {
    row: usize,
    piece: usize,
    index: usize,
}

struct Written {
    /// What separates the piece from the one before when it is copied.
    before: String,
    text: SharedString,
}

struct Painted {
    row: usize,
    piece: usize,
    layout: TextLayout,
    /// The part that is not cut off.
    bounds: Bounds<Pixels>,
    links: Links,
}

pub type Links = Rc<Vec<(Range<usize>, String)>>;

#[derive(Default)]
pub struct Selection {
    anchor: Option<Spot>,
    head: Option<Spot>,
    dragging: bool,
    written: HashMap<usize, Vec<Written>>,
    painted: Vec<Painted>,
}

impl Selection {
    pub fn clear(&mut self) {
        self.anchor = None;
        self.head = None;
        self.dragging = false;
    }

    /// Forgets where the text was, right before it is painted again.
    pub fn begin_frame(&mut self) {
        self.painted.clear();
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    pub fn is_empty(&self) -> bool {
        self.ends().is_none()
    }

    /// Starts a selection. Two clicks select a word and three a paragraph.
    pub fn press(&mut self, position: Point<Pixels>, clicks: usize, extend: bool) {
        let Some((spot, _)) = self.locate(position) else {
            return self.clear();
        };
        if extend && self.anchor.is_some() {
            self.head = Some(spot);
            self.dragging = true;
            return;
        }
        let text = self.text_at(spot);
        let range = match clicks {
            0 | 1 => spot.index..spot.index,
            2 => word_at(&text, spot.index),
            _ => 0..text.len(),
        };
        let at = |index| Some(Spot { index, ..spot });
        self.anchor = at(range.start);
        self.head = at(range.end);
        self.dragging = clicks < 2;
    }

    pub fn drag(&mut self, position: Point<Pixels>) {
        // The pointer can move again before the next frame.
        if !self.dragging {
            return;
        }
        if let Some((spot, _)) = self.locate(position) {
            self.head = Some(spot);
        }
    }

    /// Ends dragging. Returns the link that was clicked.
    pub fn release(&mut self, position: Point<Pixels>) -> Option<String> {
        if !std::mem::take(&mut self.dragging) {
            return None;
        }
        let (spot, link) = self.locate(position)?;
        self.head = Some(spot);
        link.filter(|_| self.is_empty())
    }

    pub fn select_all(&mut self, rows: usize) {
        let spot = |row, end| {
            Some(Spot {
                row,
                piece: end,
                index: end,
            })
        };
        self.anchor = spot(0, 0);
        self.head = spot(rows.saturating_sub(1), usize::MAX);
    }

    /// The selected text. `unseen` gives the text of a row that was never drawn.
    pub fn text(&self, unseen: impl Fn(usize) -> String) -> Option<String> {
        let (start, end) = self.ends()?;
        let mut copy = String::new();
        for row in start.row..=end.row {
            let Some(pieces) = self.written.get(&row) else {
                let text = unseen(row);
                if !copy.is_empty() && !text.is_empty() {
                    copy.push_str("\n\n");
                }
                copy.push_str(&text);
                continue;
            };
            for (piece, written) in pieces.iter().enumerate() {
                let Some(range) = self.range(row, piece, &written.text) else {
                    continue;
                };
                if !copy.is_empty() {
                    copy.push_str(&written.before);
                }
                copy.push_str(&written.text[range]);
            }
        }
        (!copy.is_empty()).then_some(copy)
    }

    fn ends(&self) -> Option<(Spot, Spot)> {
        let (anchor, head) = (self.anchor?, self.head?);
        (anchor != head).then(|| (anchor.min(head), anchor.max(head)))
    }

    /// The selected part of one piece.
    fn range(&self, row: usize, piece: usize, text: &str) -> Option<Range<usize>> {
        let (start, end) = self.ends()?;
        let place = (row, piece);
        if place < (start.row, start.piece) || place > (end.row, end.piece) {
            return None;
        }
        // The text may have changed since, while the answer was still growing.
        let from = match place == (start.row, start.piece) {
            true => text.floor_char_boundary(start.index),
            false => 0,
        };
        let to = match place == (end.row, end.piece) {
            true => text.floor_char_boundary(end.index),
            false => text.len(),
        };
        (from < to).then_some(from..to)
    }

    fn text_at(&self, spot: Spot) -> SharedString {
        let row = self.written.get(&spot.row);
        let written = row.and_then(|row| row.get(spot.piece));
        written.map(|w| w.text.clone()).unwrap_or_default()
    }

    /// The text that is nearest to a point, and the link exactly below it.
    fn locate(&self, position: Point<Pixels>) -> Option<(Spot, Option<String>)> {
        let outside = |from: Pixels, to: Pixels, at: Pixels| (from - at).max(at - to).max(px(0.));
        let distance = |piece: &&Painted| {
            let bounds = piece.bounds;
            (
                outside(bounds.top(), bounds.bottom(), position.y),
                outside(bounds.left(), bounds.right(), position.x),
            )
        };
        let nearest = self.painted.iter().min_by(|a, b| {
            let (a, b) = (distance(a), distance(b));
            a.0.cmp(&b.0).then(a.1.cmp(&b.1))
        })?;
        let hit = nearest.layout.index_for_position(position);
        let link = hit.ok().filter(|_| nearest.bounds.contains(&position));
        let link = link.and_then(|index| nearest.link(index));
        let (Ok(index) | Err(index)) = hit;
        let spot = Spot {
            row: nearest.row,
            piece: nearest.piece,
            index,
        };
        Some((spot, link))
    }
}

impl Painted {
    fn link(&self, index: usize) -> Option<String> {
        let link = self.links.iter().find(|(range, _)| range.contains(&index));
        link.map(|(_, address)| address.clone())
    }
}

/// The word around an index, or the single sign there.
fn word_at(text: &str, index: usize) -> Range<usize> {
    let index = text.floor_char_boundary(index);
    let in_word = |sign: &char| sign.is_alphanumeric() || *sign == '_';
    let length = |signs: &mut dyn Iterator<Item = char>| -> usize {
        signs.take_while(in_word).map(char::len_utf8).sum()
    };
    let start = index - length(&mut text[..index].chars().rev());
    let end = index + length(&mut text[index..].chars());
    match start == end {
        true => index..index + text[index..].chars().next().map_or(0, char::len_utf8),
        false => start..end,
    }
}

/// Creates the texts of one row, in the order in which they are read.
pub struct Pieces {
    row: usize,
    selection: Rc<RefCell<Selection>>,
    before: RefCell<Option<String>>,
    /// How deep the current list is inside of others.
    pub depth: Cell<usize>,
}

impl Pieces {
    pub fn new(row: usize, selection: Rc<RefCell<Selection>>) -> Self {
        selection.borrow_mut().written.insert(row, Vec::new());
        Self {
            row,
            selection,
            before: RefCell::default(),
            depth: Cell::new(0),
        }
    }

    /// Sets what separates the next text from the last one in a copy. Without
    /// it, that is an empty line.
    pub fn separate(&self, before: impl Into<String>) {
        self.before.replace(Some(before.into()));
    }

    pub fn plain(&self, text: impl Into<SharedString>) -> SelectableText {
        let text = text.into();
        self.styled(text.clone(), StyledText::new(text), Links::default())
    }

    pub fn styled(&self, text: SharedString, styled: StyledText, links: Links) -> SelectableText {
        let before = self.before.take().unwrap_or_else(|| "\n\n".to_owned());
        let mut selection = self.selection.borrow_mut();
        let row = selection.written.entry(self.row).or_default();
        let piece = row.len();
        row.push(Written {
            before,
            text: text.clone(),
        });
        SelectableText {
            row: self.row,
            piece,
            text,
            styled,
            links,
            selection: self.selection.clone(),
        }
    }
}

pub struct SelectableText {
    row: usize,
    piece: usize,
    text: SharedString,
    styled: StyledText,
    links: Links,
    selection: Rc<RefCell<Selection>>,
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.styled.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.styled
            .prepaint(id, inspector, bounds, layout, window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.styled
            .paint(id, inspector, bounds, layout, &mut (), window, cx);
        let visible = bounds.intersect(&window.content_mask().bounds);
        if visible.is_empty() {
            return;
        }
        let painted = Painted {
            row: self.row,
            piece: self.piece,
            layout: self.styled.layout().clone(),
            bounds: visible,
            links: self.links.clone(),
        };
        let pointer = window.mouse_position();
        let hovered = painted.layout.index_for_position(pointer).ok();
        let link = hovered.and_then(|index| painted.link(index));
        let cursor = match link {
            Some(_) => CursorStyle::PointingHand,
            None => CursorStyle::IBeam,
        };
        window.set_cursor_style(cursor, hitbox);

        let mut selection = self.selection.borrow_mut();
        if let Some(range) = selection.range(self.row, self.piece, &self.text) {
            // The same color as in text fields.
            let color = Theme::get(cx).colors.accent.opacity(0.28);
            for area in areas(&painted.layout, range) {
                window.paint_quad(fill(area, color));
            }
        }
        selection.painted.push(painted);
    }
}

/// The rectangles behind a part of a text: the first line, the lines between
/// and the last line.
fn areas(layout: &TextLayout, range: Range<usize>) -> Vec<Bounds<Pixels>> {
    let ends = layout
        .position_for_index(range.start)
        .zip(layout.position_for_index(range.end));
    let Some((from, to)) = ends else {
        return Vec::new();
    };
    let (bounds, height) = (layout.bounds(), layout.line_height());
    if from.y == to.y {
        return vec![Bounds::from_corners(from, point(to.x, to.y + height))];
    }
    let first = Bounds::from_corners(from, point(bounds.right(), from.y + height));
    let last = Bounds::from_corners(point(bounds.left(), to.y), point(to.x, to.y + height));
    let between = Bounds::from_corners(
        point(bounds.left(), from.y + height),
        point(bounds.right(), to.y),
    );
    match between.size.height > px(0.) {
        true => vec![first, between, last],
        false => vec![first, last],
    }
}

/// For controls between the messages: pressing them selects no text.
pub trait NotSelecting: InteractiveElement + Sized {
    fn not_selecting(self) -> Self {
        self.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }
}

impl<E: InteractiveElement> NotSelecting for E {}

#[cfg(test)]
mod tests {
    use super::*;

    fn selected(from: (usize, usize, usize), to: (usize, usize, usize)) -> Option<String> {
        let selection = Rc::new(RefCell::new(Selection::default()));
        let first = Pieces::new(0, selection.clone());
        first.plain("Żółw idzie");
        first.separate("\n- ");
        first.plain("one");
        Pieces::new(2, selection.clone()).plain("last");
        let spot = |(row, piece, index)| Some(Spot { row, piece, index });
        let mut selection = selection.borrow_mut();
        selection.anchor = spot(from);
        selection.head = spot(to);
        selection.text(|row| format!("row {row}"))
    }

    #[test]
    fn a_copy_joins_the_pieces_in_both_directions() {
        let all = "idzie\n- one\n\nrow 1\n\nla";
        assert_eq!(selected((0, 0, 8), (2, 0, 2)).as_deref(), Some(all));
        assert_eq!(selected((2, 0, 2), (0, 0, 8)).as_deref(), Some(all));
        assert_eq!(selected((0, 1, 1), (0, 1, 1)), None);
    }

    #[test]
    fn positions_inside_of_a_letter_are_safe() {
        assert_eq!(selected((0, 0, 1), (0, 0, 3)).as_deref(), Some("Ż"));
    }

    #[test]
    fn words_end_at_other_signs() {
        assert_eq!(word_at("let żółw_2 = 1;", 6), 4..14 - 1);
        assert_eq!(word_at("a = b", 2), 2..3);
        assert_eq!(word_at("", 0), 0..0);
    }
}
