//! Opening one conversation of large pictures after another: what stays decoded and on the GPU,
//! drawn as GPUI's `img` draws them and through [`picture`].

use std::sync::Arc;

use gpui::{
    AppContext as _, Context, Entity, Image, ImageFormat, InteractiveElement as _, IntoElement, ParentElement as _, Render, RenderImage, Styled as _,
    TestAppContext, VisualTestContext, Window, div, img, px,
};

use super::{Key, Pictures, picture};
use crate::{Appearance, Theme};

/// A picture `width` × `height`, as a BMP (written by hand: no encoder here), different from every
/// other by its `seed`.
fn bmp(width: u32, height: u32, seed: u32) -> Arc<Image> {
    let row = (width * 3).div_ceil(4) * 4;
    let pixels = row * height;
    let mut bytes = Vec::with_capacity(54 + pixels as usize);
    bytes.extend_from_slice(b"BM");
    bytes.extend_from_slice(&(54 + pixels).to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&54u32.to_le_bytes());
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&24u16.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&pixels.to_le_bytes());
    bytes.extend_from_slice(&[0; 16]);
    bytes.resize(54 + pixels as usize, 0x80);
    bytes[54..58].copy_from_slice(&seed.to_le_bytes());
    Arc::new(Image::from_bytes(ImageFormat::Bmp, bytes))
}

/// 1600 × 1000: 6.1 MiB decoded.
const W: u32 = 1600;
const H: u32 = 1000;
const DECODED: usize = (W * H * 4) as usize;
/// Pictures in each conversation, and how many conversations are opened.
const EACH: usize = 3;
const OPENED: usize = 30;
const BUDGET: usize = 32 << 20;

/// One conversation's pictures on screen at a time, as GPUI's `img` draws them (`plain`) or as
/// [`picture`] does.
struct Conversations {
    all: Vec<Vec<Arc<Image>>>,
    open: usize,
    plain: bool,
}

impl Render for Conversations {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plain = self.plain;
        div().size_full().flex().flex_col().children(self.all[self.open].iter().enumerate().map(|(at, image)| {
            let shown = if plain { img(image.clone()) } else { picture(image, cx) };
            div().debug_selector(move || format!("picture-{at}")).w(px(160.)).h(px(100.)).child(shown.size_full())
        }))
    }
}

fn host(plain: bool, cx: &mut TestAppContext) -> (Entity<Conversations>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        Pictures::set_budget(BUDGET, cx);
    });
    let all = (0..OPENED).map(|conversation| (0..EACH).map(|at| bmp(W, H, (conversation * EACH + at) as u32)).collect()).collect();
    let (view, cx) = cx.add_window_view(|_, _| Conversations { all, open: 0, plain });
    cx.run_until_parked();
    (view, cx)
}

/// Lets the pictures decode and two frames pass (the marking and the giving back).
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

fn open(view: &Entity<Conversations>, conversation: usize, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.open = conversation;
        cx.notify();
    });
    settle(cx);
}

/// Each picture decoded as `picture` holds it, by its image.
fn decoded(cx: &mut VisualTestContext) -> Vec<(u64, Arc<RenderImage>)> {
    cx.update(|_, cx| {
        cx.global::<Pictures>()
            .entries
            .iter()
            .filter_map(|(key, entry)| match (key, &entry.state) {
                (Key::Bytes(id), super::State::Ready(Ok(decoded))) => Some((*id, decoded.clone())),
                _ => None,
            })
            .collect()
    })
}

const MIB: f64 = (1 << 20) as f64;

#[gpui::test]
fn plain_img_keeps_every_picture_ever_drawn(cx: &mut TestAppContext) {
    let (view, cx) = host(true, cx);
    for conversation in 0..OPENED {
        open(&view, conversation, cx);
    }
    let all: Vec<Arc<Image>> = view.read_with(cx, |view, _| view.all.iter().flatten().cloned().collect());
    let kept = cx.update(|window, cx| {
        all.iter().filter(|image| Arc::clone(image).get_render_image(window, cx).is_some_and(|decoded| window.has_image_atlas_entry(&decoded))).count()
    });
    eprintln!("img: {kept} of {} pictures still decoded and on the GPU, {:.0} MiB each way", all.len(), (kept * DECODED) as f64 / MIB);
    assert_eq!(kept, OPENED * EACH, "GPUI's img never gives a picture back");
}

#[gpui::test]
fn pictures_off_screen_are_given_back_within_the_budget(cx: &mut TestAppContext) {
    let (view, cx) = host(false, cx);
    let mut most = 0;
    let mut seen: Vec<Arc<RenderImage>> = Vec::new();
    for conversation in 0..OPENED {
        open(&view, conversation, cx);
        let held = cx.update(|_, cx| Pictures::held(cx));
        most = most.max(held);
        // Never more than the budget and what's on screen.
        assert!(held <= BUDGET + EACH * DECODED, "{held} held after conversation {conversation}");
        for (_, decoded) in decoded(cx) {
            if !seen.iter().any(|known| known.id == decoded.id) {
                seen.push(decoded);
            }
        }
    }
    assert_eq!(seen.len(), OPENED * EACH, "each picture was drawn");

    // What's given back is gone from the GPU and from memory (only this test holds it); what's
    // on screen is kept.
    let on_screen: Vec<u64> = view.read_with(cx, |view, _| view.all[OPENED - 1].iter().map(|image| image.id()).collect());
    let kept_now: Vec<(u64, Arc<RenderImage>)> = decoded(cx);
    for id in &on_screen {
        assert!(kept_now.iter().any(|(kept, _)| kept == id), "a picture on screen is kept");
    }
    let (on_gpu, freed) = cx.update(|window, _| {
        let on_gpu = seen.iter().filter(|decoded| window.has_image_atlas_entry(decoded)).count();
        let freed = seen.iter().filter(|decoded| Arc::strong_count(decoded) == 1).count();
        (on_gpu, freed)
    });
    eprintln!(
        "picture: at most {:.0} MiB decoded over {} pictures ({:.0} MiB if all kept); {} still decoded, {on_gpu} on the GPU, {freed} given back",
        most as f64 / MIB,
        seen.len(),
        (seen.len() * DECODED) as f64 / MIB,
        kept_now.len(),
    );
    assert_eq!(on_gpu, kept_now.len(), "only what's kept is on the GPU");
    assert_eq!(freed + kept_now.len(), seen.len(), "what isn't kept is freed");
    assert!(kept_now.len() * DECODED <= BUDGET + EACH * DECODED);
}

#[gpui::test]
fn a_picture_given_back_is_decoded_again_when_it_is_back_in_view(cx: &mut TestAppContext) {
    let (view, cx) = host(false, cx);
    for conversation in 0..OPENED {
        open(&view, conversation, cx);
    }
    let first: Vec<u64> = view.read_with(cx, |view, _| view.all[0].iter().map(|image| image.id()).collect());
    assert!(decoded(cx).iter().all(|(id, _)| !first.contains(id)), "the first conversation's pictures were given back");

    // Back to the first conversation: decoded again, drawn and on the GPU.
    open(&view, 0, cx);
    let again = decoded(cx);
    for id in &first {
        let (_, decoded) = again.iter().find(|(kept, _)| kept == id).expect("decoded again");
        assert!(cx.update(|window, _| window.has_image_atlas_entry(decoded)), "drawn again");
    }
}

/// One conversation in a view that's drawn from its cache (the app's chat is), beside another that
/// opens one after another.
struct Beside {
    still: Entity<Conversations>,
    moving: Entity<Conversations>,
}

impl Render for Beside {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().child(self.still.clone().cached(gpui::StyleRefinement::default().size_full())).child(self.moving.clone())
    }
}

#[gpui::test]
fn a_cached_view_keeps_its_pictures_while_it_shows_them(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        Pictures::set_budget(BUDGET, cx);
    });
    let all: Vec<Vec<Arc<Image>>> = (0..OPENED).map(|conversation| (0..EACH).map(|at| bmp(W, H, (conversation * EACH + at) as u32)).collect()).collect();
    let still_shows: Vec<u64> = all[0].iter().map(|image| image.id()).collect();
    let (beside, cx) = cx.add_window_view(|_, cx| Beside {
        still: cx.new(|_| Conversations { all: all.clone(), open: 0, plain: false }),
        moving: cx.new(|_| Conversations { all: all.clone(), open: 1, plain: false }),
    });
    settle(cx);
    let moving = beside.read_with(cx, |beside, _| beside.moving.clone());
    for conversation in 1..OPENED {
        open(&moving, conversation, cx);
        // The still view isn't drawn again by what changes beside it, yet its pictures stay.
        let kept = decoded(cx);
        for id in &still_shows {
            let (_, decoded) = kept.iter().find(|(kept, _)| kept == id).unwrap_or_else(|| panic!("kept after conversation {conversation}"));
            assert!(cx.update(|window, _| window.has_image_atlas_entry(decoded)), "still on the GPU");
        }
        assert!(cx.update(|_, cx| Pictures::held(cx)) <= BUDGET + 2 * EACH * DECODED);
    }
}

#[gpui::test]
fn switching_away_before_decode_finishes_still_counts_the_pixels(cx: &mut TestAppContext) {
    const TILE: usize = 64 * 64 * 4;
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        Pictures::set_budget(2 * TILE, cx);
    });
    let mut all = vec![vec![]];
    all.extend((1..=12).map(|i| vec![bmp(64, 64, i)]));
    let (view, cx) = cx.add_window_view(|_, _| Conversations { all, open: 0, plain: false });
    settle(cx);
    for i in 1..=12 {
        // Draw once and switch back to text before the executor can publish the decode.
        cx.update(|window, cx| {
            view.update(cx, |view, _| view.open = i);
            window.refresh();
            window.draw(cx).clear(cx);
            view.update(cx, |view, cx| {
                view.open = 0;
                cx.notify();
            });
        });
        settle(cx);
        let held = cx.update(|_, cx| Pictures::held(cx));
        assert!((TILE..=2 * TILE).contains(&held), "{held} bytes after leaving picture {i} before it decoded");
    }
    // The most recent picture can still be drawn without decoding it again.
    let recent = view.read_with(cx, |view, _| view.all[12][0].id());
    let image = decoded(cx).into_iter().find(|(id, _)| *id == recent).expect("recent picture").1;
    open(&view, 12, cx);
    assert!(cx.update(|window, _| window.has_image_atlas_entry(&image)));
}

#[gpui::test]
fn the_default_cache_keeps_a_recent_screen_of_pictures_within_24_mib(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let all = (0..4).map(|i| (0..EACH).map(|j| bmp(W, H, (i * EACH + j) as u32)).collect()).collect();
    let (view, cx) = cx.add_window_view(|_, _| Conversations { all, open: 0, plain: false });
    for i in 0..4 {
        open(&view, i, cx);
        let held = cx.update(|_, cx| Pictures::held(cx));
        assert!((EACH * DECODED..=24 << 20).contains(&held), "{held} bytes retained");
    }
}

#[gpui::test]
fn tiny_tiles_are_evicted_even_when_their_pixels_fit(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let all = (0..=super::MAX_ENTRIES).map(|i| vec![bmp(2, 2, i as u32)]).collect();
    let (view, cx) = cx.add_window_view(|_, _| Conversations { all, open: 0, plain: false });
    open(&view, 0, cx);
    let first = decoded(cx).pop().expect("first tile").1;
    for i in 1..=super::MAX_ENTRIES {
        open(&view, i, cx);
    }
    assert!(!cx.update(|window, _| window.has_image_atlas_entry(&first)));
    assert_eq!(Arc::strong_count(&first), 1);
    assert!(cx.update(|_, cx| Pictures::decoded(cx)) <= super::MAX_ENTRIES);
}

#[gpui::test]
fn abandoned_decodes_and_textures_leave_after_the_return_trip(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let image = bmp(960, 600, 5);
    let shared = bmp(960, 600, 5);
    let (view, cx) = cx.add_window_view(|_, _| Conversations { all: vec![vec![image], vec![shared], vec![]], open: 0, plain: false });
    open(&view, 0, cx);
    let first = decoded(cx).pop().unwrap().1;
    let weak = Arc::downgrade(&first);
    open(&view, 1, cx);
    view.update(cx, |view, _| view.all[0].clear());
    for _ in 0..3 {
        cx.update(Pictures::leaving_page);
    }
    assert!(cx.update(|window, _| window.has_image_atlas_entry(&first)), "another owner is still drawing the picture");
    open(&view, 2, cx);
    view.update(cx, |view, _| view.all[1].clear());
    cx.update(Pictures::leaving_page);
    assert!(cx.update(|window, _| window.has_image_atlas_entry(&first)), "immediate Back");
    cx.update(Pictures::leaving_page);
    assert!(!cx.update(|window, _| window.has_image_atlas_entry(&first)));
    drop(first);
    assert!(weak.upgrade().is_none());
    assert_eq!(cx.update(|_, cx| Pictures::held(cx)), 0);
}
