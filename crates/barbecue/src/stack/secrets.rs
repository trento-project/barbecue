// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Generated secrets of a stack, and the env files that hand them to the containers.
//!
//! Each secret is a file in `.barbecue/<project>/` with mode 0600, created once and kept,
//! because the postgres and rabbitmq volumes remember the first passwords.

use super::{StackDir, read_secret, write_private};
use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::fs;
use std::io::Read as _;

pub const CONTROLLER_TOKEN: &str = "controller-token";
pub const ADMIN_PASSWORD: &str = "admin-password";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secrets {
    pub controller_token: String,
    pub admin_password: String,
    pub postgres_password: String,
    pub rabbitmq_password: String,
    pub secret_key_base: String,
    pub wanda_secret_key_base: String,
    pub access_token_secret: String,
    pub refresh_token_secret: String,
    /// The API key the agents send to the controller in collector mode.
    pub collector_api_key: String,
}

impl Secrets {
    pub fn load_or_create(stack: &StackDir) -> Result<Secrets> {
        let get = |name: &str, make: fn() -> Result<String>| -> Result<String> {
            let path = stack.path(name);
            if let Some(value) = read_secret(&path)? {
                return Ok(value);
            }
            let value = make()?;
            write_private(&path, value.as_bytes())?;
            Ok(value)
        };
        Ok(Secrets {
            controller_token: get(CONTROLLER_TOKEN, || token(32))?,
            admin_password: get(ADMIN_PASSWORD, admin_password)?,
            postgres_password: get("postgres-password", || token(24))?,
            rabbitmq_password: get("rabbitmq-password", || token(24))?,
            secret_key_base: get("secret-key-base", key_base)?,
            wanda_secret_key_base: get("wanda-secret-key-base", key_base)?,
            access_token_secret: get("access-token-secret", key_base)?,
            refresh_token_secret: get("refresh-token-secret", key_base)?,
            collector_api_key: get("collector-api-key", || token(40))?,
        })
    }

    /// The AMQP URL of the stack's broker, as the agents and the server see it.
    pub fn facts_service_url(&self) -> String {
        format!("amqp://trento:{}@rabbitmq:5672", self.rabbitmq_password)
    }

    fn database_url(&self, database: &str) -> String {
        format!(
            "ecto://postgres:{}@postgres/{database}",
            self.postgres_password
        )
    }
}

fn random_bytes(n: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0; n];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .context("reading /dev/urandom")?;
    Ok(bytes)
}

const ALPHANUMERIC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Letters and digits only: safe in URLs, env files and compose interpolation.
fn token(len: usize) -> Result<String> {
    let mut out = String::with_capacity(len);
    while out.len() < len {
        for b in random_bytes(len * 2)? {
            // 248 = 4 * 62: drop the bytes above it so every character is equally likely.
            if b < 248 && out.len() < len {
                out.push(char::from(
                    ALPHANUMERIC[usize::from(b) % ALPHANUMERIC.len()],
                ));
            }
        }
    }
    Ok(out)
}

/// 48 random bytes in base64. web derives its vault key from the first 32 decoded bytes.
fn key_base() -> Result<String> {
    Ok(STANDARD.encode(random_bytes(48)?))
}

/// A password that web 3.2.0 accepts for the admin user. `Trento.Release.init()` fails on
/// one it rejects.
pub fn admin_password() -> Result<String> {
    loop {
        let candidate = token(20)?;
        if valid_trento_password(&candidate) {
            return Ok(candidate);
        }
    }
}

/// The password rules of web 3.2.0 `lib/trento/users/user.ex`: at least 8 characters, no
/// character three times in a row, and no 4 characters in sequence from `0123456789` (and 0
/// after 9), `a-z` or `A-Z`.
pub fn valid_trento_password(password: &str) -> bool {
    const SEQUENCES: [&str; 3] = [
        "01234567890",
        "abcdefghijklmnopqrstuvwxyz",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    ];
    let chars: Vec<char> = password.chars().collect();
    if chars.len() < 8 {
        return false;
    }
    if chars.windows(3).any(|w| w[0] == w[1] && w[1] == w[2]) {
        return false;
    }
    !SEQUENCES.iter().any(|sequence| {
        sequence
            .as_bytes()
            .windows(4)
            .any(|w| password.contains(std::str::from_utf8(w).unwrap_or_default()))
    })
}

/// Writes the env files, the postgres init script and the agent build context folder.
pub fn write_stack_files(stack: &StackDir, s: &Secrets) -> Result<()> {
    let amqp = s.facts_service_url();
    let files = [
        (
            "barbecue.env",
            format!("BARBECUE_TOKEN={}\n", s.controller_token),
        ),
        (
            "postgres.env",
            format!("POSTGRES_PASSWORD={}\n", s.postgres_password),
        ),
        (
            "rabbitmq.env",
            format!("RABBITMQ_DEFAULT_PASS={}\n", s.rabbitmq_password),
        ),
        (
            "wanda.env",
            format!(
                "DATABASE_URL={}\nSECRET_KEY_BASE={}\nAMQP_URL={amqp}\n",
                s.database_url("wanda"),
                s.wanda_secret_key_base
            ),
        ),
        (
            "web.env",
            format!(
                "DATABASE_URL={}\nEVENTSTORE_URL={}\nSECRET_KEY_BASE={}\nACCESS_TOKEN_ENC_SECRET={}\nREFRESH_TOKEN_ENC_SECRET={}\nAMQP_URL={amqp}\nADMIN_PASSWORD={}\n",
                s.database_url("trento"),
                s.database_url("trento_event_store"),
                s.secret_key_base,
                s.access_token_secret,
                s.refresh_token_secret,
                s.admin_password
            ),
        ),
    ];
    for (name, content) in files {
        write_private(&stack.path(name), content.as_bytes())?;
    }
    // The apps migrate their databases but do not create them.
    write_private(
        &stack.path("postgres-init.sql"),
        b"CREATE DATABASE trento;\nCREATE DATABASE trento_event_store;\nCREATE DATABASE wanda;\n",
    )?;
    // The postgres container reads the script as its own user.
    set_mode(&stack.path("postgres-init.sql"), 0o644)?;
    let agent = stack.path("agent");
    fs::create_dir_all(&agent).with_context(|| format!("creating {}", agent.display()))?;
    Ok(())
}

fn set_mode(path: &std::path::Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .with_context(|| format!("setting the mode of {}", path.display()))
}
