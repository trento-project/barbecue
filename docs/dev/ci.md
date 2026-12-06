<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# CI

Two GitHub workflows test barbecue: `rust.yml` runs the offline checks, and `e2e.yml` runs real
agents on fake hosts against Trento. `release.yml` publishes the command line tool and the
images. `docker-publish.yml` builds the legacy images and checks the license headers.

`rust.yml` and `e2e.yml` run on pull requests to `main` that touch their paths, and on demand.
They read the repository only (`permissions: contents: read`), use no secrets, and pin every
action by its commit SHA. `release.yml` runs on a tag and on a push to `main`, and its jobs get
the rights that they need and no more: see [below](#releaseyml-publish-a-release).

## `rust.yml`: format, lint, test

One job on `ubuntu-latest`:

1. Install the toolchain of `rust-toolchain.toml`.
2. Restore the cargo registry and the dev target from the cache.
3. `cargo fmt --check`
4. `cargo clippy --workspace --all-targets --locked -- -D warnings`
5. `cargo test --workspace --locked`

It runs on changes to `crates/`, `templates/`, `scenarios/`, `specs/`, `Cargo.*`,
`rust-toolchain.toml` and the workflows `rust.yml`, `release.yml` and `e2e.yml` themselves,
because tests read the last two (`tests/release_workflow.rs`, `tests/e2e_workflow.rs`).

## `e2e.yml`: end to end

The GitHub runners are amd64, so nothing runs under emulation. Every image comes from a public
registry. The images stay on the runners: one job builds them, and the others load them from an
artifact.

```text
plan ──► images ──┬──► specs <group>        (one job for each scenario that specs name)
                  ├──► photofinish <name>    (one job for each imported landscape)
                  └──► coverage <name> ────► coverage-gate
```

| Job | What it does |
|---|---|
| Plan | Picks the suites and lists the matrix with `scripts/ci_matrix.sh`. |
| Images and CLI | Builds the CLI (release), the fake-host image and the controller image for the project `ci`. Saves them with `docker save` as the artifact `handoff`. |
| Specs `<group>` | Starts `barbecue up --with-server` on the scenario of the group, then runs its spec files with `--junit reports/specs.xml`. |
| Photofinish `<name>` | Starts a collector stack on the landscape, then runs `barbecue roundtrip` against its fixture folder. |
| Coverage `<name>` | Starts `barbecue up --with-server` on the landscape, then saves `barbecue coverage --json`. |
| Coverage gate | Merges the coverage reports of every landscape with `barbecue coverage --merge`. Any exit but 0 fails. |

Each stack job runs `scripts/ci_assert_native.sh` after `barbecue up`. The script fails on a
docker host that is not amd64, and on a container of the project that sets `ERL_FLAGS`.

### The matrix

`scripts/ci_matrix.sh` reads the checkout, so a new spec folder or landscape joins the matrix
without a workflow edit. Run it from the repository root:

```text
$ scripts/ci_matrix.sh specs | python3 -m json.tool | head -12
[
    {
        "name": "aws-landscape",
        "scenario": "scenarios/photofinish/aws-landscape",
        "files": "specs/checks/aws-landscape/ascsers_cluster.yaml specs/checks/aws-landscape/dir_scan.yaml specs/checks/aws-landscape/disp-work.yaml specs/checks/aws-landscape/fstab.yaml specs/checks/aws-landscape/groups.yaml specs/checks/aws-landscape/passwd.yaml specs/checks/aws-landscape/sap_profiles.yaml specs/checks/aws-landscape/sapcontrol.yaml specs/checks/aws-landscape/sapservices.yaml"
    },
    {
        "name": "hana-scale-up",
        "scenario": "scenarios/hana-scale-up",
        "files": "specs/checks/hosts.yaml specs/checks/ini_files.yaml ..."
    },
```

The last group of that run was `single-hana-single-app`, with the six SAP operation specs. The
other two lists:

```text
$ scripts/ci_matrix.sh photofinish | python3 -c 'import json,sys; print([x["name"] for x in json.load(sys.stdin)])'
['aws-landscape', 'gcp-landscape', 'hana-diskless-sbd', 'hana-scale-out', 'hana-scale-up-angi', 'hana-scale-up-cost-opt', 'hana-scale-up-multi-tier', 'healthy-27-node-SAP-cluster', 'multi-tenant', 'sap-system-java', 'single-hana-single-app']
$ scripts/ci_matrix.sh coverage | python3 -c 'import json,sys; print([x["name"] for x in json.load(sys.stdin)])'
['hana-scale-up', 'aws-landscape', 'gcp-landscape', 'hana-diskless-sbd', 'hana-scale-out', 'hana-scale-up-angi', 'hana-scale-up-cost-opt', 'hana-scale-up-multi-tier', 'healthy-27-node-SAP-cluster', 'multi-tenant', 'sap-system-java', 'single-hana-single-app', 'aws-ensa2-simple-mount']
```

The rules of the lists:

- Spec files are collected below `specs/` at any depth. A folder named `pending` and the tree
  `specs/import` are left out: the import specs need a collector stack.
- The spec files of one scenario share one job and one stack, because a stack serves one
  scenario. The scenario of a file is its `scenario:` key, found in `scenarios/`,
  `scenarios/photofinish/` or `scenarios/variants/`.
- A photofinish landscape needs a `scenario.yaml` and a fixture folder of the same name.
- Coverage runs on `hana-scale-up`, every photofinish landscape and every variant.
- A folder name goes into JSON and job names, so only `[A-Za-z0-9._-]` is allowed.

### The exit policy: `EXIT1_FAILS`

`barbecue roundtrip` and `barbecue coverage` exit with 1 for differences or gaps, and with 2 for
a setup error. `scripts/ci_exit_policy.sh <label> <code>` decides what each code does to the job:

```text
$ scripts/ci_exit_policy.sh "roundtrip demo" 0; echo "exit=$?"
exit=0
$ scripts/ci_exit_policy.sh "roundtrip demo" 1; echo "exit=$?"
::warning title=Differences or gaps::roundtrip demo exited 1, see the report in the artifact
exit=0
$ scripts/ci_exit_policy.sh "roundtrip demo" 2; echo "exit=$?"
::error title=Failed::roundtrip demo exited 2
exit=2
$ EXIT1_FAILS=true scripts/ci_exit_policy.sh "roundtrip demo" 1; echo "exit=$?"
::error title=Differences or gaps::roundtrip demo exited 1
exit=1
```

The workflow sets `EXIT1_FAILS: "false"` for now, because some landscapes still have known
differences. Exit code 1 is then a warning. Set it to `"true"` once every scenario lists its
expected differences. The coverage gate does not use the policy: any exit but 0 fails it.

The photofinish job of `gcp-landscape` does not exit 2 any more. It did, because two hosts
(`vmhdbdev02` and `vmnwdev03`) send no cloud payload: agent 3.2.0 sends none when the metadata
request of Azure or GCP fails, so the round-trip waited for a payload that never came. Now
`scenarios/photofinish/gcp-landscape/ids.yaml` lists both as expected differences with
`absent: true`, and the round-trip neither waits for them nor reports them. The job reads that
file from the scenario folder of the stack. The check is the code and its offline tests: the
spec `specs/photofinish/gcp-landscape/gcp-landscape.yaml` passed live with no unmatched call
(`docs/evidence/import-phase2c.md`). The GitHub job itself has not run on this branch.

## `release.yml`: publish a release

A tag `v<major>.<minor>.<patch>` publishes the command line tool and two images. A tag with a
hyphen, such as `v0.1.0-rc.1`, is a pre-release. A push to `main` publishes the images tagged
`main` and no release. Nothing else publishes.

```text
version ──► cli (tag only) ──► images (two, in parallel) ──► release (tag only)
```

`images` waits for `cli`, so a failed CLI build stops the images on a tag. On `main`, `cli` is
skipped and `images` still runs, because its condition accepts a skipped `cli`.

| Job | What it does |
|---|---|
| Version | Reads the version from the ref: the tag without its `v`, or `main`. A tag that is not `v<major>.<minor>.<patch>[-<pre-release>]` fails, so the version is a valid image tag. |
| CLI | On a tag, builds `barbecue` for `x86_64-unknown-linux-gnu` on `ubuntu-24.04`, inside a SLES 15 SP4 container (`bci-base:15.4`), with `BARBECUE_BUILD_VERSION` and `BARBECUE_BUILD_REVISION`. Checks that `barbecue --version` prints `barbecue <version> (revision <sha>)`. Packs `barbecue-x86_64-unknown-linux-gnu.tar.gz` with the license. The binary is Linux x86_64 and needs glibc 2.31 or newer, so it runs on SLES 15 SP4, Leap 15.4 and newer systems. |
| Image | Builds, pushes and signs one image. The two jobs run in parallel. |
| GitHub release | After the CLI and both images are done, writes `sha256sums.txt` and runs `gh release create --verify-tag --generate-notes`, with `--prerelease` for a hyphen. |

The images, for `linux/amd64`:

| Image | Tag |
|---|---|
| `ghcr.io/trento-project/barbecue-fakehost` | `<version>-agent-3.2.0`. The tag names the agent RPM that the image holds. |
| `ghcr.io/trento-project/barbecue-controller` | `<version>` |

`<version>` is the tag without its `v`, or `main`. The images carry the OCI labels `source`,
`revision` and `version`, and the workflow signs each digest with cosign (keyless: the OIDC
token of the run is the identity). The names must stay as `barbecue up --images` expects them
(`crates/barbecue/src/stack/images.rs`), and `tests/release_workflow.rs` holds the workflow to
them, to the agent version and to the build variables.

The rights are small. The workflow starts with `permissions: {}`. Only the CLI job reads the
contents. Only the image job writes packages and asks for an OIDC token. Only the release job
writes contents. The action `jaxxstorm/action-install-gh-release` finds the archive by its name,
which carries the arch and the OS, so a web workflow can install a pinned release without extra
settings.

To release, push a tag after the pull request is merged:

```text
git tag v0.1.0
git push origin v0.1.0
```

Then run `barbecue up --images ghcr.io/trento-project` with the released tool: it pulls the
images of its own version. The workflow has not run yet, because no tag exists. The offline
test checks its names.

## Run a suite on demand

Open the workflow "End to end" in the Actions tab of the repository, and choose "Run workflow".
The input `suites` takes the suites to run, separated by commas: `specs`, `photofinish`,
`coverage`. The default runs all three. A pull request always runs all three. The input accepts
lowercase names and commas only.

## Reproduce a job locally

The jobs use the project `ci`. A local run takes another project, port base and subnet, so it
does not touch other stacks. The same steps as the coverage job of `hana-scale-up`:

```text
barbecue up --project docs --port-base 30000 --subnet 172.31.13.0/24 --with-server
barbecue coverage --project docs --checks-image registry.suse.com/trento/trento-checks:1.4.0 --json > /tmp/t10b/cov-hsu.json
barbecue down --project docs --volumes
```

For an imported landscape, add `--scenario scenarios/photofinish/<name> --templates templates`
to `barbecue up`.

On an arm64 Mac, the images run under emulation, so the times are longer than in CI.
`scripts/ci_assert_native.sh` fails there on purpose.

## Artifacts

| Artifact | Content |
|---|---|
| `handoff` | The two images (`images.tar.gz`) and the CLI. Kept for one day. |
| `specs-<group>` | The JUnit report. On a failure also `calls.json` and `unmatched.txt`. |
| `photofinish-<name>` | The round-trip report as JSON. On a failure also the call log. |
| `coverage-<name>` | The coverage report as JSON. On a failure also the call log. |
| `coverage-gate` | The merged table (`coverage.txt`) and the merged report (`coverage.json`). |

The call log holds the command lines of the agents and no output. The jobs upload no compose
log and no agent log, because those can hold the AMQP URL.

## Caches

Both workflows cache the cargo registry with the key `cargo-registry-<os>-<hash of Cargo.lock>`.
`rust.yml` caches the dev target, and `e2e.yml` caches the release target, each keyed by the
toolchain file and `Cargo.lock`. The image builds use cache mounts inside the build:
`barbecue-target-amd64-ci` for cargo.
