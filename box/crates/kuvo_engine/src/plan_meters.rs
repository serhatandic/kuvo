//! How near a conversation's plan is to the caps its turns are held at: the same account, model
//! and same-plan leads its next turn is checked against, and the same accepted readings.

use crate::{Engine, PlanMeter, queue::limit};

impl Engine {
    /// `session`'s 5-hour and weekly limits as its caps meet them. None where its saved state, a
    /// lead's or its account's reading isn't here (yet): what's missing says nothing of how much is
    /// used, or which cap holds.
    pub async fn plan_meters(&self, session: &str) -> Option<Vec<PlanMeter>> {
        let models = self.agent_models.clone()?;
        let (provider, model, conversations) = limit::meter_context(self, session).await?;
        let mut meters = models.plan_meters(&provider, &model, &conversations)?;
        for cap in meters.iter_mut().filter_map(|meter| meter.cap.as_mut()) {
            if let Some(whose) = &cap.whose {
                cap.name = limit::bot_name(self, whose).await;
            }
        }
        Some(meters)
    }
}
