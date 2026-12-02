//! The local app mirrors its Work Queue visibility here. Neither remote
//! computers nor the agent tools may change this computer's choice.

use super::*;
use kuvo_protocol::routes::{
    get_kuvo_work_queue_preferences as get, patch_kuvo_work_queue_preferences as patch,
};
use kuvo_store::queue_preferences;

pub(super) fn register(registry: &mut Registry, home: &Path) {
    let here = home.to_owned();
    registry.register::<get::Spec, _, _>(Access::LocalApp, move |_| {
        let home = here.clone();
        async move {
            let visible = tokio::task::spawn_blocking(move || queue_preferences::read(&home))
                .await
                .map_err(internal)?
                .map_err(internal)?;
            typed(json!({"visible":visible}))
        }
    });
    let here = home.to_owned();
    registry.register::<patch::Spec, _, _>(Access::LocalApp, move |call| {
        let home = here.clone();
        async move {
            let visible = call.body.visible;
            tokio::task::spawn_blocking(move || queue_preferences::write(&home, visible))
                .await
                .map_err(internal)?
                .map_err(internal)?;
            typed(json!({"visible":visible}))
        }
    });
}
