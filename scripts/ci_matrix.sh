#!/bin/sh
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Lists the scenario and spec folders of the checkout for the end-to-end workflow, so a
# new folder joins the matrix without a workflow edit. Run it from the repository root.
#
#   scripts/ci_matrix.sh specs         JSON matrix: the spec files grouped by the scenario they name
#   scripts/ci_matrix.sh photofinish   JSON matrix: the base photofinish landscapes
#   scripts/ci_matrix.sh coverage      JSON matrix: hana-scale-up, every photofinish landscape and
#                                      every variant of scenarios/variants
#
# A photofinish landscape needs a scenario.yaml and a fixture folder for the round-trip.
# A stack has the hosts of one scenario, so the spec files of one scenario share one stack.
# Spec files are collected below specs/ at any depth. A folder named `pending` and the
# `specs/import` tree are left out, and so is every spec with `stack: collector` (the
# photofinish specs of specs/photofinish): they need a collector stack, and the jobs of the
# specs matrix start a stack with a Trento server.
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

# The scenario folder of a name: scenarios/<name>, scenarios/photofinish/<name> or
# scenarios/variants/<name>.
scenario_path() {
  for path in "scenarios/$1" "scenarios/photofinish/$1" "scenarios/variants/$1"; do
    if [ -f "$path/scenario.yaml" ]; then
      echo "$path"
      return
    fi
  done
  echo "ci_matrix.sh: no scenario folder for $1" >&2
  exit 1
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

# The hand-made variants of scenarios/variants/: landscapes for coverage only.
variants() {
  for dir in scenarios/variants/*/; do
    dir=${dir%/}
    [ -f "$dir/scenario.yaml" ] || continue
    echo "$dir"
  done
}

case "${1:-}" in
  specs)
    list=$(mktemp)
    trap 'rm -f "$list" "$list.files"' EXIT
    # Every spec file below specs/, except the folders named pending and the import tree.
    find specs \( -name pending -o -path specs/import \) -prune -o -type f -name '*.yaml' -print \
      | sort > "$list.files"
    while read -r file; do
      # A collector spec does not run on a stack with a Trento server.
      if grep -q '^stack:[[:space:]]*collector' "$file"; then
        continue
      fi
      # The path goes into JSON and an environment variable: check each part of it.
      oldifs=$IFS
      IFS=/
      # shellcheck disable=SC2086
      for part in $file; do check_name "$part"; done
      IFS=$oldifs
      name=$(sed -n 's/^scenario:[[:space:]]*//p' "$file" | head -n 1 | tr -d "\"'")
      name=$(basename "${name:-hana-scale-up}")
      check_name "$name"
      echo "$name $file" >> "$list"
    done < "$list.files"
    rm -f "$list.files"
    first=1
    printf '['
    # check_name allowed plain characters only, so splitting on words is safe.
    # shellcheck disable=SC2013
    for name in $(cut -d' ' -f1 "$list" | sort -u); do
      path=$(scenario_path "$name")
      files=$(grep "^$name " "$list" | cut -d' ' -f2 | sort | tr '\n' ' ')
      [ "$first" = 1 ] || printf ','
      first=0
      printf '{"name":"%s","scenario":"%s","files":"%s"}' "$name" "$path" "${files% }"
    done
    printf ']\n'
    ;;
  photofinish)
    photofinish | join_json
    ;;
  coverage)
    { echo scenarios/hana-scale-up; photofinish; variants; } | join_json
    ;;
  *)
    echo "usage: $0 specs|photofinish|coverage" >&2
    exit 2
    ;;
esac
