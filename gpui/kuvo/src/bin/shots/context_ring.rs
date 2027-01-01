//! The ring right of the model's name under the message box, as the composer draws it, with its
//! words on hover: half way to the limit, near it, past it, and with no limit set
//! (`screens-context-ring-<appearance>.png`).

use gpui::{AppContext as _, Context, IntoElement, ParentElement, Render, Styled, Window, div, px};
use kuvo::composer::{ContextRing, status_slot};
use kuvo_box::session_context::ContextSize;
use kuvo_ui::{ActiveTheme as _, StyledType as _, TypeSize, theme::space};

const STATES: [(&str, u64, Option<u64>); 4] =
    [("Half way", 150_000, Some(300_000)), ("Near it", 276_000, Some(300_000)), ("Past it", 310_000, Some(300_000)), ("No limit set", 276_000, None)];

struct Sheet;

impl Render for Sheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let rows = STATES.map(|(name, used, summarize_at)| {
            let context = ContextSize { used, window: Some(1_000_000), summarize_at };
            div()
                .flex()
                .items_center()
                .gap(space::S4)
                .text_ui(TypeSize::Small)
                .child(div().w(px(90.)).flex_none().text_color(c.text_muted).child(name))
                .children(status_slot(Some(context), cx))
                .child(div().text_color(c.text).children(ContextRing::of(context).map(|ring| ring.words)))
        });
        div().size_full().bg(c.background).font_family(kuvo_ui::theme::UI_FONT).p(space::S6).flex().flex_col().gap(space::S3).children(rows)
    }
}

pub fn shots(cx: &mut gpui::HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    use kuvo_ui::{Appearance, Theme};
    let slug = "context-ring";
    if !only.is_empty() && !only.iter().any(|only| only == slug) {
        return Ok(());
    }
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|cx| Theme::set_appearance(appearance, cx));
        let window = cx.open_window(gpui::size(px(600.), px(200.)), |_, cx| cx.new(|_| Sheet))?;
        let any: gpui::AnyWindowHandle = window.into();
        cx.run_until_parked();
        cx.update_window(any, |_, window, _| window.refresh())?;
        cx.run_until_parked();
        let image = cx.capture_screenshot(any)?;
        let name = format!("screens-{slug}-{}.png", appearance.slug());
        image.save(out.join(&name))?;
        println!("{name}: {}x{}", image.width(), image.height());
        cx.update_window(any, |_, window, _| window.remove_window())?;
        cx.run_until_parked();
    }
    Ok(())
}
