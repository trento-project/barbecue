<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Checks

Wanda, the checks engine of Trento, asks each agent for facts. The agent runs a gatherer for
each fact: a gatherer reads a file, runs a command or asks systemd. On a fake host, barbecue
renders every one of those answers from the model. As a result, the model decides the result of
each check, and a change of the model changes the result.

This page explains how to find out which checks the fake hosts answer, and how to flip a check
result in a spec. The full matrix of the 148 checks of `trento-checks` 1.4.0 is in
[For developers: docs/checks-coverage.md](../checks-coverage.md).

## Coverage

`barbecue coverage` answers one question: does the agent gather every fact of every check
without an error? For each check and each host of the stack, it runs the fact gathering of the
agent inside the host container:

```text
trento-agent facts gather --gatherer <name> --argument <argument>
```

Each fact ends in one of three ways: a value, a gathering error, or no value. A covered
check has a host where it applies and where all its facts have values and no errors.

Coverage is about gathering, not about results. Wanda can still give a covered check a failed
result. For example, the values of an imported fixture win over the best-practice
baselines.

### Run it

Start a stack with a Trento server, then run coverage with the catalog of the checks image:

```text
barbecue up --with-server
barbecue coverage --checks-image registry.suse.com/trento/trento-checks:1.4.0
```

`--checks <folder>` reads the catalog from a folder of check files instead, for example
`checks/` of trento-project/checks.

A run on `hana-scale-up` took 18 seconds. It saved the report as JSON, and the progress went to
stderr:

```text
$ barbecue coverage --project docs --checks-image registry.suse.com/trento/trento-checks:1.4.0 --json > /tmp/t10b/cov-hsu.json
barbecue: 148 checks, hosts node01 node02, compose project barbecue-docs
barbecue: node02: gathering 78 facts
barbecue: node01: gathering 78 facts
```

Without `--json`, the command prints a table and a summary line. The summary of a run on the
variant scenario (For developers: `docs/evidence/checks-phase2b.md`):

```text
112 of 122 checks that apply here have a host where they apply with zero gathering errors and zero facts without value. 26 checks apply to no host
```

One row of the JSON report of the `hana-scale-up` run:

```json
{"check": "156F64", "host": "node01", "applies": true, "gatherers": ["corosync.conf@v1"], "facts_ok": 1, "facts_with_errors": 0, "facts_no_value": 0, "first_error": null}
```

Each row of the matrix is one check on one host:

| Column | Meaning |
|---|---|
| CHECK | The check ID. |
| HOST | The fake host. |
| APPLIES | `yes` or `no`: whether the check applies to this host. `-` on a stack without a Trento server. |
| GATHERERS | The gatherers of the check. |
| OK, ERRORS, NO VALUE | The number of facts in each state. |
| FIRST ERROR | The first gathering error, cut at 120 characters. `--json` has it in full. |

### Where a check applies

Web gives wanda an environment for each cluster: the cluster type and the provider. A HANA
scale-up cluster adds the architecture and the HANA scenario. An ASCS/ERS cluster adds the ENSA
version and the file system type. Each host also has a host environment. A check applies to a
host whose environment matches the metadata of the check. barbecue matches them the same way
as wanda 2.2.0.

`barbecue coverage` reads these values from the web API. Web needs time to register
everything, so the command first waits for these conditions. The bound is `--web-wait`, 300
seconds by default:

- Web knows every host.
- Web lists each node as a member of its cluster.
- Web lists every application instance that the model puts on a node of a cluster.

Web reads the ENSA version of an ASCS/ERS cluster from those SAP systems. Anything that is still
missing after the wait fails the run.

### Exit codes

| Exit code | Meaning |
|---|---|
| 0 | Every check that applies here has a clean host. |
| 1 | Some check has no clean host, or a check applies to no host and the allowlist does not name it. |
| 2 | A setup error: the catalog, the stack, the controller, web, docker or a report file. |

A landscape is the set of hosts of one scenario. One landscape rarely reaches every check of
the catalog, so a run of one landscape usually exits 1. The gate is the merge of all
landscapes.

### Merge the landscapes

Save the report of each landscape with `--json`, then merge them. The merge needs no stack:

```text
barbecue coverage --checks-image registry.suse.com/trento/trento-checks:1.4.0 \
  --merge cov-hsu.json cov-aws.json cov-angi.json cov-variant.json
```

In the merge, a covered check has a clean host where it applies, in one landscape. The merge
compares each report with the catalog, and refuses a report with another catalog. The merge of
the one report of `hana-scale-up` shows the format. It exited with code 1, because 64 checks
apply to no landscape in it:

```text
$ barbecue coverage --checks-image registry.suse.com/trento/trento-checks:1.4.0 --merge /tmp/t10b/cov-hsu.json
CHECK   APPLIES ON     CLEAN ON
00081D  hana-scale-up  hana-scale-up/node01 (+1)
0AA227  -              -
0B0F87  hana-scale-up  hana-scale-up/node01 (+1)
...
84 of 84 checks that apply to a landscape have a clean host there. 64 apply to no landscape: 0AA227 0B2F82 0D636F ...
```

The merge of the checks lane (For developers: `docs/evidence/checks-phase2b.md`) ended with this line and exit
code 0:

```text
148 of 148 checks that apply to a landscape have a clean host there
```

The four landscapes were `hana-scale-up`, `aws-landscape`, `hana-scale-up-angi` and the variant
`aws-ensa2-simple-mount`. The coverage gate of CI merges the reports of every landscape (see
[For developers: CI](../dev/ci.md)).

### The allowlist

A check that applies to no host fails the run, unless
`scenarios/coverage-not-applicable.yaml` names it with a reason. In a merge, the same holds for
a check that applies to no landscape. A check of the list that applies after all also fails the
merge, so the list stays true. The list is empty now:

```yaml
not_applicable: []
```

An entry is `{ id, reason }`. `--allow-not-applicable <file>` reads another file.

## Flip a check result

A flip spec starts from the baselines, patches the value that one gatherer reads, and expects
the result of one check to change. There is one flip spec for each gatherer, in
`specs/checks/` and `specs/checks/aws-landscape/`. The table of all flip specs is in
[For developers: docs/checks-coverage.md](../checks-coverage.md#flip-specs).

This is the pattern, from `specs/increment-b/drift.yaml`, shortened to one check of ten:

```yaml
name: Increment B corosync token drift
scenario: hana-scale-up
given:
  - hosts_registered: { count: 2, heartbeat: passing }
  - cluster: { name: hana_cluster, provider: kvm, within: 120s }
  - select_checks: { cluster: hana_cluster, checks: ["156F64"] }
  - start_checks: { cluster: hana_cluster }
  - check_result: { cluster: hana_cluster, check: "156F64", result: passing, within: 120s }
when:
  - act: corosync-token-drift
  - start_checks: { cluster: hana_cluster }
then:
  - check_result: { cluster: hana_cluster, check: "156F64", result: critical, within: 120s }
  - no_unmatched_calls: true
```

- `given` runs the check once and pins the passing result. A `then` that reads an old result
  cannot pass.
- `when` changes the model and starts the checks again.
- `then` reads the result of the new execution only.

The run of the whole spec, shortened to the lines of check `156F64`:

```text
$ barbecue test --project docs specs/increment-b/drift.yaml
PASS Increment B corosync token drift (specs/increment-b/drift.yaml, 11.1s)
  ok      given setup: reset to hana-scale-up with salt increment-b-corosync-token-drift, wait for the hosts (6.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"name":"hana_cluster","provider":"kvm"} (0.0s)
  ok      given select_checks: {"checks":["156F64","A1244C","6E9B82","822E47","0B6DB2","68626E","B089BE","205AF7","3A59DC","3AD734"],"cluster":"hana_cluster"} (0.3s)
  ok      given start_checks: {"cluster":"hana_cluster"} (0.1s)
  ok      given check_result: {"check":"156F64","cluster":"hana_cluster","result":"passing"} (2.1s)
  ...
  ok      when  act: corosync-token-drift (0.1s)
  ok      when  start_checks: {"cluster":"hana_cluster"} (0.0s)
  ok      then  check_result: {"check":"156F64","cluster":"hana_cluster","result":"critical"} (2.0s)
  ...
  ok      then  no_unmatched_calls: true (0.0s)
1 specs: 1 passed, 0 failed, 0 broken (11.1s)
```

To write your own flip, find the path that the gatherer reads with `barbecue render`. Patch it
with an action or a `patch` step. See [Specs](specs.md) for the steps.

A check that reads a value that no rule answers gives a gathering error. Adding an answer is a
change of barbecue: see [For developers: Extend barbecue](../dev/extending.md#answer-a-new-gatherer).
