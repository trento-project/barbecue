// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The HTTP client for the barbecue controller.

use anyhow::{Context, Result};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Ctl {
    pub base: String,
    pub host: String,
    pub http: reqwest::Client,
}

impl Ctl {
    pub fn from_env(connect_timeout: Duration) -> Result<Ctl> {
        let base = std::env::var("BARBECUE_CONTROLLER")
            .context("BARBECUE_CONTROLLER is not set")?
            .trim_end_matches('/')
            .to_string();
        anyhow::ensure!(
            !base.starts_with("https://"),
            "https is not supported for BARBECUE_CONTROLLER (plain http inside the compose network): {base}"
        );
        let host = std::env::var("BARBECUE_HOST").context("BARBECUE_HOST is not set")?;
        let token = std::env::var("BARBECUE_TOKEN").ok();
        Ctl::new(base, host, token.as_deref(), connect_timeout)
    }

    fn new(
        base: String,
        host: String,
        token: Option<&str>,
        connect_timeout: Duration,
    ) -> Result<Ctl> {
        let mut headers = HeaderMap::new();
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
                .context("BARBECUE_TOKEN is not a valid header value")?;
            value.set_sensitive(true);
            headers.insert(AUTHORIZATION, value);
        }
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(connect_timeout)
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Ctl { base, host, http })
    }

    /// A client for the tests, without the environment.
    #[cfg(test)]
    pub fn for_test(base: &str, host: &str, token: Option<&str>) -> Ctl {
        Ctl::new(
            base.to_string(),
            host.to_string(),
            token,
            Duration::from_secs(2),
        )
        .expect("a test client")
    }

    /// The URL of a path below `/v1/hosts/{host}`.
    pub fn host_url(&self, tail: &str) -> String {
        format!("{}/v1/hosts/{}{}", self.base, self.host, tail)
    }
}

/// The root that prefixes every written path. Tests point it at a temp dir.
pub fn root() -> PathBuf {
    std::env::var_os("BARBECUE_ROOT")
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// `root` plus the absolute path `abs`.
pub fn under(root: &Path, abs: &str) -> PathBuf {
    root.join(abs.trim_start_matches('/'))
}
