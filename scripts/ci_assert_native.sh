#!/bin/sh
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Fails when the docker host is not amd64, or when a container of the compose project
# has the emulation-only ERL_FLAGS. The BEAM flag `+JMsingle true` is only for amd64 images
# under emulation on an arm64 host. Usage: scripts/ci_assert_native.sh [project]
set -eu

project=${1:-ci}
arch=$(docker info --format '{{.Architecture}}')
case "$arch" in
  x86_64 | amd64) ;;
  *)
    echo "the docker host is $arch, not amd64" >&2
    exit 1
    ;;
esac

ids=$(docker ps -q --filter "label=com.docker.compose.project=barbecue-$project")
[ -n "$ids" ] || { echo "no container of barbecue-$project is running" >&2; exit 1; }
for id in $ids; do
  # Names only: the values of other variables can hold secrets.
  if docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$id" | cut -d= -f1 | grep -qx ERL_FLAGS; then
    echo "container $(docker inspect --format '{{.Name}}' "$id") sets ERL_FLAGS on an amd64 host" >&2
    exit 1
  fi
done
echo "docker host $arch, no ERL_FLAGS in barbecue-$project"
