//! The chats in the sidebar. Its own items have no room for a menu.

use gpui::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Pixels, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, div, prelude::*, px,
};
use oxigen_ui::{
    Button, ContextMenu, Icon, IconName, InteractiveExt, Menu, MenuButton, PopoverTrigger, RADIUS,
    ScrollArea, Sizable, TITLE_BAR_HEIGHT, Text, Theme, h_flex, v_flex,
};

/// The element group of a row and its button.
const ROW: &str = "chat-row";
/// The space that the sidebar leaves beside its rows.
const SIDE: Pixels = px(9.);
/// The one row at the bottom of the sidebar with its padding, the space above it,
/// and all borders.
const FOOTER: Pixels = px(63.);

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A row that looks like an item of the sidebar.
#[derive(IntoElement)]
pub struct ChatRow {
    id: ElementId,
    icon: IconName,
    label: SharedString,
    selected: bool,
    menu: Option<Menu>,
    on_click: OnClick,
}

impl ChatRow {
    pub fn new(
        id: impl Into<ElementId>,
        icon: IconName,
        label: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            selected: false,
            menu: None,
            on_click: Box::new(on_click),
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Opens with the button at the end of the row, or with a right click.
    pub fn menu(mut self, menu: Menu) -> Self {
        self.menu = Some(menu);
        self
    }
}

impl RenderOnce for ChatRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = Theme::get(cx).colors;
        let icon = Icon::new(self.icon)
            .size(px(16.))
            .filled(self.selected)
            .color(match self.selected {
                true => colors.accent,
                false => colors.text_muted,
            });
        let more = self.menu.clone().map(|menu| {
            let trigger = More {
                shown: self.selected,
            };
            MenuButton::new("more-menu", trigger, menu).align_end()
        });
        let row = h_flex()
            .id("row")
            .group(ROW)
            .role(Role::Link)
            .aria_label(self.label.clone())
            .aria_selected(self.selected)
            .h(px(34.))
            .pl(px(10.))
            .pr(px(4.))
            .gap(px(10.))
            .rounded(RADIUS)
            .whitespace_nowrap()
            .map(|row| match self.selected {
                true => row.bg(colors.active).font_weight(FontWeight::MEDIUM),
                false => row.hover(|style| style.bg(colors.hover)),
            })
            .interactive(cx)
            .on_click(self.on_click)
            .child(icon)
            .child(div().flex_1().min_w_0().truncate().child(self.label))
            .children(more);
        let row = match self.menu {
            Some(menu) => ContextMenu::new("context-menu", menu, row).into_any_element(),
            None => row.into_any_element(),
        };
        div().id(self.id).flex_none().child(row)
    }
}

/// The button with three dots. It hides until its row is used.
struct More {
    shown: bool,
}

impl PopoverTrigger for More {
    fn into_trigger(
        self,
        open: bool,
        toggle: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let button = Button::icon_only("more", IconName::More, "More").small();
        let button = button.into_trigger(open, move |window, cx| {
            // A click on the row itself opens the chat.
            cx.stop_propagation();
            toggle(window, cx);
        });
        div()
            .id("dots")
            .focusable()
            // The keyboard reaches it without a pointer.
            .in_focus(|style| style.opacity(1.))
            .when(!self.shown && !open, |dots| {
                dots.opacity(0.).group_hover(ROW, |style| style.opacity(1.))
            })
            .child(button)
            .into_any_element()
    }
}

/// The rows between the title and the footer of the sidebar, which scroll.
pub struct ChatList {
    rows: Vec<AnyElement>,
}

impl ChatList {
    pub fn new(first: ChatRow) -> Self {
        Self {
            rows: vec![first.into_any_element()],
        }
    }

    pub fn section(mut self, title: String, rows: impl IntoIterator<Item = ChatRow>) -> Self {
        self.rows.push(
            div()
                .flex_none()
                .px(px(10.))
                .pt(px(14.))
                .pb(px(4.))
                .child(Text::caption(title).muted().truncate())
                .into_any_element(),
        );
        self.rows
            .extend(rows.into_iter().map(IntoElement::into_any_element));
        self
    }

    /// The header of a sidebar gets as high as its content, so the list has to
    /// know the height that is left.
    pub fn render(self, window: &Window) -> impl IntoElement + use<> {
        let frame = window.client_inset().unwrap_or_default() * 2.;
        let height = window.viewport_size().height - frame - TITLE_BAR_HEIGHT - FOOTER;
        v_flex().h(height.max(px(0.))).mx(-SIDE).child(
            ScrollArea::new("chats")
                .quiet()
                .child(v_flex().px(SIDE).gap(px(1.)).children(self.rows)),
        )
    }
}
