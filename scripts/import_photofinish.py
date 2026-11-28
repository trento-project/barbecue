#!/usr/bin/env python3
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later
"""Import the photofinish fixture folders of trento-project/web into barbecue scenarios.

It reads `.photofinish.toml` of a web checkout at a tag (3.2.0 by default) and sorts the
folders of `test/fixtures/scenarios/` in two kinds:

- Base folders: a photofinish scenario loads the whole folder (`directories`). Each one is a
  landscape with one host payload per agent. `barbecue import` turns it into
  `scenarios/photofinish/<folder>/`.
- Variant folders: photofinish scenarios load single files from them (`files`). Their files
  change one payload of a host of a base folder, so they have no host payloads of their own.
  Import phase 2c turns them into named actions. This script copies them and lists them in
  `scenarios/photofinish/variants.yaml`.

Every fixture file is copied unchanged to `crates/barbecue/tests/fixtures/photofinish/`,
with a `.license` note beside it. Only the Python standard library and git are needed.

    python3 scripts/import_photofinish.py --web /path/to/web
    python3 scripts/import_photofinish.py --web /path/to/web --barbecue target/debug/barbecue
"""
import argparse
import json
import pathlib
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "crates/barbecue/tests/fixtures/photofinish"
SCENARIOS = ROOT / "scenarios/photofinish"
PREFIX = "test/fixtures/scenarios/"
LICENSE = """SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later

Copied unchanged from trento-project/web {ref},
{path}
"""


def git(web, *args):
    return subprocess.run(
        ["git", "-C", str(web), *args], check=True, capture_output=True
    ).stdout


def folder_of(path):
    """`./test/fixtures/scenarios//a/b.json` -> ("a", "b.json")."""
    relative = path.lstrip("./").replace("//", "/")
    if not relative.startswith(PREFIX):
        raise SystemExit(f"{path} is not under {PREFIX}")
    parts = relative[len(PREFIX):].strip("/").split("/")
    return parts[0], "/".join(parts[1:])


def copy_folder(web, ref, folder):
    names = git(web, "ls-tree", "--name-only", f"{ref}:{PREFIX}{folder}").decode().split()
    target = FIXTURES / folder
    target.mkdir(parents=True, exist_ok=True)
    for name in sorted(names):
        if not name.endswith(".json"):
            continue
        path = f"{PREFIX}{folder}/{name}"
        (target / name).write_bytes(git(web, "show", f"{ref}:{path}"))
        (target / f"{name}.license").write_text(LICENSE.format(ref=ref, path=path))
    return sorted(n for n in names if n.endswith(".json"))


def agent_of(folder, name):
    path = FIXTURES / folder / name
    if not path.is_file():
        return None
    data = json.loads(path.read_text())
    return data.get("agent_id") or data.get("payload", {}).get("agent_id") or name.split("_")[0]


def yaml_text(value):
    return json.dumps(value)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--web", required=True, type=pathlib.Path, help="a trento-project/web checkout")
    parser.add_argument("--ref", default="3.2.0", help="the web tag to read (default 3.2.0)")
    parser.add_argument("--barbecue", type=pathlib.Path, help="the barbecue binary that imports the base folders")
    args = parser.parse_args()

    config = tomllib.loads(git(args.web, "show", f"{args.ref}:.photofinish.toml").decode())
    bases, variants = set(), {}
    for scenario, entry in config.items():
        for path in entry.get("directories", []):
            bases.add(folder_of(path)[0])
        files = [folder_of(p) for p in entry.get("files", [])]
        if files:
            variants[scenario] = files
    all_folders = git(args.web, "ls-tree", "--name-only", f"{args.ref}:{PREFIX}").decode().split()
    variant_folders = sorted(set(all_folders) - bases)

    copied = {folder: copy_folder(args.web, args.ref, folder) for folder in sorted(all_folders)}
    print(f"copied {sum(len(v) for v in copied.values())} fixture files of {len(copied)} folders")

    # The base folders whose host payloads carry an agent: a variant file changes a payload of
    # one of their hosts.
    host_folders = {}
    for folder in sorted(bases):
        for name in copied[folder]:
            if "_host_discovery" in name:
                host_folders.setdefault(agent_of(folder, name), []).append(folder)

    lines = [
        "# SPDX-FileCopyrightText: SUSE LLC",
        "# SPDX-License-Identifier: GPL-3.0-or-later",
        "",
        f"# The photofinish scenarios of web {args.ref} that load single files (`files` in",
        "# .photofinish.toml), written by scripts/import_photofinish.py. Import phase 2c turns them",
        "# into named actions on the scenarios of the base folders.",
        "# - `base: <folder>`: the file is a payload of a base folder, as imported.",
        "# - `variant_of: [<folders>]`: the file changes one payload of a host. The list names the",
        "#   base folders whose host payloads carry its agent.",
        "# - `missing: true`: .photofinish.toml names a file that the tag does not hold.",
        f"# The variant folders hold only variant files: {', '.join(variant_folders)}.",
    ]
    for scenario in sorted(variants):
        lines.append(f"{scenario}:")
        for folder, name in variants[scenario]:
            agent = agent_of(folder, name)
            lines.append(f"  - file: {yaml_text(folder + '/' + name)}")
            if agent is None:
                lines.append("    missing: true")
            elif folder in bases:
                lines.append(f"    base: {yaml_text(folder)}")
            else:
                lines.append(f"    variant_of: {yaml_text(host_folders.get(agent, []))}")
    SCENARIOS.mkdir(parents=True, exist_ok=True)
    (SCENARIOS / "variants.yaml").write_text("\n".join(lines) + "\n")
    print(f"listed {len(variants)} variant scenarios in {SCENARIOS / 'variants.yaml'}")

    if args.barbecue:
        for folder in sorted(bases):
            subprocess.run(
                [str(args.barbecue), "import", str(FIXTURES / folder), "--out", str(SCENARIOS / folder)],
                check=True,
            )
    return 0


if __name__ == "__main__":
    sys.exit(main())
