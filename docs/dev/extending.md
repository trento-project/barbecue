<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Extend barbecue

This page shows how to teach barbecue a new answer: a command, a file, a SOAP operation, a
library action or an effect. The examples work on a scratch copy of the scenario
`hana-scale-up` and of the template library, so the checkout stays as it is. A change of the
shared library puts the same rule in `templates/rules/<area>.yaml` instead.

[The model and the rules](model.md) describes every field that this page uses.

## The loop

1. Find the call that has no answer, in the call log.
2. Read what agent 3.2.0 runs and how it parses the output, in the agent source.
3. Put the facts in the model: in `scenario.yaml`, or in a baseline.
4. Write a template that turns the facts into the output.
5. Add a rule that sends the call to the template.
6. Look at the answer with `barbecue render`.
7. Add an offline test, then prove it live with a spec.

### Find the call

Every call that no rule answers is in the call log. The agent gets exit code 127:

```text
$ barbecue calls --project docs --unmatched
     2 2026-11-28T22:03:24.724569Z node01   exec corosync-cmapctl -b totem.token  -> NO RULE (127)
     3 2026-11-28T22:03:24.729502Z node01   exec hdbnsutil -sr_state  -> NO RULE (127)
```

`barbecue status` shows the count, and the spec step `no_unmatched_calls: true` fails on it.
Run a stack with the agent, then work through the list.

### Read the agent source

The reference is the agent at its release tag:

```text
git -C /path/to/agent show v3.2.0:internal/factsengine/gatherers/corosynccmapctl.go
```

The comments of the rules and templates name the agent file that each answer serves. Keep that
habit: a reader must find the parser that the output has to satisfy.

## Set up a scratch copy

Run these commands in the root of the checkout. They build the two binaries, copy the scenario
and the template library to `/tmp/barbecue-scratch`, and link three shims to `fakehost`:

```text
$ cargo build -p barbecue -p fakehost 2>&1 | tail -1
    Finished `dev` profile [unoptimized] target(s) in 9.03s
$ mkdir -p /tmp/barbecue-scratch/scenarios /tmp/barbecue-scratch/shims
$ cp -R scenarios/hana-scale-up /tmp/barbecue-scratch/scenarios/
$ cp -R templates /tmp/barbecue-scratch/templates
$ for name in corosync-cmapctl corosync-cfgtool shutdown; do ln -s "${CARGO_TARGET_DIR:-$PWD/target}/debug/fakehost" /tmp/barbecue-scratch/shims/$name; done
$ ls /tmp/barbecue-scratch /tmp/barbecue-scratch/shims
/tmp/barbecue-scratch:
scenarios
shims
templates

/tmp/barbecue-scratch/shims:
corosync-cfgtool
corosync-cmapctl
shutdown
```

The commands below expect the debug build of `barbecue` on your `PATH`. Put it there first:

```text
export PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PATH"
```

The scenario copy is `/tmp/barbecue-scratch/scenarios/hana-scale-up`. `barbecue render` finds the template library
two folders above it, so the copy needs no `--templates`. The examples add these files to the
copy:

- `rules.yaml`: the rules of the scenario.
- `templates/cluster/` and `templates/files/`: the templates of the scenario.

## Add a command rule

Write the rule to `/tmp/barbecue-scratch/scenarios/hana-scale-up/rules.yaml`. In the shared
library, it goes to `templates/rules/cluster.yaml`:

```yaml
commands:
  # `corosync-cmapctl -b <key>` prints one key of the runtime configuration.
  - id: corosync-cmapctl-key
    when: cluster is not none
    command: corosync-cmapctl
    args: { regex: '^-b \S+$' }
    template: cluster/corosync_cmapctl_key.j2
```

Write the template to
`/tmp/barbecue-scratch/scenarios/hana-scale-up/templates/cluster/corosync_cmapctl_key.j2`:

```jinja
{%- set key = args[1] -%}
{%- if key == "totem.token" -%}
totem.token (u32) = {{ cluster.corosync.token }}
{% else -%}
Can't get key {{ key }}. Error CS_ERR_NOT_EXIST
{% endif -%}
```

A template of the repository also starts with the license comment block. Then render the
answer, before and after an action:

```text
$ barbecue render --scenario /tmp/barbecue-scratch/scenarios/hana-scale-up --host node01 --command "corosync-cmapctl -b totem.token"
totem.token (u32) = 5000
$ barbecue render --scenario /tmp/barbecue-scratch/scenarios/hana-scale-up --host node01 --action corosync-token-drift --command "corosync-cmapctl -b totem.token"
totem.token (u32) = 30000
```

Keep a rule narrow. The regex matches the arguments joined by spaces, so `-b` alone still goes
to the library rule `corosync-cmapctl`.

## Add a file

Add a `files` list to `rules.yaml`:

```yaml
files:
  - id: demo-motd
    path: /etc/motd
    template: files/motd.j2
```

Write the template to `templates/files/motd.j2` of the scenario copy:

```jinja
{{ host.name }} is a fake SAP host of the scenario {{ model.name }}.
```

```text
$ barbecue render --scenario /tmp/barbecue-scratch/scenarios/hana-scale-up --host node02 --files | grep -A1 motd
==> /etc/motd (mode 0644)
node02 is a fake SAP host of the scenario hana-scale-up.
```

fakehost writes the file at its next sync. A file rule can use `when`, `each`, `owner`, `group`,
`mode`, `mode_expr` and `encoding: hex`.

## Add a SOAP operation

A SOAP rule answers one SAPControl operation with a template of the response element, or with a
fault. sapstartsrv answers a fault for a web method that the instance does not serve. Add a
`soap` list to `rules.yaml`:

```yaml
soap:
  - id: list-log-files
    operation: ListLogFiles
    fault: "Not implemented by barbecue"
```

```text
$ barbecue render --scenario /tmp/barbecue-scratch/scenarios/hana-scale-up --host node01 --soap ListLogFiles
<?xml version="1.0" encoding="UTF-8"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SAPControl="urn:SAPControl" xmlns:SAPCCMS="urn:SAPCCMS"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Server</faultcode><faultstring>Not implemented by barbecue</faultstring></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>
```

A fault counts as a matched call. A template sees the fields of the request as `extra.request`,
and `when` can select on them. `templates/rules/sap.yaml` and `operations.yaml` have real
examples.

## Add a library action

A library action is a list of patches with parameters, in `templates/actions/library/*.yaml`.
Write this one to `/tmp/barbecue-scratch/templates/actions/library/corosync.yaml`:

```yaml
# The corosync token of `cluster` becomes `token`.
corosync-token:
  - set: { path: "clusters[name={{ params.cluster }}].corosync.token", value: "{{ params.token }}" }
```

A named action of a scenario can use it. Add this to `actions.yaml` of the scenario copy:

```yaml
# The token of an Azure cluster, through the library action.
token-azure:
  use: corosync-token
  with: { cluster: hana_cluster, token: 30000 }
```

```text
$ barbecue render --scenario /tmp/barbecue-scratch/scenarios/hana-scale-up --host node01 --action token-azure --command "corosync-cmapctl -b totem.token"
totem.token (u32) = 30000
```

`"{{ params.token }}"` is one expression, so the value stays the number 30000. Write an action so
that it changes every source that reports the change. `hana-failover` changes crm_mon, the CIB
(the cluster information base, the Pacemaker configuration) and the HANA view of both hosts, because the agent reads all three.

## Add an effect

An effect changes the model at each answer of its rule. This rule reloads corosync and uses the
library action `corosync-token` to set the token back to 5000. Add it to the `commands` list of
`rules.yaml`:

```yaml
  # `corosync-cfgtool -R` reloads the configuration. The token goes back to 5000.
  - id: corosync-cfgtool-reload
    when: cluster is not none
    command: corosync-cfgtool
    args: { exact: ["-R"] }
    stdout: "Reloading corosync.conf...\nDone\n"
    effects:
      - use: corosync-token
        with: { cluster: "{{ cluster.name }}", token: 5000 }
```

An effect needs two calls in a row, so `barbecue render` cannot show it. Start a controller on
the scenario copy, without a token, and call it through the shims:

```text
$ barbecue controller --scenario /tmp/barbecue-scratch/scenarios/hana-scale-up --templates /tmp/barbecue-scratch/templates --listen 127.0.0.1:30901 &
2026-11-28T22:54:25.108167Z  WARN barbecue::controller: the API is unauthenticated: set --token or BARBECUE_TOKEN
2026-11-28T22:54:25.108599Z  INFO barbecue::controller: controller listening on 127.0.0.1:30901
$ export BARBECUE_CONTROLLER=http://127.0.0.1:30901 BARBECUE_HOST=node01
$ cd /tmp/barbecue-scratch/shims
$ ./corosync-cmapctl -b totem.token
totem.token (u32) = 5000
$ curl -s -X POST http://127.0.0.1:30901/v1/actions/token-azure | python3 -c 'import json, sys; print("generation", json.load(sys.stdin)["generation"])'
generation 2
$ ./corosync-cmapctl -b totem.token
totem.token (u32) = 30000
$ ./corosync-cfgtool -R
Reloading corosync.conf...
Done
$ ./corosync-cmapctl -b totem.token
totem.token (u32) = 5000
$ kill %1
```

The shims send each call to the controller of `BARBECUE_CONTROLLER`, as the host
`BARBECUE_HOST`. The `curl` applies the named action through the API of the controller.

A patch in a rule effect is not a template: it applies as written. With a plain `set` whose
path held `{{ cluster.name }}`, the call failed with HTTP 500:

```text
Error: Internal("applying an effect: effect 1: path \"clusters[name={{ cluster.name }}].corosync.token\": segment \"clusters[name={{ cluster.name }}]\": no item with name=\"{{ cluster.name }}\"")
```

To use values of the call, use a library action, as above. Its `with` values are templates with
the context of the call: `host`, `cluster`, `args`, `extra` and `model`.

An effect that takes time gets `after`. See [Deferred effects](model.md#deferred-effects).

## Reproduce a customer's output

To chase an agent bug with the real output of a customer, you need no rule. Put the output in an
override file of the scenario: see
[Reproduce a customer's output](../user/scenarios.md#reproduce-a-customers-output). An override
is output only. It answers with exit code 0, never applies an effect and covers commands only.
When the bug is clear, turn the output into facts of the model and a template, so that actions
and specs can change it.

## Answer a new gatherer

A check needs facts, and the agent gathers each fact with a gatherer
(`internal/factsengine/gatherers/` of the agent). To answer a new gatherer:

1. Read the gatherer: which file it reads, which command it runs or which D-Bus call it makes,
   and how it parses the result.
2. Find the values that the checks expect in the catalog of `trento-checks` 1.4.0.
3. Put the best-practice values in the right baseline of `templates/baselines/`, so that the
   checks pass by default.
4. Add the rule and the template.
5. Add a test to `crates/barbecue-core/tests/gatherers.rs`. It renders the input and parses it the
   way the agent does.
6. Add a flip spec: patch the value and expect the check result to change (see
   [Checks](../user/checks.md#flip-a-check-result)).
7. Run `barbecue coverage` on a stack. The fact must gather without errors on a host where the
   check applies.

## Traps

**A scenario rule shadows a library rule.** A scenario rule goes before every library rule. So
a broad scenario rule takes calls that a library rule answered before. Delete the `args` line of
`corosync-cmapctl-key` in the scratch copy, and the rule also takes `corosync-cmapctl -b`. Its
template then fails:

```text
$ barbecue render --scenario /tmp/barbecue-scratch/scenarios/hana-scale-up --host node01 --command "corosync-cmapctl -b"
Error: Template { template: "cluster/corosync_cmapctl_key.j2", error: "rendering template cluster/corosync_cmapctl_key.j2: undefined value: `args[1]` is undefined (from line 1) (in cluster/corosync_cmapctl_key.j2:2)" }
```

Put the `args` line back after the test.

The call log names the rule that answered each call. If an answer changes for no visible reason,
look there first. A scenario rule with the ID of a library rule replaces it in its place.

**File templates must not read counters.** A counter does not change the generation, so fakehost
does not fetch the files again. Use a deferred effect for a change that a file must show.

**A template error is loud.** Undefined values are errors. The controller answers HTTP 500 with
the template name and the error, records the call and keeps running.

**`when` falls through.** A rule whose `when` is false does not match, and the next rule gets the
call. Without any match, the answer is exit code 127.

## Tests

Each change gets an offline test before the live check. The test files that matter most:

| Test file | What it covers |
|---|---|
| `crates/barbecue-core/tests/library.rs` | The answers of the shared library for `hana-scale-up`. The checks of increment B. |
| `crates/barbecue-core/tests/gatherers.rs` | The inputs of the checks gatherers, parsed like the agent parses them. |
| `crates/barbecue-core/tests/operations.rs` | Offline replays of the operations: the calls of each operation in their order. |
| `crates/barbecue/tests/sap_operations.rs` | The SAP start and stop replays on imported scenarios. |
| `crates/barbecue/tests/repo_specs.rs` | Every spec of `specs/` loads, and every `act` exists. |
| `crates/barbecue/tests/checks_specs.rs` | Every flip patch changes what the agent reads. |
| `crates/barbecue-core/tests/golden/` | Golden outputs of the templates. |

See [Testing barbecue](testing.md) for the conventions.
