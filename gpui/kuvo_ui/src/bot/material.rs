//! A bot in plush, as a sticker or as a display: the same body, eyes and symbols as in flat colour,
//! drawn by `kuvo_materials` into a picture.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};

use gpui::{Bounds, Hsla, Pixels, RenderImage, Rgba, point, px, size};
use kuvo_materials::{Eye, Figure, Material as Made, Outline, Picture, Rgb, Transform, VIEW};
use smallvec::smallvec;

use super::look::{Material, Shape, body, eye_ink, worn};
use super::motion::Pose;
use super::paint::{Form, Part, Placed, eyes, radius};
use crate::theme::BotTone;

impl Material {
    fn made(self) -> Option<Made> {
        match self {
            Material::Flat => None,
            Material::Plush => Some(Made::Plush),
            Material::Sticker => Some(Made::Sticker),
            Material::Matrix => Some(Made::Matrix),
        }
    }
}

/// A picture of a bot, and where it goes: this far around its slot's middle, in the screen's pixels.
pub(super) struct Drawn {
    pub picture: Arc<RenderImage>,
    pub half: i32,
}

/// One body of a pose with what's on it, as a material draws it.
struct Body {
    outline: &'static Outline,
    transform: Transform,
    eyes: Vec<Eye>,
    size: f32,
    opacity: f32,
    /// How far it's a symbol and not the face.
    symbol: f32,
}

impl Body {
    fn figure<'a>(&'a self, paint: &Paint) -> Figure<'a> {
        Figure { outline: self.outline, transform: self.transform, eyes: &self.eyes, body: paint.body, ink: paint.ink, size: self.size, clock: paint.clock, symbol: self.symbol, edge: paint.edge }
    }
}

struct Paint {
    body: Rgb,
    ink: Rgb,
    clock: f32,
    edge: f32,
}

fn rgb(color: Hsla) -> Rgb {
    let Rgba { r, g, b, .. } = color.into();
    [r, g, b]
}

/// Its outline in every direction, and how much larger it is than the points it's made from: a
/// material's edge is as wide for a small body as for a large one.
fn outline(form: Form, shape: Shape) -> (&'static Outline, f32) {
    static BODIES: OnceLock<[Outline; 8]> = OnceLock::new();
    static STEM: OnceLock<Outline> = OnceLock::new();
    static SPARK: OnceLock<Outline> = OnceLock::new();
    match form {
        Form::Body => (&BODIES.get_or_init(|| Shape::ALL.map(|shape| Outline::of(shape.outline())))[shape as usize], 1.),
        Form::Stem => {
            let twice = || form.outline(shape).iter().map(|(x, y)| (x * 2., y * 2.)).collect::<Vec<_>>();
            (STEM.get_or_init(|| Outline::of(&twice())), 2.)
        }
        Form::Spark => (SPARK.get_or_init(Outline::circle), 1.),
    }
}

/// An eye from its outline: its own middle, width and height along the way it's turned. Every
/// `every`th point of its lids is enough at its size.
fn eye(points: &[(f32, f32)], angle: f32, every: usize) -> Eye {
    let lid = points.len() / 2;
    let upper = points[..lid].iter().step_by(every);
    let lower = points[lid..].iter().step_by(every);
    let mut outline: Vec<(f32, f32)> = upper.chain(lower).copied().collect();
    let half = outline.len() / 2;
    outline.rotate_left(half / 2);
    let (sin, cos) = angle.sin_cos();
    let along = |p: (f32, f32)| (p.0 * cos + p.1 * sin, p.1 * cos - p.0 * sin);
    let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (x, y) in outline.iter().map(|&p| along(p)) {
        (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
    }
    let (x, y) = ((l + r) / 2., (t + b) / 2.);
    // (As thick as it is in the middle: a shut one bends.)
    let height = (along(outline[half]).1 - along(outline[0]).1).abs();
    Eye { x: x * cos - y * sin, y: x * sin + y * cos, width: r - l, height: height.max(1e-3), basis: [cos, sin, -sin, cos], points: outline }
}

/// The bodies of a pose in a slot `side` points wide, `scale` pixels to a point.
fn bodies(shape: Shape, color: &str, pose: &Pose, made: Made, side: f32, scale: f32) -> Vec<Body> {
    // (Around 0: the slot's middle is the picture's.)
    let bounds = Bounds::centered_at(point(px(0.), px(0.)), size(px(side), px(side)));
    let placed = Placed::new(bounds, shape, pose);
    let r = radius(side);
    let one = |part: &Part| {
        let (outline, larger) = outline(part.form, shape);
        let at = placed.map(part, (0., 0.));
        let (sx, sy, roll) = placed.stands(part);
        let of = r * larger;
        Body {
            outline,
            transform: Transform { x: f32::from(at.x) / r, y: f32::from(at.y) / r, sx: (sx / of).max(1e-3), sy: (sy / of).max(1e-3), roll },
            eyes: Vec::new(),
            // A display's lights are as far apart on a small body as on a large one.
            size: VIEW * r * if made == Made::Matrix { (part.scale / larger).max(0.02) } else { 1. },
            opacity: part.opacity * pose.alpha,
            symbol: 1.,
        }
    };
    let mut bodies: Vec<Body> = placed.parts.iter().filter(|part| part.scale > 0.002 && part.opacity * pose.alpha > 0.002).map(one).collect();
    if let Some(first) = bodies.first_mut() {
        first.symbol = pose.glyph_amt.clamp(0., 1.);
        first.eyes = eyes_on(shape, color, pose, side, scale);
    }
    bodies
}

fn eyes_on(shape: Shape, color: &str, pose: &Pose, side: f32, scale: f32) -> Vec<Eye> {
    let every = if radius(side) * scale < 70. { 3 } else { 2 };
    let mut on = Vec::with_capacity(2);
    eyes(shape, color, pose, side, |points, angle| on.push(eye(&points, angle, every)));
    on
}

/// How much a display's edge stands out: a small one is black glass, which a dark list would
/// swallow.
fn edge(side: f32, tone: &BotTone) -> f32 {
    if tone.selected_row.l > 0.5 { 0. } else { ((96. - side) / 48.).clamp(0., 1.) }
}

/// A face this large (points) is one looked at by itself, on a bot's page or in New Bot: it has the
/// floor under it, and moves as finely as it can. Smaller ones, up to those pinned, stand among
/// others.
pub(super) const LARGE: f32 = 72.;

/// How far from the slot's middle a material reaches, in the body's radii: its edge, its shadow.
fn reach(made: Made, side: f32) -> f32 {
    match made {
        // (The floor under a large one.)
        Made::Plush if side >= LARGE => 1.45,
        Made::Plush | Made::Sticker => 1.24,
        Made::Matrix => 1.14,
    }
}

/// Everything a material needs to draw a bot for a slot `side` points wide on a screen with `scale`
/// pixels to a point.
pub(super) struct Drawing {
    made: Made,
    bodies: Vec<Body>,
    body: Rgb,
    ink: Rgb,
    /// A radius of the body, in pixels.
    r: f32,
    half: i32,
    edge: f32,
    side: f32,
}

impl Drawing {
    /// None in flat colour, which needs no picture.
    #[allow(clippy::too_many_arguments)]
    pub fn new(shape: Shape, color: &str, material: Material, pose: &Pose, side: f32, scale: f32, tone: &BotTone) -> Option<Drawing> {
        let made = material.made()?;
        Some(Self::of(made, bodies(shape, color, pose, made, side, scale), if material == Material::Matrix { body(shape, color, tone, pose.color) } else { worn(shape, color, tone, pose) }, eye_ink(color, tone), side, scale, tone))
    }

    /// Only a body with its eyes, `down` and squashed as it nods.
    #[allow(clippy::too_many_arguments)]
    pub fn face(shape: Shape, color: &str, material: Material, pose: &Pose, down: f32, (sx, sy): (f32, f32), side: f32, scale: f32, tone: &BotTone) -> Option<Drawing> {
        let made = material.made()?;
        let r = radius(side);
        let one = Body {
            outline: outline(Form::Body, shape).0,
            transform: Transform { x: 0., y: down, sx, sy, roll: 0. },
            eyes: eyes_on(shape, color, pose, side, scale),
            size: VIEW * r,
            opacity: 1.,
            symbol: 0.,
        };
        Some(Self::of(made, vec![one], body(shape, color, tone, pose.color), eye_ink(color, tone), side, scale, tone))
    }

    fn of(made: Made, bodies: Vec<Body>, body: Hsla, ink: Hsla, side: f32, scale: f32, tone: &BotTone) -> Drawing {
        let r = radius(side) * scale;
        Drawing { made, bodies, body: rgb(body), ink: rgb(ink), r, half: (r * reach(made, side)).ceil() as i32, edge: edge(side, tone), side }
    }

    /// What it would look like, as a number: the same for two that differ by less than can be seen,
    /// at rest (`exact`) or while it moves.
    pub fn shows(&self, exact: bool) -> u64 {
        let mut hash = DefaultHasher::new();
        exact.hash(&mut hash);
        let mut say = |value: f32, steps: f32| ((value * steps).round() as i32).hash(&mut hash);
        // (In parts of a pixel, and quarters of a colour's steps.)
        let (place, shade) = (self.r * if exact { 16. } else { 8. }, 255. * 4.);
        say(self.made as usize as f32, 1.);
        say(self.r, 64.);
        say(self.edge, shade);
        self.body.iter().chain(&self.ink).for_each(|c| say(*c, shade));
        for body in &self.bodies {
            let Transform { x, y, sx, sy, roll } = body.transform;
            [x, y, sx, sy, roll].into_iter().for_each(|v| say(v, place));
            say(body.size, 16.);
            say(body.opacity, shade);
            say(body.symbol, shade);
            say(body.outline.0[0], 1e5);
            say(body.outline.0[kuvo_materials::DIRECTIONS / 3], 1e5);
            say(body.eyes.len() as f32, 1.);
            body.eyes.iter().flat_map(|eye| &eye.points).for_each(|&(x, y)| {
                say(x, place);
                say(y, place);
            });
        }
        hash.finish()
    }

    /// Draws it, `clock` seconds into its life: fur and light stir with it.
    pub fn draw(&self, clock: f32) -> Option<Drawn> {
        self.drawn(&self.picture(clock))
    }

    /// Draws the next picture of one that moves, from the body in `stood` as long as that's nearly
    /// what it would be: only its eyes are drawn on it, and it's moved and turned to its place.
    pub fn follow(&self, stood: &mut Option<Stood>, clock: f32) -> Option<Drawn> {
        let [body] = &self.bodies[..] else {
            *stood = None;
            return self.draw(clock);
        };
        if body.opacity < 0.998 || body.symbol > 0.002 {
            *stood = None;
            return self.draw(clock);
        }
        let look = self.look(body);
        if !stood.as_ref().is_some_and(|stood| stood.look == look && stood.near(body, self, clock)) {
            let mut picture = Picture::new(2 * self.half as usize, 2 * self.half as usize, 1. / self.r);
            self.made.body(&mut picture, &body.figure(&self.paint(clock)));
            *stood = Some(Stood { body: picture, at: body.transform, look, clock, eyes: middle(&body.eyes), faced: None });
        }
        let stood = stood.as_mut()?;
        let eyes = self.eyes_show(body);
        if stood.faced.as_ref().is_none_or(|(was, _)| *was != eyes) {
            let mut picture = stood.body.clone();
            let figure = Figure { transform: stood.at, ..body.figure(&self.paint(stood.clock)) };
            self.made.eyes(&mut picture, &figure);
            stood.faced = Some((eyes, picture));
        }
        let (_, faced) = stood.faced.as_ref()?;
        if stood.at == body.transform { self.drawn(faced) } else { self.drawn(&faced.moved(stood.at, body.transform)) }
    }

    /// All of a body but where it stands and its eyes, as a number.
    fn look(&self, body: &Body) -> u64 {
        let mut hash = DefaultHasher::new();
        let shades = self.body.iter().chain(&self.ink).map(|c| (c * 255. * 4.).round() as i32);
        shades.for_each(|shade| shade.hash(&mut hash));
        (self.made, self.half, self.r.to_bits(), self.edge.to_bits(), body.size.to_bits(), std::ptr::from_ref(body.outline) as usize).hash(&mut hash);
        hash.finish()
    }

    fn eyes_show(&self, body: &Body) -> u64 {
        let mut hash = DefaultHasher::new();
        let mut say = |value: f32| ((value * self.r * 8.).round() as i32).hash(&mut hash);
        body.eyes.iter().flat_map(|eye| &eye.points).for_each(|&(x, y)| {
            say(x);
            say(y);
        });
        hash.finish()
    }

    fn paint(&self, clock: f32) -> Paint {
        Paint { body: self.body, ink: self.ink, clock, edge: self.edge }
    }

    fn drawn(&self, picture: &Picture) -> Option<Drawn> {
        let image = image::ImageBuffer::from_raw(picture.width as u32, picture.height as u32, picture.bgra())?;
        Some(Drawn { picture: Arc::new(RenderImage::new(smallvec![image::Frame::new(image)])), half: self.half })
    }

    fn picture(&self, clock: f32) -> Picture {
        let across = 2 * self.half as usize;
        let paint = self.paint(clock);
        let mut picture = Picture::new(across, across, 1. / self.r);
        for body in &self.bodies {
            if body.opacity > 0.998 {
                self.made.draw(&mut picture, &body.figure(&paint));
            } else {
                let mut alone = Picture::new(across, across, 1. / self.r);
                self.made.draw(&mut alone, &body.figure(&paint));
                picture.lay(&alone, body.opacity);
            }
        }
        picture
    }
}

/// A body as it was last drawn while it moves, to draw its next pictures from.
pub(super) struct Stood {
    body: Picture,
    at: Transform,
    look: u64,
    clock: f32,
    /// The middle of its eyes then.
    eyes: (f32, f32),
    /// The body with eyes on it, and what they show.
    faced: Option<(u64, Picture)>,
}

/// How long a large face goes on from one drawn body (s): its fur and light are seen to stir. On
/// a smaller one they aren't.
const STIRS: f32 = 1. / 12.;

impl Stood {
    /// Whether `body` can be drawn from this one: it has turned and stretched too little for its
    /// light, and moved too little for its floor, to be seen elsewhere.
    fn near(&self, body: &Body, drawing: &Drawing, clock: f32) -> bool {
        let (was, is) = (self.at, body.transform);
        let eyes = middle(&body.eyes);
        let large = drawing.side >= LARGE;
        (is.roll - was.roll).abs() < 0.09
            && (is.sx / was.sx - 1.).abs() < 0.05
            && (is.sy / was.sy - 1.).abs() < 0.05
            && (is.x - was.x).hypot(is.y - was.y) < 0.08
            // A sticker's fold and stars keep clear of its eyes: about a point behind at most.
            && (drawing.made != Made::Sticker || (eyes.0 - self.eyes.0).hypot(eyes.1 - self.eyes.1) < if large { 1.5 / drawing.r } else { 0.035 })
            && (!large || (0. ..STIRS).contains(&(clock - self.clock)))
    }
}

fn middle(eyes: &[Eye]) -> (f32, f32) {
    let many = eyes.len().max(1) as f32;
    (eyes.iter().map(|eye| eye.x).sum::<f32>() / many, eyes.iter().map(|eye| eye.y).sum::<f32>() / many)
}

impl Drawn {
    /// Where it goes on the window for a slot at `bounds`: on whole pixels, so none is blurred.
    /// (`scale`: the pixels to a point it was drawn with.)
    pub fn bounds(&self, bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
        let middle = bounds.center();
        let from = |at: Pixels| px(((f32::from(at) * scale).round() - self.half as f32) / scale);
        let side = px(2. * self.half as f32 / scale);
        Bounds::new(point(from(middle.x), from(middle.y)), size(side, side))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::{Manner, Motion, State, seed_of};

    #[test]
    fn a_body_reaches_as_far_in_every_direction_as_its_outline() {
        for shape in Shape::ALL {
            let (outline, _) = outline(Form::Body, shape);
            for &(x, y) in shape.outline() {
                let turn = y.atan2(x) / std::f32::consts::TAU * kuvo_materials::DIRECTIONS as f32;
                let i = turn.floor() as i32;
                let radius = outline.at(i) + (outline.at(i + 1) - outline.at(i)) * (turn - i as f32);
                assert!((radius - x.hypot(y)).abs() < 0.01, "{shape:?} at {x}, {y}: {radius} for {}", x.hypot(y));
            }
        }
    }

    /// All round, a small bot's edge is a mark that can be seen, but for the gaps between a
    /// display's lights: on every theme, and on a row that's pointed at or selected too.
    #[test]
    fn a_small_bots_edge_stands_out_on_every_row_of_every_theme() {
        use crate::theme::{APCA_MARK, BUILT_IN, Theme, apca_contrast};
        const AROUND: usize = 48;
        for theme in BUILT_IN.iter().map(|theme| Theme::named(theme.id, theme.appearance)) {
            let c = &theme.colors;
            for (row, behind) in [("a row", c.sidebar), ("a hovered row", c.sidebar.blend(c.hover)), ("a selected row", c.sidebar.blend(c.selected)), ("a page", c.surface)] {
                let [r, g, b] = rgb(behind);
                for (material, side, color) in [Material::Plush, Material::Sticker, Material::Matrix].into_iter().flat_map(|m| [24., 40.].into_iter().flat_map(move |side| ["sky", "coral", "indigo", "graphite", "black", "white"].map(|color| (m, side, color)))) {
                    let motion = Motion::settled_in(seed_of("bot_ada"), "calm", State::Idle, Manner::at(side));
                    let drawing = Drawing::new(Shape::Squircle, color, material, &motion.pose(side), side, 2., &c.art.bot).unwrap();
                    let picture = drawing.picture(0.);
                    let middle = picture.width as f32 / 2.;
                    let seen: Vec<bool> = (0..AROUND).map(|n| {
                        let (y, x) = (n as f32 / AROUND as f32 * std::f32::consts::TAU).sin_cos();
                        (0..drawing.half * 2).any(|step| {
                            let out = step as f32 / 2.;
                            // (Its outer third: not the eyes.)
                            if out < drawing.r * 0.66 { return false }
                            let [pr, pg, pb, pa] = picture.data[(middle + y * out) as usize * picture.width + (middle + x * out) as usize];
                            let over = |p: f32, behind: f32| (p / 255. + behind * (1. - pa / 255.)).clamp(0., 1.);
                            let mut shown = Rgba::from(behind);
                            (shown.r, shown.g, shown.b) = (over(pr, r), over(pg, g), over(pb, b));
                            apca_contrast(shown.into(), behind).abs() >= APCA_MARK
                        })
                    }).collect();
                    let gap = seen.iter().chain(&seen).fold((0, 0), |(run, most), seen| if *seen { (0, most) } else { (run + 1, most.max(run + 1)) }).1;
                    // (Sky plush, lit from above, is as light as this one grey: only its blue tells its top apart.)
                    let lit = (theme.name, row, material, color) == ("High Contrast Light", "a selected row", Material::Plush, "sky");
                    assert!(gap <= if lit { AROUND / 3 } else { AROUND / 12 }, "{} on {row}: a {color} {material:?} at {side} isn't seen for {gap} of {AROUND} ways round", theme.name);
                }
            }
        }
    }

    /// How far two pictures are apart (of 255), and how much of them is far off.
    fn apart(a: &Picture, b: &Picture) -> (f32, f32) {
        let differs: Vec<f32> = a.premultiplied().iter().zip(b.premultiplied()).map(|(a, b)| f32::from(a.abs_diff(b))).collect();
        let all = differs.len() as f32;
        (differs.iter().sum::<f32>() / all, differs.iter().filter(|by| **by > 60.).count() as f32 / all)
    }

    /// Eight seconds of a bot at work, each picture made from a body drawn before: what's seen is
    /// what it would be drawn anew.
    #[test]
    fn a_moving_bot_drawn_from_its_last_body_looks_as_it_would_drawn_anew() {
        let tone = crate::Theme::new(crate::Appearance::Light).colors.art.bot;
        for material in [Material::Plush, Material::Sticker, Material::Matrix] {
            for (shape, side) in [(Shape::Round, 40.), (Shape::Bloom, 68.), (Shape::Gem, 84.)] {
                let mut motion = Motion::settled_in(seed_of("bot_ada"), "calm", State::Working, Manner::at(side));
                let (mut stood, mut bodies, mut frames) = (None::<Stood>, 0, 0);
                for frame in 1..=240 {
                    motion.step(1. / 30.);
                    let clock = frame as f32 / 30.;
                    let drawing = Drawing::new(shape, "sky", material, &motion.pose(side), side, 2., &tone).unwrap();
                    drawing.follow(&mut stood, clock).unwrap();
                    let stood = stood.as_ref().expect("a face at work is one body");
                    (bodies, frames) = (bodies + usize::from(stood.clock == clock), frames + 1);
                    if frame % 12 != 0 { continue }
                    let faced = &stood.faced.as_ref().unwrap().1;
                    let seen = faced.moved(stood.at, drawing.bodies[0].transform);
                    // (With the fur and light as they were: those only stir.)
                    let (mean, far) = apart(&seen, &drawing.picture(stood.clock));
                    assert!(mean < 3. && far < 0.005, "{material:?} {shape:?} at {side}, frame {frame}: {mean} on average, {far} of it far off");
                }
                assert!(bodies * 2 < frames, "{material:?} {shape:?} at {side}: {bodies} bodies in {frames} frames");
            }
        }
    }

    /// Draws the frames of `KUVO_FRAMES` (a line each: name, material, shape, colour, face, state,
    /// seconds in it, light or dark, points, scale) into its folder: each picture, and the same
    /// figures as numbers for another renderer to draw.
    #[test]
    #[ignore = "a tool: it writes pictures"]
    fn frames() {
        use std::fmt::Write;
        let folder = std::path::PathBuf::from(std::env::var("KUVO_FRAMES").unwrap());
        let mut said = Vec::new();
        for line in std::fs::read_to_string(folder.join("list.txt")).unwrap().lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            let [name, material, shape, color, face, state, seconds, theme, side, scale] = words[..] else { panic!("{line}") };
            let (material, shape) = (Material::of(Some(material)), Shape::of(shape));
            let (seconds, side, scale): (f32, f32, f32) = (seconds.parse().unwrap(), side.parse().unwrap(), scale.parse().unwrap());
            let tone = crate::Theme::new(if theme == "dark" { crate::Appearance::Dark } else { crate::Appearance::Light }).colors.art.bot;
            let state = *State::ALL.iter().find(|s| s.slug() == state).unwrap();
            let mut motion = Motion::settled_in(seed_of("bot_ada"), face, State::Idle, Manner::at(side));
            if seconds == 0. { motion.settle(state) } else { motion.set_state(state) }
            (0..(seconds * 120.) as usize).for_each(|_| motion.step(1. / 120.));
            let mut pose = motion.pose(side);
            pose.still = seconds == 0.;
            if let Some(drawing) = Drawing::new(shape, color, material, &pose, side, scale, &tone) {
                std::fs::write(folder.join(format!("{name}.rgba")), drawing.picture(seconds).premultiplied()).unwrap();
                let Drawing { r, half, bodies: one, body: fill, ink, .. } = &drawing;
                let (r, half, body) = (*r, *half, &one[0]);
                // The other renderer's view is so many radii wide: a picture that wide, cut to ours after.
                // (An even number of pixels off each side, as a GPU shades them in blocks of two.)
                let whole = 2. * half as f32 + 4. * ((VIEW * r / 2. - half as f32) / 2.).round();
                let fit = r / (whole / VIEW);
                let t = body.transform;
                let mut out = format!(r#"{{"name":"{name}","material":"{}","width":{whole},"height":{whole},"half":{half},"bodies":{},"size":{},"clock":{},"transform":{{"x":{},"y":{},"scaleX":{},"scaleY":{},"roll":{}}},"body":{:?},"ink":{:?},"radii":{:?},"eyes":["#,
                    material.name(), one.len(), body.size, seconds, t.x * fit, t.y * fit, t.sx * fit, t.sy * fit, t.roll, fill, ink, body.outline.0);
                for (i, eye) in body.eyes.iter().enumerate() {
                    let points: Vec<String> = eye.points.iter().map(|(x, y)| format!(r#"{{"x":{x},"y":{y}}}"#)).collect();
                    write!(out, r#"{}{{"x":{},"y":{},"width":{},"height":{},"matrix":{:?},"points":[{}]}}"#, if i > 0 { "," } else { "" }, eye.x, eye.y, eye.width, eye.height, eye.basis, points.join(",")).unwrap();
                }
                said.push(out + "]}");
            } else {
                // Flat, as paths for whatever draws the sheet.
                let mut svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{0} {0} {1} {1}">"#, -side / 2., side);
                crate::bot::paint::draw_bot(Bounds::centered_at(point(px(0.), px(0.)), size(px(side), px(side))), shape, color, &pose, None, &tone, |points, ink| {
                    let [r, g, b] = rgb(ink).map(|c| c * 255.);
                    let d: Vec<String> = points.iter().map(|p| format!("{} {}", f32::from(p.x), f32::from(p.y))).collect();
                    write!(svg, r#"<path d="M{}Z" fill="rgb({r},{g},{b})" fill-opacity="{}"/>"#, d.join("L"), ink.a).unwrap();
                });
                std::fs::write(folder.join(format!("{name}.svg")), svg + "</svg>").unwrap();
            }
        }
        std::fs::write(folder.join("frames.json"), format!("[{}]", said.join(","))).unwrap();
    }
}
