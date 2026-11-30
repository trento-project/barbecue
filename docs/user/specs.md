<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Specs

A spec is a YAML file that tests one behavior of Trento with the fake hosts. It has three
parts:

- `given`: the state at the start. These steps must pass, or the spec is broken.
- `when`: the event, for example an action or an operation request.
- `then`: the result that Trento must show.

`barbecue test` runs specs against a running stack. The specs of this repository are in
`specs/`.

## An example

`specs/increment-a/failover.yaml`:

```yaml
# The secondary takes over: web shows node02 as the primary of the HANA system replication.
name: Increment A failover
scenario: hana-scale-up
given:
  - hosts_registered: { count: 2, heartbeat: passing }
  - cluster: { name: hana_cluster, health: passing, within: 120s }
  - cluster:
      name: hana_cluster
      details.nodes: { contains: { name: node01, hana_status: Primary } }
      within: 120s
when:
  - act: failover
then:
  - cluster:
      name: hana_cluster
      details.nodes: { contains: { name: node02, hana_status: Primary } }
      within: 120s
  - cluster:
      name: hana_cluster
      details.nodes: { contains: { name: node01, hana_status: Secondary } }
      within: 120s
  - no_unmatched_calls: true
```

The run of this spec on a stack of the project `docs`:

```text
$ barbecue test --project docs specs/increment-a --junit /tmp/t10b/junit.xml
PASS Increment A failover (specs/increment-a/failover.yaml, 14.3s)
  ok      given setup: reset to hana-scale-up with salt increment-a-failover, wait for the hosts (6.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"health":"passing","name":"hana_cluster"} (0.0s)
  ok      given cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      when  act: failover (0.1s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node02"}},"name":"hana_cluster"} (8.0s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Secondary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
...
3 specs: 3 passed, 0 failed, 0 broken (34.7s)
```

The first step is the setup. Its label names the salt of the spec. The number in parentheses
is the time that the step took: the `then` step waited 8 seconds for web.

## The keys of a spec

| Key | Meaning |
|---|---|
| `name` | The name of the spec. The salt derives from it. Required. |
| `scenario` | The scenario folder name, for example `hana-scale-up`. The stack must serve it. Required. |
| `stack` | `server` (the default) for a stack with a Trento server, or `collector`. |
| `salt` | The salt of the host identities. The default is the name in lowercase, with `-` between the words. |
| `identities` | `salted` (the default on a Trento server) or `fixed`. See [Identities](#identities). |
| `given`, `when`, `then` | Lists of steps. Each step is a map with one key. |

An unknown key or step stops the run before any spec starts. The message names the part and
the step number:

```text
$ barbecue test --project docs /tmp/t10b/bad.yaml
barbecue: in /tmp/t10b/bad.yaml: when step 1 (counting from 1): `start_checks`: unknown field `checks`, expected `cluster`
```

## How a spec runs

1. The setup resets the controller to the scenario of the spec, with the salt of the spec. The
   hosts get new identities and send new payloads.
2. The setup waits until web lists every host of the scenario with a passing heartbeat. On a
   collector stack, it waits for a host payload of every host instead. The bound is
   `--setup-timeout`, 300 seconds by default.
3. The `given` steps run, then the `when` steps, then the `then` steps.
4. At the end, the runner selects an empty check list on every cluster where the spec selected
   checks. Web then stops running them in the background.

An assertion polls until it passes or its time runs out. There are no fixed sleeps. An action
runs once.

## Results and exit codes

| Result | Cause |
|---|---|
| `PASS` | Every step passed. |
| `FAIL` | A `then` step did not pass within its time. |
| `BROKEN` | The setup, a `given` step or a `when` step did not pass. A call to Trento or to the controller that failed also breaks the spec. |

After a broken step, the other steps of the spec show as `skipped`. After a failed `then` step,
the other `then` steps still run, so the report shows every difference.

| Exit code | Meaning |
|---|---|
| 0 | Every spec passed. |
| 1 | At least one spec failed, and none is broken. |
| 2 | At least one spec is broken, or the run did not start. |

A failed spec says that Trento did not show the expected result. This spec expects `SFAIL` on
the healthy start, so it must fail:

```text
$ barbecue test --project docs /tmp/t10b/neg.yaml
FAIL Negative control (/tmp/t10b/neg.yaml, 16.1s)
  ok      given setup: reset to hana-scale-up with salt negative-control, wait for the hosts (6.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  FAILED  then  cluster: {"details.secondary_sync_state":"SFAIL","name":"hana_cluster"} (10.0s)
          cluster hana_cluster: field `details.secondary_sync_state`: expected "SFAIL", actual "SOK" (after 10s)
1 specs: 0 passed, 1 failed, 0 broken (16.1s)
```

The exit code was 1. A broken spec says that the test did not run, not that Trento is wrong.
This server spec ran on a collector stack, and the exit code was 2:

```text
$ barbecue test --project docs specs/increment-a/registration.yaml
BROKEN Increment A registration (specs/increment-a/registration.yaml, 0.0s)
  BROKEN  given setup: reset to hana-scale-up with salt increment-a-registration, wait for the hosts (0.0s)
          the spec needs a Trento server, and this is a collector stack: add `stack: collector` to the spec or run it on a stack with a server
  skipped given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  skipped then  host: {"agent_version":"3.2.0","heartbeat":"passing","hostname":"node01","name":"node01"} (0.0s)
  ...
1 specs: 0 passed, 0 failed, 1 broken (0.0s)
```

A run without a Trento server at all does not start, and exits with code 2:

```text
$ barbecue test --project docs specs/increment-a/failover.yaml
barbecue: the stack has no Trento server: pass --server-url
```

`--json` prints one JSON report. `--junit <file>` also writes a JUnit XML file with one test
case for each spec:

```text
$ cat /tmp/t10b/junit.xml
<?xml version="1.0" encoding="UTF-8"?>
<testsuites tests="3" failures="0" errors="0" time="34.741">
  <testsuite name="barbecue" tests="3" failures="0" errors="0" skipped="0" time="34.741">
    <testcase classname="specs/increment-a/failover.yaml" name="Increment A failover" time="14.315"/>
    <testcase classname="specs/increment-a/registration.yaml" name="Increment A registration" time="6.116"/>
    <testcase classname="specs/increment-a/sr-broken.yaml" name="Increment A sr broken" time="14.306"/>
  </testsuite>
</testsuites>
```

## Waiting: `within` and `every`

An assertion in `given` or `then` waits 60 seconds by default and tries again every 2 seconds.
`within` and `every` change this for one step:

```yaml
- check_result: { cluster: hana_cluster, check: "156F64", result: critical, within: 120s }
```

A duration is a number with `ms`, `s`, `m` or `h`. `when` steps do not wait, so `within` in a
`when` step is an error:

```text
$ barbecue test --project docs /tmp/t10b/bad2.yaml
barbecue: in /tmp/t10b/bad2.yaml: when step 2 (counting from 1): `within` is not allowed in a `when` step: only `given` and `then` steps wait
```

## The steps

Steps that ask Trento need a stack with a Trento server. The column "Polls" says whether the
step waits until it passes.

| Step | Body | Polls |
|---|---|---|
| `hosts_registered` | `{ count, heartbeat? }`: this many hosts of the spec are in web, with this heartbeat. | yes |
| `host` | `{ name, <field>: <matcher>... }`: fields of the host in `GET /api/v1/hosts`. | yes |
| `cluster` | `{ name, <field>: <matcher>... }`: fields of the cluster in `GET /api/v2/clusters`. | yes |
| `database` | `{ sid, <field>: <matcher>... }`: the database with this SID that has an instance on the hosts of the spec. | yes |
| `sap_system` | `{ sid, <field>: <matcher>... }`: the SAP system with this SID that has an application instance on the hosts of the spec. | yes |
| `act` | `<action name>`: applies a named action, then waits until every host wrote the new files. | no |
| `patch` | `[<patch>...]`: applies patches to the model, then waits for the files. | no |
| `select_checks` | `{ cluster, checks: [...] }`: selects checks in web and waits until web stores them. | no |
| `start_checks` | `{ cluster }`: starts the selected checks. | no |
| `execution` | `{ cluster, status }`: the status of the execution that the last `start_checks` started. | yes |
| `check_result` | `{ cluster, check, result }`: the result of one check in that execution. | yes |
| `request_operation` | `{ operation, target, params? }`: asks web to run an operation. | no |
| `operation` | `{ target, result }`: the result of the operation on that target. | yes |
| `agent_called` | `{ host?, command, args_contain? }` or `{ host?, soap, instance? }`: the agent made this call. | yes |
| `no_unmatched_calls` | `true`: no rule was missing for any call. | no |
| `payloads_match` | `{ fixture, types, within? }`: collector stacks only, see below. | yes |

A field name can be a dotted path into the JSON of web, for example `details.maintenance_mode`.
A number in the path selects a list item.

### Matchers

A field takes one of three matchers:

| Matcher | Result |
|---|---|
| a plain value | Passes on a field that equals the value. |
| `{ contains: <value> }` | Passes on a text that contains the text. Passes on a list with an item that matches. Passes on a map with the keys and values of the given map. |
| `{ in: [<value>...] }` | Passes on a field that equals one of the values. |

### Targets of operations

`request_operation` and `operation` name a target in one of these forms:

| Target | Web route |
|---|---|
| `{ cluster }` | `/api/v1/clusters/:id/operations/<operation>` |
| `{ host }` | `/api/v1/hosts/:id/operations/<operation>` |
| `{ cluster, host }` | `/api/v1/clusters/:id/hosts/:host_id/operations/<operation>` |
| `{ sap_system }` | `/api/v1/sap_systems/:id/operations/<operation>` |
| `{ sap_system, host, instance_number }` | `/api/v1/sap_systems/:id/hosts/:host_id/instances/:nr/operations/<operation>` |
| `{ database }` | `/api/v1/databases/:id/operations/<operation>` |

A SAP system or a database is the one with that SID that has an instance on the hosts of the
spec. The [operations page](operations.md) lists the operations and their parameters.

### Calls

`agent_called` reads the call log of the controller:

- `command` matches the base name of the program. A call through `su -lc "<command>"` matches
  any word of the command, because the agent runs the HANA tools that way.
- Each text of `args_contain` must appear in the arguments.
- `soap` matches a SAPControl operation, for example `Stop`. `instance` limits it to one
  instance number.
- Without `host`, a call on any host of the spec matches. Web picks the node that runs a
  cluster operation, so cluster specs often leave out `host`.

## The rules that keep a spec honest

Web keeps its state between specs, and a spec that runs again uses the same salt and the same
hosts. These rules keep a spec from passing on a state that an earlier run left.

**`given` pins the baseline that `then` asserts.** Assert in `given` the value that `then`
expects to change. `specs/increment-b/drift.yaml` asserts that every check passes before it
changes the corosync token. A wrong `when` then cannot pass by accident.

**Only the latest `when` sets the call baseline.** `agent_called` and `no_unmatched_calls`
count only the calls after the start of the latest `when` step. Without a `when`, they count
the calls after the setup. If the calls of a later request belong to the same count, put that
request in `then`. `specs/increment-c/cluster-maintenance.yaml` requests maintenance on in `when` and
maintenance off in `then`.

**`check_result` and `execution` read the new execution only.** They read the execution that
the latest `start_checks` of the spec started. An execution from an earlier run never counts.
Without a `start_checks` in the spec, they break the spec.

**The runner waits for web before checks and cluster operations.** Web answers some requests
before it stores their result. The runner waits in these places, each for at most 10 seconds:

- `select_checks` waits until web reports the new selection.
- `start_checks` waits until web lists every node of the cluster as a member. An execution
  runs on the members of the moment it starts, so a node that joins later gathers no facts. A node that never joins breaks the spec.
- `start_checks` tries again while web answers "No checks were selected".
- `request_operation` on a `{ cluster }` or `{ cluster, host }` target waits until web lists the
  nodes as members. Web answers 404 until then, so a 404 within the bound is tried again.

**Quote check IDs.** YAML reads `822E47` as a number. Write `"822E47"`.

**End with `no_unmatched_calls: true`.** A command that no rule answers then fails the spec.

## Collector specs

A spec with `stack: collector` runs on a stack from `barbecue up --collector`. That stack has
no Trento server: the controller keeps the payloads that the agents send. The setup waits for
a host payload of every host. Steps that ask Trento are not allowed.

```yaml
name: Import sap-system-java payloads
scenario: sap-system-java
stack: collector
then:
  - payloads_match:
      fixture: ../../crates/barbecue/tests/fixtures/photofinish/sap-system-java
      types: [host_discovery, cloud_discovery, subscription_discovery, saptune_discovery, sap_system_discovery]
      within: 120s
```

The run on a collector stack of `sap-system-java`:

```text
$ barbecue test --project docs specs/import
PASS Import sap-system-java payloads (specs/import/sap-system-java.yaml, 2.1s)
  ok      given setup: reset to sap-system-java with salt import-sap-system-java-payloads, wait for the host payloads (2.1s)
  ok      then  payloads_match: {"fixture":"../../crates/barbecue/tests/fixtures/photofinish/sap-system-java","types":["host_discovery","cloud_discovery","subscription_discovery","saptune_discovery","sap_system_discovery"]} (0.0s)
1 specs: 1 passed, 0 failed, 0 broken (2.1s)
```

`payloads_match` compares the collected payloads with the fixture folder, with the rules of
`barbecue roundtrip`. A relative folder is relative to the spec file. A collector spec on a
stack with a server is broken, and the reverse too.

### Compare single files and photofinish entries

`payloads_match` takes these fields:

| Field | Meaning |
|---|---|
| `fixture` | One fixture folder. |
| `fixtures` | A list of fixture folders. |
| `files` | A list of single fixture files, as a photofinish entry loads them. |
| `types` | The discovery types to compare. All types by default. |
| `ids` | The `ids.yaml` of the scenario: the ID map and the expected differences. |
| `entry` | The photofinish entry whose expected differences apply (`entries` in `ids.yaml`). It needs `ids`. |

A step needs `fixture`, `fixtures` or `files`. The folder of a spec for an imported landscape
has one such spec for each photofinish entry in `specs/photofinish/<landscape>/`.

## Identities

An imported scenario pins the fixture identities: agent IDs, machine IDs, cluster authkeys and
HANA landscape IDs. A spec on a Trento server replaces them with identities from the salt of the
spec, so that two specs never share a host, a cluster or a database in web. Before it does, the
setup deregisters the hosts of earlier identities with the same names in web, once their
heartbeat failed.

A spec can keep the pinned identities with the top-level key `identities: fixed`. The hosts then
have the IDs of the fixtures. A collector spec always keeps them, because `payloads_match`
compares the fixture IDs, and `identities: salted` is an error there.

```yaml
name: Fixture identities on a server
scenario: healthy-27-node-SAP-cluster
identities: fixed
```

## Deregister a host

Two steps deregister a host in web and check the result. Both need a Trento server.
`deregister_host` sends `DELETE /api/v1/hosts/<id>` for a host of the spec. Web 3.2.0 takes it
only when the heartbeat of the host failed, so stop the agent first. `host_deregistered` waits
until web lists no host with that name. This is the start of
`specs/photofinish/healthy-27-node-SAP-cluster/server/host-vmhdbdev01-restore.yaml`:

```yaml
given:
  - act: agent-stop-vmhdbdev01
  - host: { name: vmhdbdev01, heartbeat: critical, within: 120s }
  - deregister_host: vmhdbdev01
  - host_deregistered: { name: vmhdbdev01, within: 60s }
```

## Run specs

```text
barbecue test specs/increment-a                     # every *.yaml of the folder, sorted
barbecue test specs/increment-b/drift.yaml          # one file
barbecue test --filter failover specs/increment-a   # names or files that contain "failover"
barbecue test --fail-fast specs/operations          # stop after the first spec that does not pass
```

A folder gives its `*.yaml` files in sorted order, without subfolders. A stack serves one
scenario, so run the specs of one scenario on its stack. The [For developers: CI page](../dev/ci.md) shows how
CI groups the specs by scenario.
