<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# The model and the rules

This page describes the engine of barbecue: the model, the paths that address it, the rules that
answer the agent, the templates, the effects and the baselines. The code is in
`crates/barbecue-core`. Users find a shorter version in
[Scenarios and actions](../user/scenarios.md).

## The model

The model is a JSON value, read from `scenario.yaml`. It mirrors the inputs of agent 3.2.0: a
structured copy of what the agent reads, not high-level fields. As a result, every value that
the agent reads has a path, and a patch can change it. Readable names live in the named
actions.

Each host keeps `name`, `ip`, `machine_id` and `sap_instances` at the top, because the stack
reads them. The agent inputs are grouped by source:

| Key | Source on a real host |
|---|---|
| `os` | Files under `/etc`: `os-release`, `fstab`, the accounts, sudoers, kernel parameters. |
| `network` | `/etc/hosts` and the extra addresses of the host. |
| `cloud` | The provider, and the cloud metadata answers. |
| `subscription` | `SUSEConnect`. |
| `packages` | `rpm`, keyed by package name. |
| `units` | systemd over D-Bus, keyed by unit name. |
| `files` | Any other file, keyed by its absolute path. |
| `saptune` | `saptune`. |
| `sap` | The SAP tools, the SAPControl answers, the profiles and the HANA view. |
| `agent` | The setup of the agent: `force_id`, `running`, `prometheus`. |
| `hardware` | `cpus`, `sockets`, `memory_mb`, `boot_time`: fake `/proc` files that the agent reads through `HOST_PROC`. |

Each item of `clusters` has `name`, `nodes`, `corosync`, `sbd`, `cib` and `crm_mon`. The `cib` is
the CIB, the cluster information base that holds the Pacemaker configuration. An imported
cluster can also have `state` (the answer of `crmadmin -qS`) and `per_node.<host>`: the answers
of a node that saw another CIB, crm_mon or state, or that was offline.

A hand-made host lists its SAP instances in `sap.instances`, with `sid`, `number`, `features`,
`dispstatus` and `processes`. An imported host keeps `sap.systems`: for each system the
profile, the landscape ID and the databases, and for each instance the three SAPControl lists
and the HANA tool output. The operations add `sap_control.commands` at the top of the model.

### XML trees

The CIB and the crm_mon output are XML documents, kept as JSON trees
(`barbecue_core::xml`):

```json
{"tag": "nvpair", "attrs": {"name": "maintenance-mode", "value": "false"}, "children": []}
```

- `tag`, `attrs` and `children` are always there. `text` is there only for an element with
  text. Child order is kept.
- The root element can carry `declaration`: `{"version": "1.0", "encoding": "UTF-8"}`.
- Comments, processing instructions, the DOCTYPE and whitespace between elements are dropped.
  Mixed content keeps one `text`, written before the children.
- Both directions refuse a nesting deeper than 64 levels.

The `xml` filter of the templates writes a tree back as XML.

## Paths

A path addresses values of the model (`barbecue_core::patch`). Patches, `tui.yaml`, the
template function `at` and spec field names of the model use it.

```text
path       = segment *( "." segment )
segment    = name [ bracket ]       a key, then at most one bracket
           | quoted-key             a key with any characters: ["sbd.service"]
           | "@" name               an attribute of an XML element
bracket    = quoted-key | "[" index "]" | "[*]" | "[" term "=" term "]"
quoted-key = "[" quoted "]"
term       = quoted | word
quoted     = '"' text '"'           inside, \" is a quote and \\ a backslash
name       = 1*( any character but . [ ] " ), not starting with @
word       = 1*( any character but [ ] " = ); in the value of k=v, = is allowed too
index      = 1*DIGIT
```

What each form selects:

| Form | On a map or a list | On an XML element |
|---|---|---|
| `name` | The key. A number indexes a list. | The first child with the tag `name`. If there is none and `name` is a field of the element (`tag`, `attrs`, `children`, `text`, `declaration`), that field. |
| `["any.key"]` | The key, also with dots, brackets or quotes. It never indexes a list. | |
| `name[k=v]` | The first map of the list `name` whose field `k` equals `v`. | The first child `name` whose attribute `k` equals `v`. |
| `name[3]` | Item 3 of the list `name`. | The fourth child with the tag `name`. |
| `name[*]` | Every item of the list `name`. | Every child with the tag `name`. |
| `@k` | | The attribute `k`. |

- Quote a value that holds `]`, `[` or `"`: `nvpair[name="a]b"]`.
- Values compare as text, so `[port=22]` matches the number 22.
- `[*]` that matches nothing is not an error. A missing list has no items.
- `units["sbd.service"]` is the key `units`, then the key `sbd.service`.

## Patches

A patch applies to every value that its path selects. It applies as one unit: if it fails, the
model stays as it was.

| Patch | Behavior |
|---|---|
| `set: { path, value }` | Sets the value. Missing keys and attributes are created, and null becomes a map. |
| `unset: { path }` | Removes the value. Nothing to remove is fine. |
| `remove: { path }` | Removes the value. Nothing to remove is an error, except under `[*]`. |
| `increment: { path, by }` | Adds `by` to an integer. A missing value counts as 0. An XML attribute keeps the number as text. |
| `append: { path, value }` | Pushes to a list, or adds a child to an XML element. A missing list is created. |
| `merge: { path, value }` | Deep merges a map. Nested maps merge, other values replace. |

## Rules

Rules decide which template answers a call. The shared rules are in `templates/rules/`, one file
for each area:

| File | Area |
|---|---|
| `cluster.yaml` | Pacemaker, corosync and SBD. |
| `host.yaml` | dmidecode, systemd-detect-virt, SUSEConnect, rpm, sudo, sysctl, df, the fake `/proc` files. |
| `saptune.yaml` | saptune. |
| `systemd.yaml` | systemd on D-Bus (`@systemd` commands). |
| `sap.yaml` | sappfpar, hdbnsutil, the HANA python scripts, the SAPControl SOAP operations, the SAP files. |
| `sap-tools.yaml` | saphostctrl, disp+work, the profiles, the HA web methods. |
| `os.yaml` | The operating system files of the checks: accounts, sudoers, fstab, os-release, products. |
| `network.yaml` | `/etc/hosts` and the addresses. |
| `cloud.yaml` | The cloud metadata answers. |
| `files.yaml` | `host.files`: any other file. |
| `operations.yaml` | The commands of the operations, with their effects. |

A rules file has up to four lists: `commands`, `files`, `soap` and `metadata`. A rule ID is
unique across all files and kinds. The loader reads `templates/rules.yaml` first, then the
files of `templates/rules/` in file name order. Both are optional.

### Command rules

```yaml
- id: corosync-cmapctl
  when: cluster is not none
  command: corosync-cmapctl
  args: { exact: ["-b"] }
  template: cluster/corosync_cmapctl.j2
```

| Field | Meaning |
|---|---|
| `id` | The rule ID. The call log shows it. |
| `command` | The base name of the program. |
| `args` | `any` (the default), `{ exact: [...] }`, `{ prefix: [...] }` or `{ regex: "..." }`. A regex matches the arguments joined by spaces. |
| `user` | The user of `su`, for the SAP tools. |
| `hosts` | Only these hosts. |
| `when` | A minijinja expression. False means that the rule does not match, and the next rule gets the call. |
| `template`, `stdout`, `stderr` | The answer: a template, or fixed text. |
| `exit_code`, `exit_code_expr` | The exit code: a number, or an expression that wins over it. |
| `effects` | The changes of the model, see [Effects](#effects). |
| `counters` | Counter names that go up by one at each answer. |

The first rule in file order whose command, arguments, user and hosts match, and whose `when`
is true, answers. Put a narrow rule before a broad one.

### File rules

```yaml
- id: corosync-conf
  path: /etc/corosync/corosync.conf
  template: files/corosync.conf.j2
  when: cluster is not none
```

A file rule writes one file, or one file for each item of `each`. `path`, `owner` and `group`
are templates. `mode` is a number (`0o644` by default), and `mode_expr` gives an octal text
such as `"0640"`. `encoding: hex` turns the rendered hex text into bytes, for binary files such
as the corosync authkey. With `each`, the path and the template see `extra.item` and
`extra.key`.

### SOAP rules

A SOAP rule answers a SAPControl operation: `operation` is the name of the body element, for
example `GetProcessList`. It has a `template` of the response element or a `fault` text, never
both. `when` and the template see `extra.instance`, `extra.operation` and `extra.request`, the
fields of the request. A call without a matching rule gets the SOAP fault.

### Metadata rules

A metadata rule answers a cloud metadata request that fakehost forwards: `method` (GET by
default), `path` (a regex on the request path), `headers`, `when`, and `template` or `body`. No
match, or a false `when`, answers 404.

### Scenario rules

A scenario can have its own `rules.yaml`. A scenario rule with the ID of a library rule replaces
that rule in place. Every other scenario rule goes before all library rules, so that it can win
over a broad library rule.

## Templates

The engine is minijinja. The loader reads every `.j2` file under `templates/`, then under
`<scenario>/templates/`. A scenario template replaces the library template with the same
relative path. Undefined values are errors, so a typo fails loudly.

A template sees these variables:

| Variable | Value |
|---|---|
| `model` | The whole model. |
| `host` | The host of the call. |
| `cluster` | The cluster whose `nodes` hold the host, or `none`. |
| `args` | The arguments after the command. |
| `extra` | `user` and `stdin` for a command. `instance`, `operation` and `request` for SOAP. `path` for metadata. `item` and `key` for a file rule with `each`. |
| `counters` | The counters of the controller. |

The filters `md5_hex`, `b64`, `hex`, `xml` and `sha512_crypt(salt)`, and the functions
`at(value, "path")` and `cib_primitives(cib, type)`, come with barbecue. `at` reads a path. For
no match it gives `none`, and for a `[*]` path it gives a list.

`templates/lib/` holds macros that several templates import.

## Effects

A command rule or a SOAP rule can carry effects. An effect is a patch, or a use of a library
action:

```yaml
effects:
  - use: saptune-solution
    with: { host: "{{ host.name }}", solution: "{{ args | last }}" }
```

The `with` values are templates with the context of the call. The effects of one call apply as
one unit. If one fails, the call gets HTTP 500 and the model stays as it was.

### Deferred effects

An effect with `after` waits (`barbecue_core::deferred`):

- `after: { calls: <n>, rule: <id> }` applies after the n-th later call that rule `<id>`
  answers on the host of the deferring call. For a named action, calls on any host count. Use it
  where the agent polls, for example a start sequence.
- `after: { seconds: <n> }` applies n seconds after the effect was deferred. Use it where
  nothing polls, for example a reboot.

The rules of deferred effects:

- A deferred patch of a rule applies as written.
- A deferred `use` renders its `with` at once, because the call is gone later. The library
  action expands against the model of the moment it applies.
- A deferred patch inside a library action renders with the model of the moment it applies.
  So it can read what changed in between, for example a cancelled shutdown.
- Effects that become due at the same moment apply in the order they were deferred, after the
  effects of the call that made them due.
- At most 256 effects wait at once. One more is refused.
- An effect that waits for calls expires 600 seconds after it was deferred.
- A due effect that fails, a refused effect and an expired effect never fail a call. Each one
  shows in `effect_failures` of `GET /v1/state`, and in the call log as an `effect` record
  without a rule. As a result, `no_unmatched_calls` fails the spec.

`GET /v1/state` lists the waiting effects in `pending`, with `calls_left` or `due_in_ms`.
[Operations](../user/operations.md#changes-that-take-time) shows a real list.

### Counters

A command rule with `counters` raises each named counter by one at each answer. Templates read
them as `counters`. A counter alone does not change the generation, so the file long poll of
fakehost does not wake up for it. File templates must not read counters: their files do not
change. Use a deferred effect for a change that a file must show.

## Named actions and the library

A named action in `actions.yaml` is a list of patches, or
`{ use: <library action>, with: { <param>: <value> } }`. Its `with` values are plain values.

The library is in `templates/actions/library/*.yaml`, one or more actions in each file:

```yaml
saptune-solution:
  - set: { path: "hosts[name={{ params.host }}].saptune.solution", value: "{{ params.solution }}" }
```

- Every string of a library patch, map keys included, is a template with `params` (the `with`
  map) and `model`.
- A string that is one expression, such as `"{{ params.solution }}"`, keeps the type of its
  value. A number stays a number, a map stays a map, and `null` stays null.
- The parameters of an action are the `params.<name>` that its templates read. Each one is
  required, and an unknown `with` key is an error.
- A library patch can carry `after` on the line after the operation key, in the same list item.
- An action expands at the moment it runs, against the model of that moment.

The loader checks what it can without the model: the shape of every patch, the syntax of every
template, the parameters of every use, and the rule of every `after` that waits for calls.

`barbecue act --catalog <file or folder>` reads a catalog in the same format
(`ActionLibrary::load_file`). `ActionLibrary::merged` joins it with the library of the stack and
refuses a name that both define, or that two files of a folder define. The CLI expands the
action on its own machine against the live model (`expand_staged`) and sends the patches as one
change to `POST /v1/patches`. An action with deferred patches (`after`) cannot come from a
catalog, because the controller keeps the deferred effects of its own rules and actions only.
`--param` values are typed on the command line: `true` and `false` are booleans, an integer
without a leading zero is a number, and anything else is text. `barbecue set` sends one `set`
patch whose value is not a template.

## Baselines

A baseline is a model fragment with best-practice values, in `templates/baselines/<name>.yaml`:

- `host` merges into each node of a cluster.
- `cluster` merges into each cluster.
- `per_sid` is a host fragment, rendered once for each SAP system of the host with `sid`. The
  renders merge with each other, and their lists join.

A hand-made scenario lists its baselines (`baselines: [kvm, hana-scale-up, saptune-hana]`), in
order. A later baseline wins over an earlier one, and the scenario wins over all of them. Maps
merge deeply, and other values replace. Text values are templates.

An imported scenario lists none. For each cluster with a CIB tree, the loader finds the
baselines of its environment, as web 3.2.0 detects it from the cluster discovery:

- The provider: the `cloud.provider` of the first node that has one.
- The type, read from the CIB:
  - A cluster property that ends in `_glob_topology` gives `hana-scale-up-angi` for `ScaleUp`
    and `hana-scale-out-angi` for `ScaleOut`.
  - Else a `SAPHanaTopology` primitive with `SAPHana` gives `hana-scale-up`, and with
    `SAPHanaController` it gives `hana-scale-out`.
  - Else an even number of `SAPInstance` primitives whose ID does not hold `HDB` gives
    `ascs-ers`.

A test keeps the imported values true: every leaf of every imported scenario survives the
load.

## Identities

The loader fills each identity that the scenario does not pin
(`barbecue_core::identity`):

| Identity | Derivation |
|---|---|
| `machine_id` | `hex(sha256("barbecue:" + salt + ":" + host))[0..32]` |
| Agent ID | UUIDv5 of the trimmed machine ID in the namespace `fb92284e-aa5e-47f6-a883-bf9469e7a0dc`. The agent computes it the same way. `agent.force_id` wins. |
| Corosync authkey | `sha256("barbecue-authkey:" + salt + ":" + cluster)`, 32 bytes. The agent reports its MD5 as the cluster ID. |
| Cluster ID in web | UUIDv5 of that MD5, in the same namespace. |
| HANA landscape ID | `hex(sha256("barbecue-landscape:" + salt + ":" + sid))[0..32]`. The agent reports its MD5 as the database ID. |

The salt is the scenario name. In a test run it is the `salt` key of the spec, else the slug
of the spec name: lowercase, with `-` between the words.

An included folder (see [Fleets](#fleets)) takes its own scenario name as its salt. When the
fleet loads with another salt, the folder takes `<salt>/<name>`.

### Pinned identities

An imported scenario pins every value that the agent hashes into an ID: `agent.force_id` and
`machine_id` of each host, `authkey_hex` of each cluster and `landscape_id` of each HANA system.
The loader fills only what the scenario leaves out, so a pinned value wins over the salt. The
IDs that web shows then follow from the pinned values, and `ids.yaml` of the scenario maps them
to the IDs of the photofinish fixtures.

`POST /v1/reset` takes `identities: fixed | salted`. `fixed` is the default. It keeps the pinned
identities. `salted` replaces them with identities from the salt
(`barbecue_core::identity::salt_pinned_identities`): each host loses `agent.force_id` and gets the
machine ID of the salt, each cluster gets the authkey of the salt, and each pinned
`landscape_id` becomes the landscape ID of the salt and the pinned value, so the hosts of one
database keep sharing it. The spec runner sends `salted` for a spec on a Trento server, unless the
spec says `identities: fixed`. A hand-made scenario pins nothing, so both modes give it the same
identities.

### The IDs that web shows

`barbecue ids` and `ids.yaml` use `barbecue_core::identity`:

| ID in web | Derivation |
|---|---|
| Host | The agent ID. |
| Cluster | UUIDv5 of the cluster ID that the agent reports (the MD5 of the authkey), in the agent namespace. |
| Database | UUIDv5 of the database ID that the agent reports (the MD5 of the landscape ID), in the agent namespace. |
| SAP system | UUIDv5 of the tenant, in the namespace of the web ID of its database. |

`barbecue ids` refuses a scenario in which two definitions of one name get different IDs.

## Fleets

`scenario.yaml` may list `include:`, a list of `{ scenario: <folder>, paused: <bool> }` with
`paused: true` as the default. Each folder is a sibling folder of the scenario. The loader
(`barbecue_core::scenario`) loads it as a scenario of its own, with its baselines, its checks and
its identities. Then the hosts and the clusters of the folder follow those of the including
scenario, in list order.

- A paused folder gets `agent.running: false` on each host.
- The IP of each host of an included folder moves up by the number of hosts that come before it
  in the fleet. The imported folders all number their hosts from `172.31.0.11`, so the fleet
  numbers its hosts on from there, as one import of all the folders would.
- A host name, a cluster name or a host IP that two scenarios of the fleet hold is an error that
  names both scenarios. A folder that is listed twice, a folder that has `include:` itself and a
  name that is not a plain sibling folder (letters, digits, `.`, `_`, `-`) are errors too.
- The actions, the rules and the templates of an included folder stay out of the fleet.

`barbecue import --photofinish` writes `demo/scenario.yaml` as such a list of eight folders. The
file has 961 bytes, where the union of the eight models had 1.2 MB, and the loaded model is the
same.

## Agent launch values and the identity generation

Each host has its own identity generation, which `GET /v1/hosts/<host>/files` returns as
`identity_generation`. fakehost reads the host info again and restarts the agent when it changes.
A reset gives a host a new one only when its agent ID or its launch values differ from the launch
of its last generation, or from the model before the reset (a patch can have changed it). The
launch values are `agent.force_id`, `HOST_PROC` (from `hardware`) and the Prometheus flags. The
other hosts take the reset as new files, and their agents report it at their next discovery.
Before this change, every reset restarted every agent, and a 27-host fleet sent about 150
payloads to web at once.
