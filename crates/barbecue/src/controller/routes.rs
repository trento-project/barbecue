// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The HTTP API. Handlers only translate; the logic lives in `state`.

use super::soap;
use super::state::{ApiError, CallFilter, Controller, ResetRequest, SoapOutcome};
use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use barbecue_core::api::{
    AgentSettings, CallRecord, ExecRequest, ExecResponse, HostFiles, HostInfo, StateView,
};
use barbecue_core::model::Patch;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

type Shared = State<Arc<Controller>>;
type ApiResult<T> = Result<T, ApiError>;

pub fn router(controller: Arc<Controller>, token: Option<String>) -> Router {
    let api = Router::new()
        .route("/v1/state", get(state))
        .route("/v1/actions/{name}", post(action))
        .route("/v1/patches", post(patches))
        .route("/v1/reset", post(reset))
        .route("/v1/hosts", get(hosts))
        .route("/v1/hosts/{host}", get(host))
        .route("/v1/hosts/{host}/files", get(files))
        .route("/v1/hosts/{host}/exec", post(exec))
        .route("/v1/hosts/{host}/soap/{instance}", post(soap_call))
        .route("/v1/hosts/{host}/agent-config", get(agent_config))
        .route("/v1/agent-settings", put(agent_settings))
        .route("/v1/calls", get(calls))
        .with_state(controller);
    let api = match token {
        Some(token) => api.layer(middleware::from_fn_with_state(
            Arc::new(token),
            require_token,
        )),
        None => api,
    };
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .merge(api)
}

/// Compares in time that depends only on the longer length, not on the matching prefix.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

async fn require_token(State(token): State<Arc<String>>, request: Request, next: Next) -> Response {
    let given = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if given.is_some_and(|g| constant_time_eq(g.as_bytes(), token.as_bytes())) {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({ "error": "a valid bearer token is required" })),
        )
            .into_response()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, body) = match self {
            ApiError::NotFound(error) => (StatusCode::NOT_FOUND, json!({ "error": error })),
            ApiError::BadRequest(error) => (StatusCode::BAD_REQUEST, json!({ "error": error })),
            ApiError::Unavailable(error) => {
                (StatusCode::SERVICE_UNAVAILABLE, json!({ "error": error }))
            }
            ApiError::Template { template, error } => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": error, "template": template }),
            ),
            ApiError::Internal(error) => {
                (StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": error }))
            }
        };
        (status, Json(body)).into_response()
    }
}

async fn state(State(c): Shared) -> Json<StateView> {
    Json(c.state().await)
}

async fn action(State(c): Shared, Path(name): Path<String>) -> ApiResult<Json<StateView>> {
    Ok(Json(c.action(&name).await?))
}

async fn patches(State(c): Shared, Json(patches): Json<Vec<Patch>>) -> ApiResult<Json<StateView>> {
    Ok(Json(c.patches(&patches).await?))
}

async fn reset(State(c): Shared, body: Bytes) -> ApiResult<Json<StateView>> {
    let request: ResetRequest = if body.iter().all(u8::is_ascii_whitespace) {
        ResetRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::BadRequest(e.to_string()))?
    };
    Ok(Json(c.reset(request).await?))
}

async fn hosts(State(c): Shared) -> Json<Vec<HostInfo>> {
    Json(c.hosts().await)
}

async fn host(State(c): Shared, Path(host): Path<String>) -> ApiResult<Json<HostInfo>> {
    Ok(Json(c.host(&host).await?))
}

#[derive(Deserialize)]
struct FilesQuery {
    after: Option<u64>,
}

async fn files(
    State(c): Shared,
    Path(host): Path<String>,
    Query(query): Query<FilesQuery>,
) -> ApiResult<Json<HostFiles>> {
    Ok(Json(c.files(&host, query.after.unwrap_or(0)).await?))
}

async fn exec(
    State(c): Shared,
    Path(host): Path<String>,
    Json(request): Json<ExecRequest>,
) -> ApiResult<Json<ExecResponse>> {
    Ok(Json(c.exec(&host, request).await?))
}

async fn soap_call(
    State(c): Shared,
    Path((host, instance)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Response> {
    let xml = String::from_utf8_lossy(&body);
    let xml_type = [(header::CONTENT_TYPE, "text/xml; charset=utf-8")];
    Ok(match c.soap(&host, &instance, &xml).await? {
        SoapOutcome::Response(envelope) => (xml_type, envelope).into_response(),
        SoapOutcome::NoRule(operation) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            xml_type,
            soap::fault(&format!("barbecue: no rule for SOAP operation {operation}")),
        )
            .into_response(),
    })
}

async fn agent_config(State(c): Shared, Path(host): Path<String>) -> ApiResult<Response> {
    let yaml = c.agent_config(&host).await?;
    Ok(([(header::CONTENT_TYPE, "text/yaml; charset=utf-8")], yaml).into_response())
}

async fn agent_settings(State(c): Shared, Json(settings): Json<AgentSettings>) -> StatusCode {
    c.set_agent_settings(settings).await;
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct CallsQuery {
    after: Option<u64>,
    host: Option<String>,
    kind: Option<String>,
    unmatched: Option<bool>,
}

async fn calls(State(c): Shared, Query(query): Query<CallsQuery>) -> Json<Vec<CallRecord>> {
    Json(
        c.calls(&CallFilter {
            after: query.after,
            host: query.host,
            kind: query.kind,
            unmatched: query.unmatched,
        })
        .await,
    )
}
