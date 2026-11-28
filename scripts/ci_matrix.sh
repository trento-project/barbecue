#!/bin/sh
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Lists the scenario and spec folders of the checkout for the end-to-end workflow, so a
# new folder joins the matrix without a workflow edit. Run it from the repository root.
#
#   scripts/ci_matrix.sh spec-dirs     the spec folders, one line, separated by spaces
#   scripts/ci_matrix.sh photofinish   JSON matrix: the base photofinish landscapes
#   scripts/ci_matrix.sh coverage      JSON matrix: hana-scale-up and every photofinish landscape
#
# A photofinish landscape needs a scenario.yaml and a fixture folder for the round-trip.
# `specs/import` is left out of the spec folders: it needs the imported landscape, not the
# stack of the specs job.
set -eu

fixtures=crates/barbecue/tests/fixtures/photofinish

# A folder name goes into JSON, a job name and an artifact name: allow plain characters only.
check_name() {
  case "$1" in
    '' | *[!A-Za-z0-9._-]*)
      echo "ci_matrix.sh: the folder name $1 has characters outside [A-Za-z0-9._-]" >&2
      exit 1
      ;;
  esac
}

json_entry() {
  check_name "$(basename "$1")"
  printf '{"name":"%s","scenario":"%s"}' "$(basename "$1")" "$1"
}

join_json() {
  first=1
  printf '['
  while read -r path; do
    [ -n "$path" ] || continue
    [ "$first" = 1 ] || printf ','
    first=0
    json_entry "$path"
  done
  printf ']\n'
}

photofinish() {
  for dir in scenarios/photofinish/*/; do
    dir=${dir%/}
    [ -f "$dir/scenario.yaml" ] || continue
    [ -d "$fixtures/$(basename "$dir")" ] || continue
    echo "$dir"
  done
}

case "${1:-}" in
  spec-dirs)
    for dir in specs/*/; do
      dir=${dir%/}
      [ "$dir" = specs/import ] && continue
      check_name "$(basename "$dir")"
      ls "$dir"/*.yaml >/dev/null 2>&1 || continue
      printf '%s ' "$dir"
    done
    echo
    ;;
  photofinish)
    photofinish | join_json
    ;;
  coverage)
    { echo scenarios/hana-scale-up; photofinish; } | join_json
    ;;
  *)
    echo "usage: $0 spec-dirs|photofinish|coverage" >&2
    exit 2
    ;;
esac
