//! The summary and history routes.
use super::*;

pub(super) struct Summary;
impl RouteSpec for Summary {
    type Body = ();
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
        paths: &[],
        method: "GET",
        path: "kuvo/agents/api/kuvo/insights/summary",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: None,
    };
}
impl JsonStatus<200> for Summary {
    type Body = Value;
}
macro_rules! usage_route {
    ($name:ident,$method:literal,$path:literal,$body:ty,$shape:expr,$status:literal) => {
        struct $name;
        impl RouteSpec for $name {
            type Body = $body;
            const ROUTE: &'static Route = &Route {
                relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
                paths: &[],
                method: $method,
                path: $path,
                feature: "",
                answers: &[($status, &Shape::Primitive(Primitive::Any))],
                body: $shape,
            };
        }
        impl JsonStatus<$status> for $name {
            type Body = Value;
        }
    };
}
usage_route!(History, "GET", "kuvo/agents/api/kuvo/usage", (), None, 200);
usage_route!(
    HistoryRefresh,
    "POST",
    "kuvo/agents/api/kuvo/usage/refresh",
    (),
    None,
    200
);
usage_route!(
    HistoryPricing,
    "PUT",
    "kuvo/agents/api/kuvo/usage/pricing",
    Value,
    Some(&Shape::Primitive(Primitive::Any)),
    200
);
usage_route!(
    InsightsRefresh,
    "POST",
    "kuvo/agents/api/kuvo/insights/refresh",
    (),
    None,
    202
);
pub(super) async fn read_history(
    service: Service,
    params: BTreeMap<String, String>,
) -> std::result::Result<Value, Refusal> {
    tokio::task::spawn_blocking(move || {
        service
            .history_view(params)
            .map_err(|e| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, format!("Usage: {e}")))
    })
    .await
    .map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}
pub(super) fn register_history(routes: &mut Registry, service: Service) {
    let get = service.clone();
    routes.register::<History, _, _>(Access::Any, move |call| {
        let service = get.clone();
        let params = crate::artifacts::routes::parse_query(&call.request.path);
        async move {
            read_history(service, params)
                .await
                .map(RouteReply::json::<200>)
        }
    });
    let refresh = service.clone();
    routes.register::<HistoryRefresh, _, _>(Access::Any, move |call| {
        let service = refresh.clone();
        let params = crate::artifacts::routes::parse_query(&call.request.path);
        async move {
            let reader = service.clone();
            let task = tokio::spawn(async move {
                reader.refresh_usage().await;
            });
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), task).await;
            service.request_peer_refresh();
            read_history(service, params)
                .await
                .map(RouteReply::json::<200>)
        }
    });
    let pricing = service.clone();
    routes.register::<HistoryPricing, _, _>(Access::Any, move |call| {
        let service = pricing.clone();
        let params = crate::artifacts::routes::parse_query(&call.request.path);
        async move {
            let model = call.body["codex"]
                .get("fallback")
                .filter(|v| v.is_null() || v.is_string())
                .ok_or_else(|| {
                    Refusal::new(
                        StatusCode::BAD_REQUEST,
                        "Say {codex: {fallback}}: a model, or null for none.",
                    )
                })?;
            let model = if model == "" {
                Value::Null
            } else {
                model.clone()
            };
            let Some(history) = service.history.as_ref() else {
                return Err(Refusal::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Usage settings aren't kept on this computer.",
                ));
            };
            let kept = history.settings.set_codex_fallback(model).await?;
            service.changed_index();
            let mut result = read_history(service, params).await?;
            if let Some(save) = kept["data"].get("save") {
                result["data"]["save"] = save.clone();
            }
            Ok(RouteReply::json::<200>(result))
        }
    });
    routes.register::<InsightsRefresh, _, _>(Access::Any, move |_| {
        let service = service.clone();
        async move {
            service.request_peer_refresh();
            tokio::spawn(async move {
                service.recount().await;
            });
            Ok(RouteReply::json::<202>(json!({"data":{"scanning":true}})))
        }
    });
}
pub fn register(routes: &mut Registry, service: Service) {
    register_views(routes, service.clone());
    register_history(routes, service.clone());
    routes.register::<Summary, _, _>(Access::Any, move |call| {
        let service = service.clone();
        let mut params = crate::artifacts::routes::parse_query(&call.request.path);
        async move {
            validate_period(
                &mut params,
                &super::summary::PERIODS,
                super::summary::PERIOD_WORDS,
            )?;
            if params.get("refresh").is_some_and(|value| value == "1") {
                service.request_peer_refresh();
                let reader = service.clone();
                let task = tokio::spawn(async move {
                    reader.recount().await;
                });
                let _ = tokio::time::timeout(std::time::Duration::from_secs(60), task).await;
            }
            tokio::task::spawn_blocking(move || {
                service
                    .summary_reply(params)
                    .map(RouteReply::json::<200>)
                    .map_err(unavailable)
            })
            .await
            .map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        }
    });
}
