//! Chrome takes physical pixels at startup and logical pixels through DevTools.
use super::super::view::{Shown, Size};
use super::Pipe;
use kuvo_os::display::{self, Display};
use serde_json::json;
use std::io;

const FRAME: u32 = 100;
const SCALE: u32 = 2;

impl Shown {
    // Chrome's surface uses the launch density. A denser display needs a
    // larger surface. A less dense one gets a smaller JPEG from the cast.
    fn surface_ratio(self) -> f64 {
        (self.asked.scale / f64::from(SCALE)).max(1.)
    }

    /// Chrome composites and hit-tests in surface coordinates. Its emulated
    /// devicePixelRatio alone changes neither when the surface is fixed.
    pub(in crate::browser::manager) fn surface_scale(self) -> f64 {
        self.surface_ratio() * f64::from(self.percent) / 100.
    }
}

#[derive(Clone, Copy)]
pub(super) struct Desktop(Display);

impl Desktop {
    pub(super) async fn current() -> Self {
        Self(display::primary().await.unwrap_or(Display {
            width: 1920,
            height: 1080,
            left: 0,
            top: 0,
            right: 0,
            bottom: 40,
        }))
    }

    // A remote viewer can be larger than this computer's display.
    fn fit(self, size: Size) -> Display {
        let d = self.0;
        Display {
            width: d.width.max(size.width + d.left + d.right),
            height: d.height.max(size.height + FRAME + d.top + d.bottom),
            ..d
        }
    }

    pub(super) fn arguments(self) -> [String; 4] {
        let size = Size::default();
        let d = self.fit(size);
        [
            format!("--force-device-scale-factor={SCALE}"),
            format!(
                "--screen-info={{{}x{} workAreaLeft={} workAreaTop={} workAreaRight={} workAreaBottom={}}}",
                d.width * SCALE,
                d.height * SCALE,
                d.left * SCALE,
                d.top * SCALE,
                d.right * SCALE,
                d.bottom * SCALE
            ),
            format!("--window-position={},{}", d.left, d.top),
            format!("--window-size={},{}", size.width, size.height + FRAME),
        ]
    }
}

impl Pipe {
    // Device metrics emulation replaces Chrome's available rectangle with the
    // whole screen. CDP has no work-area fields. Keep the desktop insets across
    // changes of viewer size and density, including in cross-process frames.
    pub(in crate::browser::manager) async fn work_area(&self, session: &str) -> io::Result<()> {
        let d = self.desktop.0;
        let source = format!(
            r#"Object.defineProperties(screen, {{
            availLeft: {{ configurable: true, get() {{ return {}; }} }},
            availTop: {{ configurable: true, get() {{ return {}; }} }},
            availWidth: {{ configurable: true, get() {{ return this.width - {}; }} }},
            availHeight: {{ configurable: true, get() {{ return this.height - {}; }} }}
        }});"#,
            d.left,
            d.top,
            d.left + d.right,
            d.top + d.bottom
        );
        self.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source":source,"runImmediately":true}),
            Some(session),
        )
        .await?;
        Ok(())
    }

    /// Lay out the page in CSS pixels and fit it to the viewer's surface.
    pub(in crate::browser::manager) async fn set_viewport(
        &self,
        session: &str,
        shown: Shown,
    ) -> io::Result<()> {
        let size = shown.asked;
        let page = shown.page();
        let d = self.desktop.fit(size);
        // Chrome clamps a narrow native window to its minimum width and can
        // resize the surface again after the metrics override. Grow the window
        // only when needed. The compositor surface follows the panel below.
        if let Ok(window) = self
            .call("Browser.getWindowForTarget", json!({}), Some(session))
            .await
            && let Some(id) = window["windowId"].as_i64()
            && (window["bounds"]["width"].as_u64().unwrap_or_default() < u64::from(size.width)
                || window["bounds"]["height"].as_u64().unwrap_or_default() < u64::from(size.height + FRAME))
        {
            let bounds =
                json!({"width":size.width,"height":size.height+FRAME,"left":d.left,"top":d.top});
            let _ = self
                .call(
                    "Browser.setWindowBounds",
                    json!({"windowId":id,"bounds":bounds}),
                    Some(session),
                )
                .await;
        }
        let ratio = shown.surface_ratio();
        let surface = json!({
            "width": (f64::from(size.width) * ratio).ceil() as u32,
            "height": (f64::from(size.height) * ratio).ceil() as u32,
        });
        self.call("Emulation.setVisibleSize", surface, Some(session)).await?;
        self.call("Emulation.setDeviceMetricsOverride",json!({
            "dontSetVisibleSize":true,"scale":shown.surface_scale(),
            "width":page.width,"height":page.height,"deviceScaleFactor":page.scale,"mobile":false,
            "screenWidth":d.width,"screenHeight":d.height,
        }),Some(session)).await?;
        Ok(())
    }
}
