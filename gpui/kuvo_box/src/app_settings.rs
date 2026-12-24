//! The app's own settings, for the agents on your computers (`kuvo/app-settings`, PROTOCOL.md):
//! this computer's box asks for them as the line to it opens, and sends what an agent wishes
//! changed. The app says them again as they change, and what came of each wish.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::BoxClient;
use crate::error::Result;
use crate::line::{Said, Watch};
use crate::transport::Request;

/// What the box asks of this app.
#[derive(Clone, Debug, PartialEq)]
pub enum Asked {
    /// Its settings, as they are now.
    Say,
    Wish(Wish),
}

/// Changes to make in their order, as the app's own controls would.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Wish {
    pub id: String,
    pub changes: Vec<Wished>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Wished {
    pub row: String,
    pub value: Value,
}

/// A wish answered: its id, and why it wasn't made, where it wasn't.
#[derive(Clone, Debug, PartialEq)]
pub struct Answered {
    pub wish: String,
    pub refused: Option<String>,
}

/// The app counts as open for as long as this is kept.
pub struct Following(#[allow(dead_code)] Watch);

impl BoxClient {
    /// `asks` hears each thing the box asks. A box from before this never asks.
    pub fn follow_app_settings(&self, app: &str, asks: impl Fn(Asked) + Send + Sync + 'static) -> Following {
        Following(self.line().watch(format!("kuvo/app-settings/events?app={app}"), move |said| {
            let Said::Data(said) = said else { return };
            if said["say"] == true {
                asks(Asked::Say);
            } else if let Ok(wish) = Wish::deserialize(&said["wish"]) {
                asks(Asked::Wish(wish));
            }
        }))
    }

    /// Says the app's settings (`page`: groups of rows, as a settings page has them), and what
    /// came of a wish.
    pub fn say_app_settings(&self, app: &str, page: &Value, answered: Option<&Answered>) -> Result<()> {
        let mut said = json!({ "app": app, "page": page });
        if let Some(Answered { wish, refused }) = answered {
            said["did"] = json!(wish);
            if let Some(why) = refused {
                said["refused"] = json!(why);
            }
        }
        self.done(&Request::post("kuvo/app-settings", said))
    }
}
