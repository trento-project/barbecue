<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Extend barbecue

This page shows how to teach barbecue a new answer: a command, a file, a SOAP operation, an
effect or a library action. The examples ran against a copy of `hana-scale-up` in
`/tmp/t10b/ext/hana-scale-up`, with its own `rules.yaml` and `templates/`. A change of the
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

## Add a command rule

The rule (in the scenario `rules.yaml`, or in `templates/rules/cluster.yaml`):

```yaml
commands:
  # `corosync-cmapctl -b <key>` prints one key of the runtime configuration.
  - id: corosync-cmapctl-key
    when: cluster is not none
    command: corosync-cmapctl
    args: { regex: '^-b \S+$' }
    template: cluster/corosync_cmapctl_key.j2
```

The template `templates/cluster/corosync_cmapctl_key.j2`:

```jinja
{%- set key = args[1] -%}
{%- if key == "totem.token" -%}
totem.token (u32) = {{ cluster.corosync.token }}
{% else -%}
Can't get key {{ key }}. Error CS_ERR_NOT_EXIST
{% endif -%}
```

A real template starts with the license comment block, like the other templates. Then render
the answer, before and after an action:

```text
$ barbecue render --scenario /tmp/t10b/ext/hana-scale-up --templates templates --host node01 --command "corosync-cmapctl -b totem.token"
totem.token (u32) = 5000
$ barbecue render --scenario /tmp/t10b/ext/hana-scale-up --templates templates --host node01 --action corosync-token-drift --command "corosync-cmapctl -b totem.token"
totem.token (u32) = 30000
```

Keep a rule narrow. The regex matches the arguments joined by spaces, so `-b` alone still goes
to the library rule `corosync-cmapctl`.

## Add a file

```yaml
files:
  - id: demo-motd
    path: /etc/motd
    template: files/motd.j2
```

With the template `{{ host.name }} is a fake SAP host of the scenario {{ model.name }}.`:

```text
$ barbecue render --scenario /tmp/t10b/ext/hana-scale-up --templates templates --host node02 --files | grep -A1 'motd'
==> /etc/motd (mode 0644)
node02 is a fake SAP host of the scenario hana-scale-up.
```

fakehost writes the file at its next sync. A file rule can use `when`, `each`, `owner`, `group`,
`mode`, `mode_expr` and `encoding: hex`.

## Add a SOAP operation

A SOAP rule answers one SAPControl operation with a template of the response element, or with a
fault. sapstartsrv answers a fault for a web method that the instance does not serve:

```yaml
soap:
  - id: list-log-files
    operation: ListLogFiles
    fault: "Not implemented by barbecue"
```

```text
$ barbecue render --scenario /tmp/t10b/ext/hana-scale-up --templates templates --host node01 --soap ListLogFiles
<?xml version="1.0" encoding="UTF-8"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SAPControl="urn:SAPControl" xmlns:SAPCCMS="urn:SAPCCMS"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Server</faultcode><faultstring>Not implemented by barbecue</faultstring></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>
```

A fault counts as a matched call. A template sees the fields of the request as `extra.request`,
and `when` can select on them. `templates/rules/sap.yaml` and `operations.yaml` have real
examples.

## Add an effect

An effect changes the model at each answer of its rule. This rule reloads corosync and sets the
token back to 5000:

```yaml
commands:
  - id: corosync-cfgtool-reload
    when: cluster is not none
    command: corosync-cfgtool
    args: { exact: ["-R"] }
    stdout: "Reloading corosync.conf...\nDone\n"
    effects:
      - use: corosync-token
        with: { cluster: "{{ cluster.name }}", token: 5000 }
```

The calls through the shims, against a controller on the copy (port 30901):

```text
$ ./corosync-cmapctl -b totem.token
totem.token (u32) = 5000
$ curl -s -X POST http://127.0.0.1:30901/v1/actions/token-azure | python3 -c '...print the generation...'
generation 2
$ ./corosync-cmapctl -b totem.token
totem.token (u32) = 30000
$ ./corosync-cfgtool -R
Reloading corosync.conf...
Done
$ ./corosync-cmapctl -b totem.token
totem.token (u32) = 5000
```

A patch in a rule effect is not a template: it applies as written. A path with
`{{ cluster.name }}` fails, and the call gets HTTP 500:

```text
Error: Internal("applying an effect: effect 1: path \"clusters[name={{ cluster.name }}].corosync.token\": segment \"clusters[name={{ cluster.name }}]\": no item with name=\"{{ cluster.name }}\"")
```

To use values of the call, use a library action. Its `with` values are templates with the
context of the call: `host`, `cluster`, `args`, `extra` and `model`.

An effect that takes time gets `after`. See [Deferred effects](model.md#deferred-effects).

## Add a library action

A library action is a list of patches with parameters, in `templates/actions/library/*.yaml`.
The examples above used this one, in `/tmp/t10b/tpl/actions/library/corosync.yaml`:

```yaml
# The corosync token of `cluster` becomes `token`.
corosync-token:
  - set: { path: "clusters[name={{ params.cluster }}].corosync.token", value: "{{ params.token }}" }
```

A named action of a scenario uses it too:

```yaml
token-azure:
  use: corosync-token
  with: { cluster: hana_cluster, token: 30000 }
```

```text
$ barbecue render --scenario /tmp/t10b/ext/hana-scale-up --templates /tmp/t10b/tpl --host node01 --action token-azure --command "corosync-cmapctl -b totem.token"
totem.token (u32) = 30000
```

`"{{ params.token }}"` is one expression, so the value stays the number 30000. Write an action so
that it changes every source that reports the change. `hana-failover` changes crm_mon, the CIB
and the HANA view of both hosts, because the agent reads all three.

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
a broad scenario rule takes calls that a library rule answered before. Without its regex, the
rule `corosync-cmapctl-key` above also takes `corosync-cmapctl -b`, and its template fails:

```text
$ barbecue render --scenario /tmp/t10b/ext2/hana-scale-up --templates /tmp/t10b/tpl --host node01 --command "corosync-cmapctl -b"
Error: Template { template: "cluster/corosync_cmapctl_key.j2", error: "rendering template cluster/corosync_cmapctl_key.j2: undefined value: `args[1]` is undefined (from line 1) (in cluster/corosync_cmapctl_key.j2:2)" }
```

The call log names the rule that answered each call. If an answer changes for no visible
reason, look there first. A scenario rule with the ID of a library rule replaces it in its place.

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
| `crates/barbecue-core/tests/operations.rs` | Offline replays of the operators: the calls of each operation in their order. |
| `crates/barbecue/tests/sap_operations.rs` | The SAP start and stop replays on imported scenarios. |
| `crates/barbecue/tests/repo_specs.rs` | Every spec of `specs/` loads, and every `act` exists. |
| `crates/barbecue/tests/checks_specs.rs` | Every flip patch changes what the agent reads. |
| `crates/barbecue-core/tests/golden/` | Golden outputs of the templates. |

See [Testing barbecue](testing.md) for the conventions.
