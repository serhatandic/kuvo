//! Chrome takes physical pixels at startup and logical pixels through DevTools.
use super::super::view::Size;
use super::Pipe;
use kuvo_os::display::{self, Display};
use serde_json::json;
use std::io;

const FRAME: u32 = 100;
const SCALE: u32 = 2;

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
    pub(super) async fn work_area(&self, session: &str) -> io::Result<()> {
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

    pub(in crate::browser::manager) async fn set_viewport(
        &self,
        session: &str,
        size: Size,
    ) -> io::Result<()> {
        let d = self.desktop.fit(size);
        // Each Kuvo tab opens in its own window. A popup doesn't always have
        // bounds we can set, so keep the viewport working independently.
        if let Ok(window) = self
            .call("Browser.getWindowForTarget", json!({}), Some(session))
            .await
            && let Some(id) = window["windowId"].as_i64()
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
        self.call("Emulation.setDeviceMetricsOverride",json!({
            "width":size.width,"height":size.height,"deviceScaleFactor":size.scale,"mobile":false,
            "screenWidth":d.width,"screenHeight":d.height,
        }),Some(session)).await?;
        Ok(())
    }
}
