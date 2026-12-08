//! Unauthenticated operational probes, outside session and campaign middleware.

use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};
use governor::{DefaultKeyedRateLimiter, Quota, RateLimiter};
use ruphish_application::health::{NotReady, Service};
use std::{num::NonZeroU32, sync::Arc};

struct Probes {
    service: Service,
    failures: DefaultKeyedRateLimiter<NotReady>,
}

/// Mount on every enabled listener; share one service for the whole process.
pub fn router(service: Service) -> Router {
    Router::new()
        .route(
            "/health/live",
            get(|| async { status(StatusCode::OK, r#"{"status":"live"}"#) }),
        )
        .route("/health/ready", get(ready))
        .layer(middleware::map_response(|mut response: Response| async {
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
            response
        }))
        .with_state(Arc::new(Probes {
            service,
            failures: RateLimiter::keyed(Quota::per_minute(NonZeroU32::MIN)),
        }))
}

async fn ready(State(probes): State<Arc<Probes>>) -> Response {
    match probes.service.ready().await {
        Ok(()) => status(StatusCode::OK, r#"{"status":"ready"}"#),
        Err(reason) => {
            if probes.failures.check_key(&reason).is_ok() {
                tracing::warn!(%reason, "readiness_unavailable");
            }
            status(StatusCode::SERVICE_UNAVAILABLE, r#"{"status":"not_ready"}"#)
        }
    }
}

fn status(code: StatusCode, body: &'static str) -> Response {
    (code, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}
