//! A checkbox under the pointer: its box answers, from the box and from its label, and its words
//! keep their colour (blue ones read as a link).

use gpui::{Context, Hsla, IntoElement, Modifiers, MouseButton, ParentElement, Pixels, Point, Render, Styled, TestAppContext, VisualTestContext, Window, div, point, px, size};
use kuvo_ui::{ActiveTheme, Appearance, Theme, small::Checkbox, theme::space};

struct Host;

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // (Underlined, so that the words' colour can be read from what's painted.)
        div().size_full().p(space::S4).flex().flex_col().items_start().gap(space::S4).underline().children([
            Checkbox::new("open", false).label("Include the version").on_change(|_, _, _| {}),
            Checkbox::new("ticked", true).label("Include the version").on_change(|_, _, _| {}),
            Checkbox::new("off", false).label("Include the version").disabled(true),
        ])
    }
}

/// The box's fill and edge, and its words' colour, as painted. (The edge is a quad of its own.)
fn painted(id: &'static str, cx: &mut VisualTestContext) -> (Hsla, Option<Hsla>, Hsla) {
    let bounds = cx.debug_bounds(id).expect("it's drawn");
    cx.update(|window, _| {
        let scale = window.scale_factor();
        let bounds = bounds.scale(scale);
        let quads: Vec<_> = window
            .painted_quads()
            .into_iter()
            .filter(|quad| bounds.contains(&quad.bounds.center()) && quad.bounds.size.width == px(16.).scale(scale))
            .collect();
        let edge = quads.iter().map(|quad| quad.border_color).find(|edge| edge.a > 0.);
        let words = window.painted_underlines().into_iter().find(|line| bounds.contains(&line.bounds.origin)).expect("its words");
        (quads[0].background.as_solid().expect("a plain fill"), edge, words.color)
    })
}

fn move_to(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn a_checkboxs_box_answers_the_pointer_and_its_words_keep_their_colour(cx: &mut TestAppContext) {
    let away = point(px(380.), px(280.));
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|cx| Theme::init(appearance, cx));
        let c = cx.update(|cx| cx.theme().colors.clone());
        let window = cx.open_window(size(px(400.), px(300.)), |_, _| Host);
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        for (id, rest, hovered, pressed) in [
            ("open", (c.surface, Some(c.border_strong)), (c.surface, Some(c.text_faint)), (c.element, Some(c.text_muted))),
            ("ticked", (c.accent, None), (c.accent_hover, None), (c.accent_pressed, None)),
            ("off", (c.sunken, Some(c.border)), (c.sunken, Some(c.border)), (c.sunken, Some(c.border))),
        ] {
            let words = if id == "off" { c.text_faint } else { c.text };
            let bounds = cx.debug_bounds(id).unwrap();
            let on_box = point(bounds.left() + px(8.), bounds.center().y);
            let on_words = point(bounds.right() - px(4.), bounds.center().y);
            move_to(away, cx);
            assert_eq!(painted(id, cx), (rest.0, rest.1, words), "{id} at rest");
            for at in [on_box, on_words] {
                move_to(at, cx);
                assert_eq!(painted(id, cx), (hovered.0, hovered.1, words), "{id} under the pointer");
            }
            cx.simulate_mouse_down(on_words, MouseButton::Left, Modifiers::default());
            assert_eq!(painted(id, cx), (pressed.0, pressed.1, words), "{id} pressed");
            cx.simulate_mouse_up(away, MouseButton::Left, Modifiers::default());
        }
    }
}
