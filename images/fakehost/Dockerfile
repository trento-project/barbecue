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
# `barbecue up --agent-source rpm|git:<ref>|file:<path>` sets them. The image is for
# linux/amd64: compose sets the platform; by hand, use `docker build --platform linux/amd64`.

ARG AGENT_SOURCE=rpm

FROM docker.io/library/rust:1.97-slim-bookworm AS fakehost-build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,id=barbecue-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=barbecue-target-amd64,target=/src/target,sharing=locked \
    cargo build --release --locked -p fakehost \
    && cp target/release/fakehost /fakehost

FROM registry.suse.com/bci/bci-base:16.0 AS agent-rpm
RUN zypper -n --gpg-auto-import-keys ar -f \
        https://download.opensuse.org/repositories/devel:/sap:/trento/SLES16.0/ trento \
    && zypper -n --gpg-auto-import-keys in --no-recommends trento-agent \
    && zypper clean -a

# Go cross-compiles, so this stage runs natively and only the result is for the target.
FROM --platform=$BUILDPLATFORM docker.io/library/golang:1.26 AS agent-git-build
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
RUN ["/usr/local/bin/fakehost", "install-shims", "--dir", "/"]
ENTRYPOINT ["/usr/local/bin/fakehost", "run"]
