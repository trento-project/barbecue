#!/usr/bin/env python3
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later
"""Import the photofinish fixture folders of trento-project/web into barbecue scenarios.

It reads `.photofinish.toml` of a web checkout at a tag (3.2.0 by default):

- Every fixture file of `test/fixtures/scenarios/` is copied unchanged to
  `crates/barbecue/tests/fixtures/photofinish/`, with a `.license` note beside it.
- The entries of `.photofinish.toml` go to `photofinish.yaml` in the same folder: per entry,
  the folders it loads whole (`directories`) or the files it loads (`files`), relative to
  that folder.
- With `--barbecue`, `barbecue import --photofinish` turns them into the scenarios of
  `scenarios/photofinish/`, their named actions, `scenarios/photofinish/photofinish.yaml` and
  the specs of `specs/photofinish/`.

Only the Python standard library and git are needed.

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
SPECS = ROOT / "specs/photofinish"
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


def yaml_text(value):
    return json.dumps(value)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--web", required=True, type=pathlib.Path, help="a trento-project/web checkout")
    parser.add_argument("--ref", default="3.2.0", help="the web tag to read (default 3.2.0)")
    parser.add_argument("--barbecue", type=pathlib.Path, help="the barbecue binary that imports the entries")
    args = parser.parse_args()

    config = tomllib.loads(git(args.web, "show", f"{args.ref}:.photofinish.toml").decode())
    all_folders = git(args.web, "ls-tree", "--name-only", f"{args.ref}:{PREFIX}").decode().split()

    copied = {folder: copy_folder(args.web, args.ref, folder) for folder in sorted(all_folders)}
    print(f"copied {sum(len(v) for v in copied.values())} fixture files of {len(copied)} folders")

    lines = [
        "# SPDX-FileCopyrightText: SUSE LLC",
        "# SPDX-License-Identifier: GPL-3.0-or-later",
        "",
        f"# The entries of .photofinish.toml of trento-project/web {args.ref}, written by",
        "# scripts/import_photofinish.py: the folders an entry loads whole, or the files it loads,",
        "# relative to this folder. `barbecue import --photofinish` reads it.",
    ]
    for scenario in config:
        entry = config[scenario]
        lines.append(f"{yaml_text(scenario)}:")
        directories = [folder_of(p)[0] for p in entry.get("directories", [])]
        if directories:
            lines.append(f"  directories: {yaml_text(directories)}")
        files = [folder + "/" + name for folder, name in (folder_of(p) for p in entry.get("files", []))]
        if files:
            lines.append("  files:")
            lines.extend(f"    - {yaml_text(f)}" for f in files)
    (FIXTURES / "photofinish.yaml").write_text("\n".join(lines) + "\n")
    print(f"listed {len(config)} photofinish entries in {FIXTURES / 'photofinish.yaml'}")

    if args.barbecue:
        subprocess.run(
            [
                str(args.barbecue),
                "import",
                str(FIXTURES),
                "--photofinish",
                "--out",
                str(SCENARIOS),
                "--specs",
                str(SPECS),
            ],
            check=True,
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
