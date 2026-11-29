# syntax=docker/dockerfile:1
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later

# The barbecue controller. The build context is the repository root. The image carries the
# template library at /templates, so a stack with prebuilt images needs no checkout. The
# stack mounts the scenarios at /scenarios, read-only, and a template folder over /templates
# only when it has one (`barbecue up --templates`, or a checkout). Compose builds it for
# linux/amd64, like the fake hosts.

FROM registry.suse.com/bci/rust:1.97 AS build
# BCI rust sets no CARGO_HOME. Set it, so that the registry cache mount below works.
ENV CARGO_HOME=/usr/local/cargo
# Cargo decides freshness by file times, so each project of `barbecue up` other than
# `default` builds in its own target cache (see stack/compose.rs).
ARG CARGO_TARGET_CACHE=barbecue-target-amd64
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# The barbecue binary embeds the template library (crates/barbecue/src/templates.rs).
COPY templates ./templates
# Without the `tls` feature: the controller serves and calls plain HTTP only.
RUN --mount=type=cache,id=barbecue-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=${CARGO_TARGET_CACHE},target=/src/target,sharing=locked \
    cargo build --release --locked -p barbecue --no-default-features \
    && cp target/release/barbecue /barbecue

FROM registry.suse.com/bci/bci-base:16.0
COPY --from=build /barbecue /usr/local/bin/barbecue
COPY templates /templates
# The controller only reads its read-only mounts and listens on an unprivileged port.
USER nobody
EXPOSE 24900
ENTRYPOINT ["/usr/local/bin/barbecue", "controller"]
CMD ["--scenario", "/scenarios/hana-scale-up", "--templates", "/templates", "--listen", "0.0.0.0:24900"]
