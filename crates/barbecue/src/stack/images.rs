// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Where the images of a stack come from. `barbecue up` builds them from the checkout, or,
//! with `--images <registry>`, pulls the ones that the release workflow publishes
//! (`.github/workflows/release.yml`).

use super::compose::{AGENT_VERSION, AgentSource};
use anyhow::{Result, bail, ensure};

/// The repository names below the registry, for example
/// `ghcr.io/trento-project/barbecue-fakehost`.
pub const FAKEHOST_REPOSITORY: &str = "barbecue-fakehost";
pub const CONTROLLER_REPOSITORY: &str = "barbecue-controller";
/// A docker tag has at most 128 characters.
const MAX_TAG: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Images {
    /// Build both images from the checkout.
    Build,
    /// Pull `<registry>/barbecue-fakehost:<tag>-agent-3.2.0` and
    /// `<registry>/barbecue-controller:<tag>`.
    Prebuilt { registry: String, tag: String },
}

impl Images {
    pub fn build(&self) -> bool {
        matches!(self, Images::Build)
    }

    /// The prebuilt fake-host image. Its tag names the agent version it carries.
    pub fn fakehost(&self) -> Option<String> {
        match self {
            Images::Build => None,
            Images::Prebuilt { registry, tag } => Some(format!(
                "{registry}/{FAKEHOST_REPOSITORY}:{tag}{}",
                agent_suffix()
            )),
        }
    }

    /// The prebuilt controller image.
    pub fn controller(&self) -> Option<String> {
        match self {
            Images::Build => None,
            Images::Prebuilt { registry, tag } => {
                Some(format!("{registry}/{CONTROLLER_REPOSITORY}:{tag}"))
            }
        }
    }
}

fn agent_suffix() -> String {
    format!("-agent-{AGENT_VERSION}")
}

/// The images of `barbecue up`. `registry` and `tag` come from `--images` and
/// `--images-tag` or their environment variables; an empty value counts as unset.
/// `release` is the version of a released CLI (`crate::release::VERSION`): it is the tag
/// when `--images` comes alone.
pub fn resolve(
    registry: Option<&str>,
    tag: Option<&str>,
    release: Option<&str>,
    build: bool,
    agent_source: &AgentSource,
) -> Result<Images> {
    let registry = registry
        .map(|r| r.trim_end_matches('/'))
        .filter(|r| !r.is_empty());
    let tag = tag.filter(|t| !t.is_empty());
    let Some(registry) = registry else {
        ensure!(
            tag.is_none(),
            "--images-tag (BARBECUE_IMAGES_TAG) needs --images (BARBECUE_IMAGES), the registry to pull from, for example ghcr.io/trento-project"
        );
        return Ok(Images::Build);
    };
    ensure!(
        !build,
        "--build builds the images from a barbecue checkout, and --images (BARBECUE_IMAGES) pulls prebuilt ones: pass only one of them"
    );
    ensure!(
        *agent_source == AgentSource::Rpm,
        "--agent-source {}: the prebuilt images carry the agent {AGENT_VERSION} RPM only; drop --images (BARBECUE_IMAGES) to build an image with this agent",
        agent_source.kind()
    );
    let tag = match (tag, release) {
        (Some(tag), _) => tag,
        (None, Some(version)) => version,
        (None, None) => bail!(
            "this barbecue is a local build and has no version to pull: pass --images-tag (BARBECUE_IMAGES_TAG), for example main"
        ),
    };
    ensure!(
        valid_tag(tag),
        "images tag {tag:?} is not a docker tag: use letters, digits, _, . and -, start with a letter, digit or _, and keep it at most {} characters long",
        MAX_TAG - agent_suffix().len()
    );
    Ok(Images::Prebuilt {
        registry: registry.to_string(),
        tag: tag.to_string(),
    })
}

/// The tag must stay valid with the agent suffix of the fake-host image appended.
fn valid_tag(tag: &str) -> bool {
    tag.len() + agent_suffix().len() <= MAX_TAG
        && tag
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}
