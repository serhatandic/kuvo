//! Perceptual lightness contrast (APCA, SA98G) and draw-time contrast nudging.
//!
//! Themes stay plain colour tokens; wherever text sits on a background that varies at draw time
//! (a highlighted or selected row, a terminal cell, a diff's added or removed wash),
//! [`ensure_minimum_contrast`] moves the foreground's lightness while keeping its hue until it
//! reaches the APCA floor.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::Hsla;

/// APCA-W3 0.0.98G-4g (SA98G) constants.
const MAIN_TRC: f32 = 2.4;
const S_R_CO: f32 = 0.2126729;
const S_G_CO: f32 = 0.7151522;
const S_B_CO: f32 = 0.0721750;

const BLK_THRS: f32 = 0.022;
const BLK_CLMP: f32 = 1.414;
const DELTA_Y_MIN: f32 = 0.0005;

const NORM_BG: f32 = 0.56;
const NORM_TXT: f32 = 0.57;
const REV_BG: f32 = 0.65;
const REV_TXT: f32 = 0.62;

const SCALE_BOW: f32 = 1.14;
const SCALE_WOB: f32 = 1.14;
const LO_CLIP: f32 = 0.1;
const LO_BOW_OFFSET: f32 = 0.027;
const LO_WOB_OFFSET: f32 = 0.027;

/// APCA `|Lc|` floor for body text and words on primary, accent or destructive fills.
pub const APCA_BODY: f32 = 75.0;
/// APCA `|Lc|` floor for muted text, links, amber words and code tokens.
pub const APCA_MUTED: f32 = 50.0;
/// APCA `|Lc|` floor for terminal text on any cell background.
pub const APCA_TERMINAL: f32 = 45.0;
/// APCA `|Lc|` floor for faint text (hints, details, shortcuts, times) on varying row backgrounds,
/// and for UI icons.
pub const APCA_FAINT: f32 = 35.0;
/// APCA `|Lc|` floor for small graphical marks (dots, rings, status indicators).
pub const APCA_MARK: f32 = 25.0;

/// Maximum cached `(fg, bg, min_apca)` entries per thread before the table is cleared.
const CACHE_LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    fg: [u32; 4],
    bg: [u32; 4],
    min: u32,
}

impl CacheKey {
    fn new(fg: Hsla, bg: Hsla, min_apca: f32) -> Self {
        let bits = |v: f32| if v == 0.0 { 0u32 } else { v.to_bits() };
        Self {
            fg: [bits(fg.h), bits(fg.s), bits(fg.l), bits(fg.a)],
            bg: [bits(bg.h), bits(bg.s), bits(bg.l), bits(bg.a)],
            min: bits(min_apca),
        }
    }
}

struct ContrastCache {
    entries: HashMap<CacheKey, Hsla>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl ContrastCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            #[cfg(test)]
            hits: 0,
            #[cfg(test)]
            misses: 0,
        }
    }
}

thread_local! {
    static CACHE: RefCell<ContrastCache> = RefCell::new(ContrastCache::new());
}

/// Estimated screen luminance `Y` from sRGB using the SA98G simple power curve.
pub(super) fn screen_luminance(color: Hsla) -> f32 {
    let rgba = color.to_rgb();
    let r = rgba.r.clamp(0.0, 1.0).powf(MAIN_TRC);
    let g = rgba.g.clamp(0.0, 1.0).powf(MAIN_TRC);
    let b = rgba.b.clamp(0.0, 1.0).powf(MAIN_TRC);
    r * S_R_CO + g * S_G_CO + b * S_B_CO
}

/// CIE `L*` perceptual lightness (0 to 100), used in theme tests for subtle surface steps that sit
/// below APCA's text-contrast clip threshold.
#[cfg(test)]
pub(super) fn lightness_lstar(color: Hsla) -> f32 {
    let y = screen_luminance(color);
    if y > 0.008856 {
        116.0 * y.cbrt() - 16.0
    } else {
        903.3 * y
    }
}

fn soft_clamp(y: f32) -> f32 {
    if y < BLK_THRS {
        y + (BLK_THRS - y).powf(BLK_CLMP)
    } else {
        y
    }
}

/// Signed APCA lightness contrast (`Lc`, roughly `-108` to `+106`) of `fg` laid over opaque `bg`.
///
/// Positive values are dark text on a light background; negative values are light text on a dark
/// background. A translucent `fg` is composited over `bg` first.
pub fn apca_contrast(fg: Hsla, bg: Hsla) -> f32 {
    let composited = bg.blend(fg);
    let yt = soft_clamp(screen_luminance(composited));
    let yb = soft_clamp(screen_luminance(bg));

    if (yb - yt).abs() < DELTA_Y_MIN {
        return 0.0;
    }

    if yb > yt {
        let sapc = (yb.powf(NORM_BG) - yt.powf(NORM_TXT)) * SCALE_BOW;
        if sapc < LO_CLIP {
            0.0
        } else {
            (sapc - LO_BOW_OFFSET) * 100.0
        }
    } else {
        let sapc = (yb.powf(REV_BG) - yt.powf(REV_TXT)) * SCALE_WOB;
        if sapc > -LO_CLIP {
            0.0
        } else {
            (sapc + LO_WOB_OFFSET) * 100.0
        }
    }
}

/// Moves `fg`'s lightness (keeping its hue) until `|apca_contrast(result, bg)| >= min_apca`.
///
/// Returns `fg` unchanged when it already meets `min_apca`, and caches results per
/// `(fg, bg, min_apca)`. `bg` should be the opaque painted background behind the text.
pub fn ensure_minimum_contrast(fg: Hsla, bg: Hsla, min_apca: f32) -> Hsla {
    if min_apca <= 0.0 || !min_apca.is_finite() || fg.a <= 0.0 {
        return fg;
    }
    let key = CacheKey::new(fg, bg, min_apca);
    let cached = CACHE.with(|cache| {
        #[cfg(test)]
        {
            let mut cache = cache.borrow_mut();
            if let Some(&hit) = cache.entries.get(&key) {
                cache.hits += 1;
                Some(hit)
            } else {
                cache.misses += 1;
                None
            }
        }
        #[cfg(not(test))]
        {
            cache.borrow().entries.get(&key).copied()
        }
    });
    if let Some(cached) = cached {
        return cached;
    }

    let resolved = compute_minimum_contrast(fg, bg, min_apca);

    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.entries.len() >= CACHE_LIMIT {
            cache.entries.clear();
        }
        cache.entries.insert(key, resolved);
    });
    resolved
}

fn search_lighter(fg: Hsla, bg: Hsla, min_apca: f32) -> Option<Hsla> {
    let extreme = Hsla { l: 1.0, ..fg };
    if -apca_contrast(extreme, bg) < min_apca {
        return None;
    }
    let mut lo = fg.l.clamp(0.0, 1.0);
    let mut hi = 1.0f32;
    for _ in 0..20 {
        let mid = (lo + hi) * 0.5;
        let candidate = Hsla { l: mid, ..fg };
        if -apca_contrast(candidate, bg) >= min_apca {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(Hsla { l: hi, ..fg })
}

fn search_darker(fg: Hsla, bg: Hsla, min_apca: f32) -> Option<Hsla> {
    let extreme = Hsla { l: 0.0, ..fg };
    if apca_contrast(extreme, bg) < min_apca {
        return None;
    }
    let mut lo = 0.0f32;
    let mut hi = fg.l.clamp(0.0, 1.0);
    for _ in 0..20 {
        let mid = (lo + hi) * 0.5;
        let candidate = Hsla { l: mid, ..fg };
        if apca_contrast(candidate, bg) >= min_apca {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(Hsla { l: lo, ..fg })
}

fn solve_lightness(fg: Hsla, bg: Hsla, min_apca: f32) -> Option<Hsla> {
    let yt = screen_luminance(bg.blend(fg));
    let yb = screen_luminance(bg);
    let light_max = -apca_contrast(Hsla { l: 1.0, ..fg }, bg);
    let dark_max = apca_contrast(Hsla { l: 0.0, ..fg }, bg);
    let prefer_light = if (yt - yb).abs() >= DELTA_Y_MIN {
        yt > yb
    } else {
        light_max >= dark_max
    };
    if prefer_light {
        search_lighter(fg, bg, min_apca).or_else(|| search_darker(fg, bg, min_apca))
    } else {
        search_darker(fg, bg, min_apca).or_else(|| search_lighter(fg, bg, min_apca))
    }
}

fn compute_minimum_contrast(fg: Hsla, bg: Hsla, min_apca: f32) -> Hsla {
    if apca_contrast(fg, bg).abs() >= min_apca {
        return fg;
    }
    if let Some(found) = solve_lightness(fg, bg, min_apca) {
        return found;
    }
    if fg.a < 1.0 {
        let opaque = Hsla { a: 1.0, ..fg };
        if apca_contrast(opaque, bg).abs() >= min_apca {
            let mut lo = fg.a.clamp(0.0, 1.0);
            let mut hi = 1.0f32;
            for _ in 0..20 {
                let mid = (lo + hi) * 0.5;
                if apca_contrast(Hsla { a: mid, ..fg }, bg).abs() >= min_apca {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return Hsla { a: hi, ..fg };
        }
        if let Some(found) = solve_lightness(opaque, bg, min_apca) {
            return found;
        }
    }
    // Unreachable floor (e.g. Lc 95 on mid-grey): return the highest-contrast extreme at fg's hue.
    let light = Hsla { l: 1.0, a: 1.0, ..fg };
    let dark = Hsla { l: 0.0, a: 1.0, ..fg };
    if apca_contrast(light, bg).abs() >= apca_contrast(dark, bg).abs() {
        light
    } else {
        dark
    }
}

#[cfg(test)]
pub(super) fn cache_stats() -> (usize, usize, usize) {
    CACHE.with(|cache| {
        let cache = cache.borrow();
        (cache.entries.len(), cache.hits, cache.misses)
    })
}

#[cfg(test)]
pub(super) fn clear_cache() {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.entries.clear();
        cache.hits = 0;
        cache.misses = 0;
    });
}
