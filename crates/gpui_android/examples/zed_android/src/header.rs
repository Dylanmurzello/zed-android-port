//! `MenuBar` above `TitleBar`, in the workspace's single `titlebar_item` slot.

use gpui::{Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px};
use theme::ActiveTheme;

use crate::menu_bar::MenuBar;
use crate::title_bar::TitleBar;

/// True when a top display cutout spans too much of the width to flow items
/// around it cleanly, so the header drops below the cutout instead.
pub(crate) fn is_wide_notch(cutout: gpui_android::TopCutout, viewport_width: gpui::Pixels) -> bool {
    (cutout.right - cutout.left) > viewport_width * 0.35
}

pub struct Header {
    menu_bar: Entity<MenuBar>,
    title_bar: Entity<TitleBar>,
}

impl Header {
    pub fn new(menu_bar: Entity<MenuBar>, title_bar: Entity<TitleBar>) -> Self {
        Self {
            menu_bar,
            title_bar,
        }
    }
}

impl Render for Header {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale_factor = window.scale_factor();
        let system_bar_top = gpui_android::primary_system_bar_top(scale_factor);
        let top_cutout = gpui_android::primary_top_cutout(scale_factor);
        let viewport_width = window.viewport_size().width;
        let top_padding = if system_bar_top > px(0.0) {
            system_bar_top
        } else if let Some(cutout) = top_cutout
            && is_wide_notch(cutout, viewport_width)
        {
            cutout.bottom
        } else {
            px(0.0)
        };

        div()
            .flex()
            .flex_col()
            .w_full()
            .pt(top_padding)
            .bg(cx.theme().colors().title_bar_background)
            .child(self.menu_bar.clone())
            .child(self.title_bar.clone())
    }
}
