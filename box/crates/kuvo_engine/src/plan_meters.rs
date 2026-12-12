//! How near a conversation's plan is to the caps its turns are held at: the same account, model
//! and same-plan leads its next turn is checked against, and the same accepted readings.

use std::time::Duration;

use serde_json::Value;

use crate::{Engine, PlanMeter};

impl Engine {
    /// `session`'s 5-hour and weekly limits as its caps meet them. None where its saved state or
    /// its account's reading isn't here (yet): what's missing says nothing of how much is used.
    pub async fn plan_meters(&self, session: &str) -> Option<Vec<PlanMeter>> {
        let models = self.agent_models.clone()?;
        let source = self.agent_source()?;
        let context = tokio::time::timeout(Duration::from_secs(1), source.plan_limit_context(session)).await.ok()?.ok()??;
        let lead = self.plan_cap_lead(session).await?;
        let conversations: Vec<String> = lead["conversations"].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        let mut meters = models.plan_meters(&context.provider, &context.model, &conversations)?;
        for cap in meters.iter_mut().filter_map(|meter| meter.cap.as_mut()) {
            if let Some(whose) = &cap.whose {
                cap.name = crate::queue::limit::bot_name(self, whose).await;
            }
        }
        Some(meters)
    }
}
