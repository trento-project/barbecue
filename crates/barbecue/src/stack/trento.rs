// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A small client for the Trento web API. Paths come from web 3.2.0
//! `lib/trento_web/router.ex`.

use super::checked;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

pub struct Trento {
    base: String,
    http: reqwest::Client,
    access_token: Option<String>,
}

#[derive(Deserialize)]
struct Session {
    access_token: String,
}

#[derive(Deserialize)]
struct ApiKeySettings {
    generated_api_key: String,
}

impl Trento {
    pub fn new(base: &str) -> Result<Trento> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Trento {
            base: base.trim_end_matches('/').to_string(),
            http,
            access_token: None,
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// `GET /api/readyz` answers 200.
    pub async fn ready(&self) -> bool {
        self.http
            .get(self.url("/api/readyz"))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    }

    /// `POST /api/session` with the user name and password.
    pub async fn login(&mut self, user: &str, password: &str) -> Result<()> {
        let response = self
            .http
            .post(self.url("/api/session"))
            .json(&json!({ "username": user, "password": password }))
            .send()
            .await
            .with_context(|| format!("logging in to {}", self.base))?;
        let session: Session = checked(response, "POST /api/session").await?.json().await?;
        self.access_token = Some(session.access_token);
        Ok(())
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let token = self
            .access_token
            .as_deref()
            .context("log in to Trento first")?;
        let response = self
            .http
            .get(self.url(path))
            .bearer_auth(token)
            .send()
            .await
            .with_context(|| format!("GET {}{path}", self.base))?;
        Ok(checked(response, &format!("GET {path}"))
            .await?
            .json()
            .await?)
    }

    /// The key agents send: `GET /api/v1/settings/api_key`, field `generated_api_key`.
    pub async fn api_key(&self) -> Result<String> {
        let settings: ApiKeySettings =
            serde_json::from_value(self.get("/api/v1/settings/api_key").await?)
                .context("reading the API key settings")?;
        Ok(settings.generated_api_key)
    }

    /// `GET /api/v1/hosts`
    pub async fn hosts(&self) -> Result<Vec<Value>> {
        list(self.get("/api/v1/hosts").await?)
    }

    /// `GET /api/v2/clusters`
    pub async fn clusters(&self) -> Result<Vec<Value>> {
        list(self.get("/api/v2/clusters").await?)
    }

    /// `GET /api/v1/databases`
    pub async fn databases(&self) -> Result<Vec<Value>> {
        list(self.get("/api/v1/databases").await?)
    }
}

fn list(value: Value) -> Result<Vec<Value>> {
    match value {
        Value::Array(items) => Ok(items),
        other => anyhow::bail!("expected a list, got {}", other),
    }
}
