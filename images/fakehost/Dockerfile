# syntax=docker/dockerfile:1
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later

# The fake SAP host: the real trento-agent plus fakehost (shims, SAPControl sockets, file
# sync, agent supervisor). The build context is the repository root.
#
# Build arguments:
#   AGENT_SOURCE  rpm (default): the released RPM from OBS devel:sap:trento/SLES16.0
#                 git: build AGENT_REF of https://github.com/trento-project/agent
#                 file: copy trento-agent from the build context named "agent"
#   AGENT_REF     a branch, tag or commit, for AGENT_SOURCE=git
#   AGENT_VERSION the exact agent RPM version, for AGENT_SOURCE=rpm (pinned: 3.2.0). The
#                 build fails when OBS does not have it.
#   GO_VERSION    the BCI Go image for AGENT_SOURCE=git (pinned: 1.26.0, the go line of the
#                 go.mod of agent v3.2.0)
# `barbecue up --agent-source rpm|git:<ref>|file:<path>` sets them. The image is for
# linux/amd64: compose sets the platform; by hand, use `docker build --platform linux/amd64`.

ARG AGENT_SOURCE=rpm
ARG AGENT_VERSION=3.2.0
ARG GO_VERSION=1.26.0

FROM registry.suse.com/bci/rust:1.97 AS fakehost-build
# BCI rust sets no CARGO_HOME. Set it, so that the registry cache mount below works.
ENV CARGO_HOME=/usr/local/cargo
# Cargo decides freshness by file times, so each project of `barbecue up` other than
# `default` builds in its own target cache (see stack/compose.rs).
ARG CARGO_TARGET_CACHE=barbecue-target-amd64
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,id=barbecue-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=${CARGO_TARGET_CACHE},target=/src/target,sharing=locked \
    cargo build --release --locked -p fakehost \
    && cp target/release/fakehost /fakehost

FROM registry.suse.com/bci/bci-base:16.0 AS agent-rpm
ARG AGENT_VERSION
RUN zypper -n --gpg-auto-import-keys ar -f \
        https://download.opensuse.org/repositories/devel:/sap:/trento/SLES16.0/ trento \
    && zypper -n --gpg-auto-import-keys in --no-recommends "trento-agent=${AGENT_VERSION}" \
    && test "$(rpm -q --qf '%{VERSION}' trento-agent)" = "${AGENT_VERSION}" \
    && zypper clean -a

# Go cross-compiles, so this stage runs natively and only the result is for the target.
FROM --platform=$BUILDPLATFORM registry.suse.com/bci/golang:${GO_VERSION} AS agent-git-build
ARG AGENT_REF=main
ARG TARGETARCH
RUN git clone --filter=blob:none https://github.com/trento-project/agent /agent \
    && git -C /agent checkout --detach "$AGENT_REF"
WORKDIR /agent
RUN --mount=type=cache,id=barbecue-go-mod,target=/go/pkg/mod \
    --mount=type=cache,id=barbecue-go-build,target=/root/.cache/go-build \
    GOOS=linux GOARCH=$TARGETARCH make build BUILD_OUTPUT=/trento-agent

FROM registry.suse.com/bci/bci-base:16.0 AS agent-git
COPY --from=agent-git-build /trento-agent /usr/bin/trento-agent

FROM registry.suse.com/bci/bci-base:16.0 AS agent-file
COPY --from=agent --chmod=0755 trento-agent /usr/bin/trento-agent

FROM agent-${AGENT_SOURCE}
COPY --from=fakehost-build /fakehost /usr/local/bin/fakehost
# fakehost adds the model addresses and routes the cloud metadata address with `ip`
# (iproute2). It runs dbus-daemon --system and serves systemd on it. On SLE 16, dbus-1 pulls
# dbus-broker; dbus-1-daemon has dbus-daemon, dbus-1-common the bus config and messagebus.
# The host reboot operator runs `pgrep -f shutdown` by name, as on a real host (procps).
RUN zypper -n in --no-recommends iproute2 dbus-1-daemon dbus-1-common procps && zypper clean -a
# The agent runs /usr/bin/rpm, so the shim takes that path. No package install may follow.
# fakehost writes the model's accounts over a copy of the image's account files, so the
# system accounts (messagebus for dbus-daemon) keep their real ids.
RUN mkdir -p /usr/lib/barbecue/accounts && mv /usr/bin/rpm /usr/lib/barbecue/rpm.real \
    && cp -p /etc/passwd /etc/group /etc/shadow /usr/lib/barbecue/accounts/
RUN ["/usr/local/bin/fakehost", "install-shims", "--dir", "/"]
ENTRYPOINT ["/usr/local/bin/fakehost", "run"]
