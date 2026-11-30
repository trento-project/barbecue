// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue up --images <registry> [--images-tag <tag>]`: which images a stack pulls, and
//! the flag combinations that `up` refuses.

use barbecue::stack::compose::AgentSource;
use barbecue::stack::images::{self, Images};
use std::path::Path;
use std::process::{Command, Output};

const REGISTRY: &str = "ghcr.io/trento-project";

fn prebuilt(registry: &str, tag: &str) -> Images {
    Images::Prebuilt {
        registry: registry.into(),
        tag: tag.into(),
    }
}

fn refusal(
    registry: Option<&str>,
    tag: Option<&str>,
    release: Option<&str>,
    build: bool,
    source: &AgentSource,
) -> String {
    format!(
        "{:#}",
        images::resolve(registry, tag, release, build, source).unwrap_err()
    )
}

/// Without `--images` nothing changes: a local build and a released one both build the
/// images from the checkout, as `barbecue up` always did.
#[test]
fn without_images_the_stack_builds_its_own() {
    for release in [None, Some("0.1.0")] {
        let images = images::resolve(None, None, release, false, &AgentSource::Rpm).unwrap();
        assert_eq!(images, Images::Build, "{release:?}");
        assert_eq!(images.fakehost(), None);
        assert_eq!(images.controller(), None);
    }
    // `--build` keeps its meaning.
    let images = images::resolve(None, None, None, true, &AgentSource::Rpm).unwrap();
    assert_eq!(images, Images::Build);
}

#[test]
fn images_and_a_tag_name_the_published_images() {
    let images = images::resolve(
        Some(REGISTRY),
        Some("0.1.0"),
        None,
        false,
        &AgentSource::Rpm,
    )
    .unwrap();
    assert_eq!(images, prebuilt(REGISTRY, "0.1.0"));
    assert_eq!(
        images.fakehost().as_deref(),
        Some("ghcr.io/trento-project/barbecue-fakehost:0.1.0-agent-3.2.0")
    );
    assert_eq!(
        images.controller().as_deref(),
        Some("ghcr.io/trento-project/barbecue-controller:0.1.0")
    );
}

/// A CLI built for tag v0.1.0 pulls the images of 0.1.0 when only `--images` is given. An
/// explicit tag still wins, for example `main`.
#[test]
fn a_released_cli_defaults_to_the_images_of_its_own_version() {
    let images = images::resolve(
        Some(REGISTRY),
        None,
        Some("0.1.0"),
        false,
        &AgentSource::Rpm,
    )
    .unwrap();
    assert_eq!(images, prebuilt(REGISTRY, "0.1.0"));

    let images = images::resolve(
        Some(REGISTRY),
        Some("main"),
        Some("0.1.0"),
        false,
        &AgentSource::Rpm,
    )
    .unwrap();
    assert_eq!(images, prebuilt(REGISTRY, "main"));
}

/// A local build has no version, so it cannot guess a tag.
#[test]
fn a_local_build_needs_an_images_tag() {
    let error = refusal(Some(REGISTRY), None, None, false, &AgentSource::Rpm);
    assert!(error.contains("--images-tag"), "{error}");
    assert!(error.contains("BARBECUE_IMAGES_TAG"), "{error}");
    assert!(error.contains("local build"), "{error}");
}

#[test]
fn build_is_refused_with_prebuilt_images() {
    for release in [None, Some("0.1.0")] {
        let error = refusal(
            Some(REGISTRY),
            Some("0.1.0"),
            release,
            true,
            &AgentSource::Rpm,
        );
        assert!(error.contains("--build"), "{error}");
        assert!(error.contains("--images"), "{error}");
    }
}

#[test]
fn an_images_tag_needs_a_registry() {
    let error = refusal(None, Some("0.1.0"), None, false, &AgentSource::Rpm);
    assert!(error.contains("--images-tag"), "{error}");
    assert!(error.contains("BARBECUE_IMAGES"), "{error}");
}

/// The published fake-host image carries the agent RPM. Another agent source needs a build.
#[test]
fn prebuilt_images_carry_the_rpm_agent_only() {
    for source in ["git:main", "file:/tmp/trento-agent"] {
        let source: AgentSource = source.parse().unwrap();
        let error = refusal(Some(REGISTRY), Some("0.1.0"), None, false, &source);
        assert!(error.contains("--agent-source"), "{error}");
        assert!(error.contains(source.kind()), "{error}");
    }
}

/// An empty environment variable counts as unset, and a trailing slash does not double.
#[test]
fn empty_values_count_as_unset_and_a_trailing_slash_is_dropped() {
    let images = images::resolve(Some(""), Some(""), None, false, &AgentSource::Rpm).unwrap();
    assert_eq!(images, Images::Build);

    let images = images::resolve(
        Some("localhost/"),
        Some("0.0.0-test"),
        None,
        false,
        &AgentSource::Rpm,
    )
    .unwrap();
    assert_eq!(
        images.controller().as_deref(),
        Some("localhost/barbecue-controller:0.0.0-test")
    );
}

/// The tag goes into two image references, one of them with `-agent-3.2.0` appended.
#[test]
fn an_images_tag_must_be_a_docker_tag() {
    let too_long = "a".repeat(117);
    for bad in ["bad tag", "-rc1", ".hidden", "v1/2", too_long.as_str()] {
        let error = refusal(Some(REGISTRY), Some(bad), None, false, &AgentSource::Rpm);
        assert!(error.contains("tag"), "{bad:?}: {error}");
    }
    let longest = "a".repeat(116);
    assert!(
        images::resolve(
            Some(REGISTRY),
            Some(&longest),
            None,
            false,
            &AgentSource::Rpm
        )
        .is_ok()
    );
}

fn up(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_barbecue"));
    command
        .current_dir(dir)
        .env_remove("BARBECUE_IMAGES")
        .env_remove("BARBECUE_IMAGES_TAG")
        .env_remove("BARBECUE_PROJECT")
        .arg("up")
        .args(args)
        .envs(env.iter().copied());
    command.output().unwrap()
}

/// `up` refuses the combination before it writes state or calls docker.
fn assert_refused(output: &Output, dir: &Path, needle: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains(needle), "{stderr}");
    assert!(!dir.join(".barbecue").exists(), "up wrote state: {stderr}");
}

#[test]
fn up_refuses_build_with_images_from_flags_or_environment() {
    let dir = tempfile::tempdir().unwrap();
    let output = up(
        dir.path(),
        &[
            "--with-server",
            "--images",
            "localhost",
            "--images-tag",
            "0.0.0-test",
            "--build",
        ],
        &[],
    );
    assert_refused(&output, dir.path(), "--build");

    let output = up(
        dir.path(),
        &["--with-server", "--build"],
        &[
            ("BARBECUE_IMAGES", "localhost"),
            ("BARBECUE_IMAGES_TAG", "0.0.0-test"),
        ],
    );
    assert_refused(&output, dir.path(), "--build");
}

/// The test binary is a local build: `--images` alone has no tag to pull.
#[test]
fn up_of_a_local_build_asks_for_an_images_tag() {
    let dir = tempfile::tempdir().unwrap();
    let output = up(
        dir.path(),
        &["--with-server"],
        &[("BARBECUE_IMAGES", "localhost")],
    );
    assert_refused(&output, dir.path(), "--images-tag");
}
