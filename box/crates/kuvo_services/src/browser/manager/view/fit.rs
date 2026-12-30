//! A page's own zoom: what the person chose for its site, else what makes it fit where it's shown.
//! The page is laid out wider (or narrower) and drawn at the display's own pixels, as a browser's
//! zoom does, so its text stays sharp, its pictures keep their size, and every place in it is still
//! named by the page's own pixels.
use super::{Living, Resize, Size, bad};
use crate::browser::zoom;
use serde_json::{Value, json};
use std::{io, sync::Arc, time::Duration};

/// No page is fitted smaller than this: its words would be too small to read. (A page a thousand wide
/// still shows whole in the panel as wide as it first opens.)
const SMALLEST: u32 = 48;
/// A page wider than this has something very wide in it. Fitting it would only make it all small.
const WIDEST: u32 = 1400;
/// How many pages' widths are remembered while the browser runs, so one opened again fits at once.
const REMEMBERED: usize = 200;
/// How often one page may be found wider than thought (an app builds itself after it has loaded).
const TIMES: u8 = 3;

/// When a page is measured, in milliseconds one after another.
pub(in crate::browser::manager) const LOADED: &[u64] = &[0, 300, 1200, 2500];
pub(in crate::browser::manager) const CHANGED: &[u64] = &[300, 1200];
/// (Its place was changed, and has stayed so for a moment: a drag isn't measured on its way.)
pub(super) const SETTLED: &[u64] = &[400, 1200, 2500];

/// How wide the page is laid out and how wide it needs to be: what can be scrolled to sideways, or
/// where the page hides that, its tall parts that begin in view (not a drawer waiting beside the
/// page, a row of slides, or what a part of the page scrolls or cuts off itself). Nothing while its
/// styles are still coming.
const MEASURE: &str = r#"(()=>{
const r=document.documentElement,b=document.body;
if(!b||[...document.querySelectorAll('link[rel~=stylesheet]:not([disabled])')].some(l=>l.href&&!l.sheet&&(!l.media||matchMedia(l.media).matches)))return null;
const w=r.clientWidth,h=innerHeight,cut=e=>getComputedStyle(e).overflowX!=='visible';
if(!cut(r)&&!cut(b))return [w,r.scrollWidth];
if(/auto|scroll/.test(getComputedStyle(r).overflowX)||cut(b)&&!cut(r)&&/auto|scroll/.test(getComputedStyle(b).overflowX))return [w,Math.max(r.scrollWidth,b.scrollWidth)];
let most=w,left=2000;
const look=e=>{for(const c of e.children){if(--left<0)return;
const s=getComputedStyle(c),q=c.getBoundingClientRect();
if(s.display==='none'||s.visibility==='hidden'||s.position==='fixed')continue;
const wide=q.width>w+1&&q.height>=h/2&&q.left>=-1&&q.left<w/3,slides=w>0&&Math.round(q.width/w)>1&&Math.abs(q.width-Math.round(q.width/w)*w)<2;
if(wide&&!slides)most=Math.max(most,q.right);
if(s.display==='contents'||!cut(c)||q.width>w+1)look(c);}};
look(b);return [w,Math.ceil(most)];})()"#;

/// A page's zoom as things stand.
#[derive(Default)]
pub(in crate::browser::manager) struct PageZoom {
    site: Option<String>,
    /// The page as its width is remembered: its site and path.
    page: String,
    /// The person's own choice for the site, in percent.
    chosen: Option<u32>,
    /// How wide the page has to be laid out to show whole, where that was found.
    needs: Option<u32>,
    /// How often it was found wider, and whether it only grows with its place.
    found: u8,
    grows: bool,
    /// The measuring under way: a newer one ends it.
    round: u64,
    /// A measuring was left out for an agent's step.
    due: bool,
}

/// How a page is shown: the size its viewer asked for, at the page's zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::browser::manager) struct Shown {
    pub(in crate::browser::manager) asked: Size,
    pub(in crate::browser::manager) percent: u32,
    pub(super) chosen: bool,
}
impl Shown {
    pub(super) fn plain(asked: Size) -> Shown {
        Shown { asked, percent: 100, chosen: false }
    }
    pub(super) fn of(asked: Size, zoom: Option<&PageZoom>) -> Shown {
        let Some(zoom) = zoom else { return Shown::plain(asked) };
        match (zoom.chosen, zoom.needs) {
            (Some(percent), _) => Shown { asked, percent, chosen: true },
            (None, Some(needs)) => Shown { asked, percent: (asked.width * 100 / needs.max(1)).clamp(SMALLEST, 100), chosen: false },
            (None, None) => Shown::plain(asked),
        }
    }
    /// The page's own size: what it's laid out at, and its pixels on the display for each of its own.
    pub(in crate::browser::manager) fn page(&self) -> Size {
        let own = |size: u32| (size * 100 / self.percent).max(1);
        Size {
            width: own(self.asked.width),
            height: own(self.asked.height),
            scale: self.asked.scale * f64::from(self.percent) / 100.,
            zoom: self.asked.zoom,
        }
    }
    pub(super) fn said(&self, target: &str) -> Value {
        let page = self.page();
        json!({"targetId":target,"width":page.width,"height":page.height,"scale":page.scale,"zoom":page.zoom,"percent":self.percent,"chosen":self.chosen})
    }
}

fn page_key(address: &str) -> String {
    url::Url::parse(address).map_or_else(|_| String::new(), |url| format!("{}{}", url.host_str().unwrap_or_default(), url.path()))
}

impl Living {
    /// Another document in the page: its site's zoom, and its width where it was here before.
    pub(in crate::browser::manager) async fn zoom_for(&self, target: &str, address: &str) {
        let _gate = self.zoom_gate.lock().await;
        self.load_zoom(target, address).await;
    }
    async fn load_zoom(&self, target: &str, address: &str) {
        let site = zoom::site(address);
        let chosen = site.as_deref().and_then(|site| zoom::read(&self.home.join("browser"), site));
        let page = page_key(address);
        let mut tabs = self.tabs.lock().await;
        let needs = tabs.widths.get(&page).copied();
        let state = tabs.zooms.entry(target.to_owned()).or_default();
        *state = PageZoom { site, page, chosen, needs, round: state.round + 1, ..PageZoom::default() };
    }
    /// Chrome can announce a tab's address and its document in either order. A viewer may
    /// already be zooming the new site when the document's event is still on its way.
    pub(super) async fn zoom_known(&self, target: &str) -> io::Result<()> {
        let _gate = self.zoom_gate.lock().await;
        self.match_site(target).await
    }
    async fn match_site(&self, target: &str) -> io::Result<()> {
        let (mut address, known) = {
            let tabs = self.tabs.lock().await;
            let tab = tabs.targets.iter().find(|t| t.target_id == target).ok_or_else(|| bad("That page is closed."))?;
            (tab.url.clone(), tabs.zooms.get(target).map(|zoom| zoom.site.clone()))
        };
        if let Some(site) = known {
            if site == zoom::site(&address) {
                return Ok(());
            }
            // When the two disagree, ask Chrome which site is current before changing either's zoom.
            address = self.ask_target(target).await?.url;
            if site == zoom::site(&address) {
                return Ok(());
            }
        }
        self.load_zoom(target, &address).await;
        Ok(())
    }

    /// Zooms the page as the person asked, and every open page of its site with it.
    pub(super) async fn zoom(self: &Arc<Self>, target: &str, to: &str) -> io::Result<()> {
        let gate = self.zoom_gate.lock().await;
        self.match_site(target).await?;
        let (site, chosen, pages) = {
            let mut tabs = self.tabs.lock().await;
            let asked = tabs.viewer_size(target).unwrap_or_default();
            let now = Shown::of(asked, tabs.zooms.get(target)).percent;
            let chosen = match to {
                "in" => Some(zoom::step(now, true)),
                "out" => Some(zoom::step(now, false)),
                "actual" => Some(100),
                "fit" => None,
                _ => return Err(bad("Zoom in, out, to the actual size or to fit.")),
            };
            let site = tabs.zooms.entry(target.to_owned()).or_default().site.clone();
            let mut pages = Vec::new();
            for (id, zoom) in &mut tabs.zooms {
                if id == target || site.is_some() && zoom.site == site {
                    zoom.chosen = chosen;
                    if chosen.is_none() {
                        (zoom.found, zoom.grows) = (0, false);
                    }
                    pages.push(id.clone());
                }
            }
            (site, chosen, pages)
        };
        // Finish the choice before a document can reload it. Never hold the gate while
        // resizing: Chrome may be committing that document as it answers the resize.
        let saved = if let Some(site) = site {
            let browser = self.home.join("browser");
            tokio::task::spawn_blocking(move || zoom::keep(&browser, &site, chosen)).await.map_err(io::Error::other)?
        } else {
            Ok(())
        };
        drop(gate);
        for page in &pages {
            self.resize(page, Resize::Viewer).await?;
            if chosen.is_none() {
                self.fit_soon(page, &[0, 300]);
            }
        }
        saved
    }

    /// Measures the page at each of `after`, and fits it where it's cut off.
    pub(in crate::browser::manager) fn fit_soon(self: &Arc<Self>, target: &str, after: &'static [u64]) {
        let live = Arc::downgrade(self);
        let target = target.to_owned();
        tokio::spawn(async move {
            let round = {
                let Some(live) = live.upgrade() else { return };
                let mut tabs = live.tabs.lock().await;
                let Some(zoom) = tabs.zooms.get_mut(&target) else { return };
                zoom.round += 1;
                zoom.round
            };
            for wait in after {
                tokio::time::sleep(Duration::from_millis(*wait)).await;
                let Some(live) = live.upgrade() else { return };
                if !live.fit(&target, round).await {
                    return;
                }
            }
        });
    }
    /// A measuring left out while an agent worked in the page.
    pub(in crate::browser::manager) async fn fit_due(self: &Arc<Self>, target: &str) {
        let due = self.tabs.lock().await.zooms.get_mut(target).is_some_and(|zoom| std::mem::take(&mut zoom.due));
        if due {
            self.fit_soon(target, CHANGED);
        }
    }
    /// Whether the page is worth measuring again later.
    async fn fit(self: &Arc<Self>, target: &str, round: u64) -> bool {
        let session = {
            let mut tabs = self.tabs.lock().await;
            let working = tabs.working.contains_key(target);
            let watched = tabs.viewer_sizes.values().any(|v| v.target == target);
            let session = tabs.attached.get(target).cloned();
            let Some(zoom) = tabs.zooms.get_mut(target).filter(|zoom| zoom.round == round) else { return false };
            if zoom.chosen.is_some() || zoom.grows || zoom.found >= TIMES {
                return false;
            }
            if working {
                zoom.due = true;
                return true;
            }
            let (true, Some(session)) = (watched, session) else { return true };
            session
        };
        let Some((width, needs)) = self.width_needed(&session).await else { return true };
        if needs <= width + 1 || needs > WIDEST || !self.found(target, round, Some(needs)).await {
            return true;
        }
        let _ = self.resize(target, Resize::Viewer).await;
        // Given more room, a page that only spills over takes more again: it can't be fitted.
        if let Some((wider, now)) = self.width_needed(&session).await
            && now > needs + 1
        {
            let grows = (now - needs) * 2 >= wider.saturating_sub(width) || now > WIDEST;
            if self.found(target, round, (!grows).then_some(now)).await {
                let _ = self.resize(target, Resize::Viewer).await;
            }
        }
        true
    }
    /// Keeps how wide the page has to be (nothing: it only grows). Whether that's news.
    async fn found(&self, target: &str, round: u64, needs: Option<u32>) -> bool {
        let mut tabs = self.tabs.lock().await;
        let Some(zoom) = tabs.zooms.get_mut(target).filter(|zoom| zoom.round == round && zoom.chosen.is_none()) else { return false };
        if needs.is_some() && zoom.needs >= needs {
            return false;
        }
        zoom.needs = needs;
        zoom.found += 1;
        zoom.grows = needs.is_none();
        let page = zoom.page.clone();
        match needs {
            Some(needs) => {
                if tabs.widths.len() >= REMEMBERED {
                    tabs.widths.clear();
                }
                tabs.widths.insert(page, needs);
            }
            None => {
                tabs.widths.remove(&page);
            }
        }
        true
    }
    async fn width_needed(&self, session: &str) -> Option<(u32, u32)> {
        let asked = json!({"expression":MEASURE,"returnByValue":true});
        let answer = self.pipe.call_for("Runtime.evaluate", asked, Some(session), Duration::from_secs(2)).await.ok()?;
        let found = answer["result"]["value"].as_array()?;
        let width = |at: usize| found.get(at)?.as_f64().filter(|w| (1. ..1e6).contains(w)).map(|w| w.ceil() as u32);
        Some((width(0)?, width(1)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(width: u32, chosen: Option<u32>, needs: Option<u32>) -> Shown {
        let asked = Size { width, height: 760, scale: 2., zoom: 1. };
        Shown::of(asked, Some(&PageZoom { chosen, needs, ..PageZoom::default() }))
    }

    #[test]
    fn a_page_is_fitted_only_where_it_needs_to_be_and_never_too_small_to_read() {
        assert_eq!(shown(600, None, None).percent, 100);
        assert_eq!(shown(1200, None, Some(1000)).percent, 100);
        assert_eq!(shown(600, None, Some(1400)).percent, SMALLEST);
        // Its whole width is there, however the percent is rounded.
        for width in 600..1000 {
            let fitted = shown(width, None, Some(1000));
            assert!(fitted.page().width >= 1000, "{width}: {fitted:?}");
        }
        // What the person chose wins, also at 100%.
        assert_eq!(shown(600, Some(100), Some(1000)), Shown { chosen: true, ..Shown::plain(shown(600, None, None).asked) });
    }

    #[test]
    fn at_any_zoom_the_pictures_pixels_are_the_places_own() {
        for percent in zoom::STOPS {
            let shown = shown(601, Some(percent), None);
            let page = shown.page();
            for (own, asked) in [(page.width, 601.), (page.height, 760.)] {
                let left = asked * 2. - f64::from(own) * page.scale;
                assert!((-0.001..=page.scale).contains(&left), "{percent}%: {left}");
            }
        }
    }
}
