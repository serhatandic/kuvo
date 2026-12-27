//! The reset routes.
use super::*;

pub async fn refusal_words(error: Refusal) -> String {
    use http_body_util::BodyExt;
    let reply = error.reply();
    let value = match reply.body.collect().await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes.to_bytes()).unwrap_or_default(),
        Err(_) => Value::Null,
    };
    value["message"]
        .as_str()
        .unwrap_or("Couldn't use the reset.")
        .to_owned()
}
pub(super) struct Reset;
impl RouteSpec for Reset {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
        paths: &[],
        method: "POST",
        path: "kuvo/agents/api/kuvo/limits/reset",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for Reset {
    type Body = Value;
}
pub(super) struct Always;
impl RouteSpec for Always {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
        paths: &[],
        method: "PUT",
        path: "kuvo/agents/api/kuvo/limits/reset/always",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for Always {
    type Body = Value;
}
pub fn register(routes: &mut Registry, resets: Resets) {
    let post = resets.clone();
    routes.register::<Reset, _, _>(Access::Any, move |call| {
        let resets = post.clone();
        async move {
            let body: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
            let row = body["row"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| bad("Say which account (row)."))?;
            let answer = if let Some(confirm) = body.get("confirm") {
                let confirm = confirm
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| bad("That isn't a confirmation."))?;
                // A disconnected client must not interrupt a spend after it was journaled.
                let (row, confirm, by, unasked) = (
                    row.to_owned(),
                    confirm.to_owned(),
                    body["by"].as_str().map(str::to_owned),
                    body["unasked"] == true,
                );
                tokio::spawn(
                    async move { resets.spend(&row, &confirm, by.as_deref(), unasked).await },
                )
                .await
                .map_err(failure)??
            } else {
                resets.offer(row).await?
            };
            Ok(RouteReply::json::<200>(json!({"data":answer})))
        }
    });
    routes.register::<Always, _, _>(Access::Any, move |call| {
        let resets = resets.clone();
        async move {
            let body: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
            let row = body["row"].as_str();
            let provider = body["provider"].as_str();
            let on = body["always"]
                .as_bool()
                .filter(|_| row.is_some() || provider.is_some())
                .ok_or_else(|| bad("Say which account (row or provider), and always."))?;
            resets.always(row, provider, on).await?;
            Ok(RouteReply::json::<200>(json!({"data":{}})))
        }
    });
}
