//! Whether sessions work from the Work Queue: the local app changes the setup-wide
//! switch through the main computer. Agents can't.

use super::*;
use kuvo_protocol::routes::{
    get_kuvo_work_queue_preferences as get, patch_kuvo_work_queue_preferences as patch,
};
use kuvo_store::queue_preferences;

async fn saved(home: PathBuf) -> Result<Value, Refusal> {
    tokio::task::spawn_blocking(move || {
        Ok(json!({
            "useWorkQueue":queue_preferences::read_use_work_queue(&home).map_err(internal)?
        }))
    })
    .await
    .map_err(internal)?
}

pub(super) fn register(registry: &mut Registry, home: &Path, setup: SetupHandle) {
    let here = home.to_owned();
    registry.register::<get::Spec, _, _>(Access::LocalApp, move |_| {
        let home = here.clone();
        async move { typed(saved(home).await?) }
    });
    let here = home.to_owned();
    registry.register::<patch::Spec, _, _>(Access::LocalApp, move |call| {
        let home = here.clone();
        let setup = setup.clone();
        async move {
            if let Some(enabled) = call.body.use_work_queue {
                setup.change_queue_use(enabled).await?;
            }
            typed(saved(home).await?)
        }
    });
}
