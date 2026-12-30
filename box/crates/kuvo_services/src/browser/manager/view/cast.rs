use super::{Capture, Living, Picture, ViewKey, bad, text};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use std::{
    io,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::sync::watch;

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Living {
    pub(super) fn class(self: &Arc<Self>, key: &ViewKey, after_resize: bool) -> Arc<Capture> {
        let mut classes = self.captures.lock().unwrap_or_else(|e| e.into_inner());
        classes.retain(|_, class| class.strong_count() > 0);
        if let Some(class) = classes.get(key).and_then(Weak::upgrade) {
            return class;
        }
        let (send, latest) = watch::channel(None);
        let stop = self.pipe.stopping().child_token();
        let class = Arc::new(Capture {
            latest,
            stop: stop.clone(),
        });
        classes.insert(key.clone(), Arc::downgrade(&class));
        let pipe = self.pipe.clone();
        let key = key.clone();
        tokio::spawn(async move {
            while !stop.is_cancelled() {
                // Each size gets a separate CDP session. Stopping a remote stream must
                // never stop the local one or detach the agent's page session.
                let attached = pipe
                    .call(
                        "Target.attachToTarget",
                        json!({"targetId":key.target,"flatten":true}),
                        None,
                    )
                    .await;
                let Ok(attached) = attached else { break };
                let Some(session) = attached["sessionId"].as_str() else {
                    break;
                };
                tokio::select! {
                    _=stop.cancelled()=>{},
                    _=stream(&pipe,session,&key,&send,after_resize)=>{},
                }
                let _ = pipe
                    .call("Target.detachFromTarget", json!({"sessionId":session}), None)
                    .await;
                tokio::select! {
                    _=stop.cancelled()=>break,
                    _=tokio::time::sleep(Duration::from_secs(1))=>{},
                }
            }
        });
        class
    }
}

async fn stream(
    pipe: &super::super::Pipe,
    session: &str,
    key: &ViewKey,
    send: &watch::Sender<Option<Arc<Picture>>>,
    after_resize: bool,
) -> io::Result<()> {
    if after_resize {
        // The metrics reply precedes paint. Starting a cast then can copy the
        // previous surface under the new viewport and send it over the relay.
        // Let Chrome paint between frame callbacks. This waits on the capture
        // task only, and a frozen page must not prevent its picture being seen.
        let _ = pipe.call_for(
            "Runtime.evaluate",
            json!({
                "expression":"new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done())))",
                "awaitPromise":true,
            }),
            Some(session),
            Duration::from_millis(500),
        ).await;
    }
    let mut frames = pipe.frames(session).await?;
    let width = (key.width * key.scale + 50) / 100;
    let height = (key.height * key.scale + 50) / 100;
    pipe.call(
        "Page.startScreencast",
        json!({"format":"jpeg","quality":key.quality,"maxWidth":width,"maxHeight":height,"everyNthFrame":1}),
        Some(session),
    )
    .await?;
    while let Some(params) = frames.recv().await {
        let jpeg = STANDARD.decode(text(&params["data"])).map_err(io::Error::other)?;
        let meta = &params["metadata"];
        let (width, height) = dimensions(&jpeg).unwrap_or((width, height));
        let picture = Picture {
            jpeg,
            width,
            height,
            x: meta["scrollOffsetX"].as_f64().unwrap_or_default(),
            y: meta["scrollOffsetY"].as_f64().unwrap_or_default(),
        };
        send.send_replace(Some(Arc::new(picture)));
        pipe.call(
            "Page.screencastFrameAck",
            json!({"sessionId":params["sessionId"]}),
            Some(session),
        )
        .await?;
    }
    Err(bad("The browser view closed."))
}

// Chrome scales to fit both limits and can round to even pixel sizes. The
// frame header must name the encoded size even during another viewer's resize.
pub(super) fn dimensions(jpeg: &[u8]) -> Option<(u32, u32)> {
    let mut data = jpeg.strip_prefix(&[0xff, 0xd8])?;
    while data.first() == Some(&0xff) {
        let marker = *data.get(1)?;
        let length = u16::from_be_bytes(data.get(2..4)?.try_into().ok()?) as usize;
        if matches!(marker, 0xc0..=0xc2) {
            let height = u16::from_be_bytes(data.get(5..7)?.try_into().ok()?);
            let width = u16::from_be_bytes(data.get(7..9)?.try_into().ok()?);
            return Some((width.into(), height.into()));
        }
        data = data.get(2 + length..)?;
    }
    None
}
