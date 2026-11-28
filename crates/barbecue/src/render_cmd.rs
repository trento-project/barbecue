// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue render`: shows what a host would answer, without running a stack.

use crate::controller::{ApiError, Controller, LONG_POLL, SoapOutcome};
use anyhow::{Context, Result, bail};
use barbecue_core::api::ExecRequest;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::path::PathBuf;

pub struct RenderArgs {
    pub scenario: PathBuf,
    /// The shared template library. Defaults to `templates/` next to the `scenarios/` folder.
    pub templates: Option<PathBuf>,
    pub salt: Option<String>,
    pub host: String,
    /// A command line, split like a shell would, for example `crm_mon -X --inactive`.
    pub command: Option<String>,
    /// The user that `su` would run the command as.
    pub user: Option<String>,
    pub files: bool,
    pub soap: Option<String>,
    pub instance: String,
    /// Actions to apply before rendering.
    pub actions: Vec<String>,
}

pub async fn run(args: RenderArgs) -> Result<()> {
    let templates = match args.templates {
        Some(dir) => dir,
        None => default_templates(&args.scenario)?,
    };
    let controller = Controller::load(
        &args.scenario,
        &templates,
        args.salt.as_deref(),
        None,
        LONG_POLL,
    )?;
    for action in &args.actions {
        controller.action(action).await.map_err(api_error)?;
    }
    if args.command.is_none() && !args.files && args.soap.is_none() {
        bail!("nothing to render: pass --command, --files or --soap");
    }
    let mut exit_code = 0;
    if let Some(line) = &args.command {
        let argv = split(line)?;
        let reply = controller
            .exec(
                &args.host,
                ExecRequest {
                    argv,
                    user: args.user.clone(),
                    stdin: None,
                },
            )
            .await
            .map_err(api_error)?;
        print!("{}", reply.stdout);
        if !reply.stderr.is_empty() {
            eprintln!("{}", reply.stderr);
        }
        if reply.exit_code != 0 {
            eprintln!("exit code {}", reply.exit_code);
            exit_code = reply.exit_code;
        }
    }
    if args.files {
        let files = controller.files(&args.host, 0).await.map_err(api_error)?;
        for file in files.files {
            println!("==> {} (mode {:04o})", file.path, file.mode);
            let bytes = STANDARD.decode(&file.content_b64)?;
            match String::from_utf8(bytes) {
                Ok(text) => print!("{}", with_newline(text)),
                Err(e) => println!("[binary, {} bytes]", e.into_bytes().len()),
            }
        }
    }
    if let Some(operation) = &args.soap {
        let request = format!(
            r#"<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SAPControl:{operation} xmlns:SAPControl="urn:SAPControl"/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
        );
        match controller
            .soap(&args.host, &args.instance, &request)
            .await
            .map_err(api_error)?
        {
            SoapOutcome::Response(xml) => println!("{xml}"),
            SoapOutcome::NoRule(op) => bail!("no SOAP rule for {op}"),
            SoapOutcome::Fault(text) => println!("{}", crate::controller::soap_fault(&text)),
        }
    }
    if exit_code != 0 {
        // The command said so, like the real tool would.
        std::process::exit(exit_code);
    }
    Ok(())
}

fn default_templates(scenario: &std::path::Path) -> Result<PathBuf> {
    let dir = scenario
        .canonicalize()
        .with_context(|| format!("scenario {}", scenario.display()))?;
    let root = dir
        .parent()
        .and_then(std::path::Path::parent)
        .context("the scenario folder has no repository root")?;
    Ok(root.join("templates"))
}

fn with_newline(mut text: String) -> String {
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

fn api_error(error: ApiError) -> anyhow::Error {
    anyhow::anyhow!("{error:?}")
}

/// Splits a command line on spaces. Single and double quotes group words.
fn split(line: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            (None, c) => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        bail!("unterminated quote in {line:?}");
    }
    if in_word {
        words.push(word);
    }
    if words.is_empty() {
        bail!("the command is empty");
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn splits_like_a_shell() {
        assert_eq!(
            split("rpm -q --qf '%{VERSION}' saptune").unwrap(),
            ["rpm", "-q", "--qf", "%{VERSION}", "saptune"]
        );
        assert_eq!(split(r#"a "b c" ''"#).unwrap(), ["a", "b c", ""]);
        assert!(split("a 'b").is_err());
        assert!(split("  ").is_err());
    }
}
