#!/bin/sh
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The exit-code policy of the round-trip and coverage steps of the end-to-end workflow.
#   0       passes.
#   1       differences (round-trip) or coverage gaps. A warning, or a failure when
#           EXIT1_FAILS is "true".
#   other   a setup error or a payload that never came: always a failure.
# Usage: scripts/ci_exit_policy.sh <label> <exit code>
set -eu

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <label> <exit code>" >&2
  exit 2
fi
label=$1
code=$2

case "$code" in
  0) ;;
  1)
    if [ "${EXIT1_FAILS:-false}" = true ]; then
      echo "::error title=Differences or gaps::$label exited 1"
      exit 1
    fi
    echo "::warning title=Differences or gaps::$label exited 1, see the report in the artifact"
    ;;
  *)
    echo "::error title=Failed::$label exited $code"
    exit "$code"
    ;;
esac
