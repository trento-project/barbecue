// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The SAPControl SOAP server on a unix socket. It forwards every request to the controller.
//!
//! An answer of the controller names the model generation it comes from
//! ([`GENERATION_HEADER`]). The server hands it to the agent only once the files of that
//! generation are written, or after [`SYNC_WAIT`]: the agent reads the sapcontrol folder right
//! after GetSystemInstanceList, and the file name must carry the status of the answer.

use crate::ctl::{Ctl, under};
use anyhow::{Context, Result};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use barbecue_core::api::GENERATION_HEADER;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UnixListener;
use tokio::sync::watch;

/// The longest time an answer waits for the files of its generation.
const SYNC_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct Forward {
    ctl: Arc<Ctl>,
    instance: String,
    /// The generation of the files on disk.
    synced: watch::Receiver<u64>,
}

/// Binds `/tmp/.sapstream5{nn}13` and serves it in the background.
/// The agent v3.2.0 dials that path (sapcontrolapi/webservice.go:233). `synced` gives the
/// generation of the files that the host has written.
pub fn serve(
    root: &Path,
    ctl: Arc<Ctl>,
    instance: &str,
    synced: watch::Receiver<u64>,
) -> Result<()> {
    anyhow::ensure!(
        instance.len() == 2 && instance.bytes().all(|b| b.is_ascii_digit()),
        "ignoring SAP instance {instance:?}: it must be two digits"
    );
    let socket = under(root, &format!("/tmp/.sapstream5{instance}13"));
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(&socket);
    let listener =
        UnixListener::bind(&socket).with_context(|| format!("cannot bind {}", socket.display()))?;
    let app = Router::new().fallback(forward).with_state(Forward {
        ctl,
        instance: instance.to_string(),
        synced,
    });
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("fakehost: SOAP socket {} stopped: {e}", socket.display());
        }
    });
    Ok(())
}

async fn forward(State(f): State<Forward>, headers: HeaderMap, body: Bytes) -> Response {
    let url = f.ctl.host_url(&format!("/soap/{}", f.instance));
    let mut request = f
        .ctl
        .http
        .post(url)
        .header(header::CONTENT_TYPE, "text/xml")
        .body(body);
    if let Some(action) = headers.get("soapaction") {
        request = request.header("SOAPAction", action.as_bytes());
    }
    match request.send().await {
        Ok(resp) => {
            let status =
                StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let generation = resp
                .headers()
                .get(GENERATION_HEADER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            if let Some(generation) = generation {
                wait_synced(f.synced.clone(), generation).await;
            }
            match resp.bytes().await {
                Ok(bytes) => (status, [(header::CONTENT_TYPE, "text/xml")], bytes).into_response(),
                Err(e) => bad_gateway(&e.to_string()),
            }
        }
        Err(e) => bad_gateway(&e.to_string()),
    }
}

/// Waits until the files of `generation` or a later one are on disk, at most [`SYNC_WAIT`].
async fn wait_synced(mut synced: watch::Receiver<u64>, generation: u64) {
    let wait = synced.wait_for(|written| *written >= generation);
    if tokio::time::timeout(SYNC_WAIT, wait).await.is_err() {
        eprintln!(
            "fakehost: the files of generation {generation} are not written after {SYNC_WAIT:?}, answering anyway"
        );
    }
}

fn bad_gateway(reason: &str) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        format!("barbecue: controller unreachable: {reason}"),
    )
        .into_response()
}
