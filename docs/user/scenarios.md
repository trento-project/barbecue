<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Scenarios and actions

A scenario describes the hosts, the clusters and the SAP systems of a stack. Every answer of
every fake host comes from it, so all hosts agree with each other. This page explains how a
scenario looks, how you change it while the stack runs, and how you check an answer without a
stack.

The pages for developers explain the model in full: [For developers: the model and the rules](../dev/model.md).

## Where the scenarios are

| Folder | What it holds |
|---|---|
| `scenarios/hana-scale-up/` | The hand-made scenario: two nodes, one Pacemaker cluster, one HANA database with system replication, on kvm. `barbecue up` uses it by default. |
| `scenarios/photofinish/<name>/` | The 11 landscapes of the photofinish fixtures of web 3.2.0, made by `barbecue import`. A landscape is a set of hosts, clusters and SAP systems that belong together. The folder `demo` is a fleet of eight of them. |
| `scenarios/variants/aws-ensa2-simple-mount/` | A copy of `aws-landscape` with an ENSA2 ASCS/ERS cluster and simple-mount file systems, for the checks that no imported landscape reaches. |

`barbecue up --scenario <folder>` starts a stack for any scenario folder, also one outside
this repository. Barbecue uses the template library that is built into it. Add `--templates`
to use the library of your checkout instead, for example after you changed a template:

```text
barbecue up --with-server --scenario scenarios/photofinish/aws-landscape --templates templates
```

## The files of a scenario

| File | What it holds |
|---|---|
| `scenario.yaml` | The model: the hosts and the clusters. It may also list `include:` folders, see [Fleets](#fleets-include). |
| `actions.yaml` | The named actions, for example `failover`. Optional. |
| `tui.yaml` | The rows of the key state panel of `barbecue tui`. Optional. |
| `ids.yaml` | The IDs of an imported scenario in the fixtures and in web, and the payload differences that `barbecue roundtrip` expects. Written by `barbecue import`. |
| `rules.yaml` | Rules of this scenario that add to or replace the shared rules. Optional, see [For developers: Extend barbecue](../dev/extending.md). |
| `overrides/` | Raw outputs that win over the rendered answers. Optional, see [Reproduce a customer's output](#reproduce-a-customers-output). |

The shared template library is `templates/` at the root of the checkout. It holds the rules,
the templates, the baselines and the shared action library.

## The model

The model holds the inputs of the agent, grouped by where the agent reads them. It holds
facts, not file contents: the templates turn the facts into files and command outputs.

Each host has these keys:

- `name` and `ip`: the host name and the address in the stack network.
- `sap_instances`: the SAP instance numbers. fakehost opens a SAPControl socket for each one.
- `machine_id`: the machine ID. The agent ID derives from it. Usually it is not in the file:
  see [Host identities](#host-identities).
- `agent`: settings of the agent, for example `force_id` (a fixed agent ID) or
  `running: false` (the agent is stopped).
- `cloud`, `subscription`, `packages`, `units`, `os`, `network`, `saptune` and `sap`: what the
  agent reads from the cloud metadata, `SUSEConnect`, `rpm`, systemd, the files under `/etc`,
  saptune and the SAP tools.

Each cluster in `clusters` has `name`, `nodes`, `corosync`, `sbd`, and two XML trees: `cib`
(the CIB, the cluster information base that holds the Pacemaker configuration: the output of
`cibadmin --query --local`) and `crm_mon` (the output of `crm_mon -X --inactive`). The nodes of a cluster share it.

An XML tree is a map with the keys `tag`, `attrs` and `children`, and `text` for an element
with text. This is the start of the CIB of `hana-scale-up`:

```yaml
cib:
  tag: cib
  attrs: {admin_epoch: "0", dc-uuid: "1", epoch: "42", have-quorum: "1", validate-with: "pacemaker-4.0"}
  children:
    - tag: configuration
      children:
        - tag: crm_config
          children:
            - tag: cluster_property_set
              attrs: {id: "cib-bootstrap-options"}
              children:
                - {tag: nvpair, attrs: {id: "cib-bootstrap-options-have-watchdog", name: "have-watchdog", value: "true"}}
```

The values in the file above are shortened. The file is `scenarios/hana-scale-up/scenario.yaml`.

### Baselines

A baseline is a model fragment with the best-practice values of one environment, in
`templates/baselines/`. There is one baseline for each cloud provider, one for each cluster
type, and `saptune-hana`. The hand-made scenario names its baselines:

```yaml
baselines: [kvm, hana-scale-up, saptune-hana]
```

An imported scenario names none. barbecue finds the provider and the cluster type of each of
its clusters, like web 3.2.0 does. The values of the scenario always win over a baseline.

## Address a value with a path

Actions, specs and `tui.yaml` name a value of the model with a path. A path is a list of
segments, joined by dots:

| Path | What it selects |
|---|---|
| `clusters[name=hana_cluster].corosync.token` | The corosync token of the cluster whose `name` is `hana_cluster`. |
| `hosts[name=node01].units["saptune.service"].active_state` | A key with a dot needs quotes and brackets. |
| `hosts[0].name` | Item 0 of the list `hosts`. |
| `clusters[name=hana_cluster].crm_mon.nodes.node[*].@maintenance` | The attribute `maintenance` of every `node` element. |
| `clusters[name=hana_cluster].cib.configuration.crm_config.cluster_property_set[id=cib-bootstrap-options].nvpair[name=maintenance-mode].@value` | One property of the CIB. |

In an XML tree, the segments work on elements:

- A name selects the first child element with that tag.
- `[k=v]` selects the first child whose attribute `k` is `v`.
- `@k` reads the attribute `k`.

Values compare as text, so `[port=22]` matches the number 22. The full grammar is in
[For developers: the model and the rules](../dev/model.md#paths).

## Actions

An action is a named change of the model. `actions.yaml` of a scenario holds them. An action
is a list of patches, or a use of an action of the shared library:

```yaml
# A list of patches.
corosync-token-drift:
  - set: { path: "clusters[name=hana_cluster].corosync.token", value: 30000 }

# A use of the library action hana-failover with its parameters.
failover:
  use: hana-failover
  with: { cluster: hana_cluster, sid: PRD, instance: "00", from: node01, to: node02 }
```

A patch has one of these operations:

| Operation | What it does |
|---|---|
| `set: { path, value }` | Sets the value. Missing keys are created. |
| `unset: { path }` | Removes the value. Nothing to remove is fine, so the action can run twice. |
| `remove: { path }` | Removes the value. Nothing to remove is an error. |
| `increment: { path, by }` | Adds `by` to a number. A missing value counts as 0. |
| `append: { path, value }` | Adds an item to a list, or a child element to an XML element. |
| `merge: { path, value }` | Merges a map into the value. Nested maps merge, other values replace. |

A patch applies to every value that its path selects. When a patch fails, the model stays as
it was.

Apply an action to a running stack with `barbecue act`. This run used a controller on port
30900 (project `docs`):

```text
$ barbecue act --project docs corosync-token-drift
Applied corosync-token-drift to hana-scale-up: generation 2.
$ barbecue act --project docs no-such-action
barbecue: POST /v1/actions/no-such-action: 404 Not Found: "no action named \"no-such-action\""
```

The second command exits with code 1. A spec applies an action with the step `act`, and a
spec can patch the model directly with the step `patch` (see [Specs](specs.md)).

### The action library

The shared library is in `templates/actions/library/`. Each action takes the parameters in the
table, and all of them are required.

| Action | Parameters | Change |
|---|---|---|
| `hana-failover` | `cluster`, `sid`, `instance`, `from`, `to` | `to` takes over from `from`. The DC (designated coordinator, the node that makes the cluster decisions), the virtual IP, the promoted instance and the HANA roles move in crm_mon, in the CIB and on both hosts. |
| `hana-sr-status` | `cluster`, `sid`, `instance`, `primary`, `secondary`, `status` | The system replication turns `SFAIL` or `SOK`. |
| `hana-instance-stop` | `cluster`, `host`, `sid`, `instance` | The HANA instance of the host stops (GRAY). |
| `cluster-maintenance` | `cluster`, `on` | The whole cluster goes in or out of maintenance mode. |
| `cluster-resource-maintenance` | `cluster`, `target`, `on` | One resource goes in or out of maintenance. |
| `cluster-node-maintenance` | `cluster`, `node`, `on` | One node goes in or out of maintenance. |
| `cluster-host-stop` | `cluster`, `host`, `dc` | The cluster stack of the host stops. `dc` is the DC afterwards. |
| `cluster-host-start` | `cluster`, `host`, `dc` | The cluster stack of the host starts again. |
| `saptune-solution` | `host`, `solution` | The applied saptune solution. `null` means that none is applied. |
| `systemd-unit-file-state` | `host`, `unit`, `state` | The unit file state, for example `enabled` or `disabled`. |
| `host-reboot` | `host`, `message` | Schedules a reboot. 10 s later the agent stops, 40 s later it runs again. |
| `host-shutdown-cancel` | `host` | Cancels a scheduled reboot. |
| `sap-control-command` | `id`, `sid`, `select`, `target` | A SAPControl start or stop that changes the process states step by step. |

The operations use most of these actions: see [Operations](operations.md).

`barbecue act <name> --param k=v --catalog <file or folder>` runs an action from a catalog of
your own, in the format of this library: a name, then a list of patches whose strings read
`{{ params.<name> }}`. See [Name the states](web-e2e.md#name-the-states-the-action-catalog).

## Host identities

Nothing in a scenario is random, so two runs give the same answers. The identities that web
uses to tell hosts apart derive from a salt. The salt is the scenario name by default:

- `machine_id = hex(sha256("barbecue:" + salt + ":" + host))[0..32]`. The agent ID is the
  UUIDv5 of the machine ID, as the agent computes it.
- The corosync authkey of a cluster is `sha256("barbecue-authkey:" + salt + ":" + cluster)`.
  The agent reports its MD5 as the cluster ID.
- The HANA landscape ID is `hex(sha256("barbecue-landscape:" + salt + ":" + sid))[0..32]`.
  The agent reports its MD5 as the database ID.

`barbecue test` resets the controller with the salt of each spec, so each spec gets its own
hosts, cluster and database in web. This reset to the salt `increment-a-failover` gave new
agent IDs:

```text
$ barbecue status --project docs
Scenario hana-scale-up (salt increment-a-failover), generation 4, unmatched calls 2
Trento: the stack has no Trento server
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.13.11    983ce62e-7e5a-5b7e-8007-a1ac6b0e620a  unknown      -
node02     172.31.13.12    ab1a11c4-dcce-5701-a365-c06e10071cd2  unknown      -
```

With the salt `hana-scale-up`, node01 is `a4514521-1676-55fc-85d0-27aaf69c3b91`.

A scenario can pin a value instead: `machine_id` or `agent.force_id` on a host, `authkey_hex`
on a cluster. The imported scenarios pin the agent IDs of their fixtures, so web shows the same
host IDs as photofinish.

The imported scenarios pin every identity: `agent.force_id` and `machine_id` of each host,
`authkey_hex` of each cluster and `landscape_id` of each HANA system. Web then shows the same host
IDs as photofinish did. `barbecue up`, `barbecue photofinish` and collector specs keep them.

A spec on a Trento server gets identities from its own salt instead, so that two specs never
share a host, a cluster or a database in web. A spec that wants the pinned identities says so
with the top-level key `identities: fixed` (see [Specs](specs.md#the-keys-of-a-spec)).
The reset of the controller takes the same choice: `POST /v1/reset` has the field
`identities`, `fixed` (the default) or `salted`. A hand-made scenario pins nothing, so both
choices give it the identities of its salt.

`barbecue ids <scenario>` prints the IDs that web shows for a scenario (see
[Command line](cli.md#ids)).

## Imported scenarios

`barbecue import` turns a photofinish fixture folder of web into a scenario folder. The folder
holds one file for each agent and discovery type, named `<agent_id>_<discovery_type>.json`:

```text
$ barbecue import crates/barbecue/tests/fixtures/photofinish/sap-system-java --out /tmp/t10b/import-java
barbecue: imported crates/barbecue/tests/fixtures/photofinish/sap-system-java into /tmp/t10b/import-java
$ ls /tmp/t10b/import-java
actions.yaml
ids.yaml
scenario.yaml
tui.yaml
```

The result is the same as `scenarios/photofinish/sap-system-java/scenario.yaml`. The header of
each imported `scenario.yaml` lists two kinds of values, each with its reason:

- The values that the import cannot invert, for example an ID that is a hash.
- The values that agent 3.2.0 cannot send again.

Import a scenario again instead of editing it by hand.

`scripts/import_photofinish.py --web <web checkout>` imports all fixture folders of web 3.2.0.
It copies the fixtures to `crates/barbecue/tests/fixtures/photofinish/` and writes the base
folders to `scenarios/photofinish/`.

`barbecue roundtrip` proves an import: it compares what the real agents send with the
fixtures. See [Command line](cli.md#roundtrip).

The import also writes `ids.yaml`: the IDs of the fixtures and the IDs that web shows for the fake
hosts, and the payload differences that the round-trip expects. A web test that holds the fixture
IDs moves to barbecue with the `replace` map of `ids.yaml`. See [Web end-to-end tests on
barbecue](web-e2e.md#differences-from-photofinish).

`barbecue import --photofinish` imports all the entries of web 3.2.0. It writes these files:

- `scenarios/photofinish/photofinish.yaml`: the catalog with every photofinish entry (82 of them)
  as a named action, with the payload regions that it changes. `barbecue photofinish` reads it.
- `scenarios/photofinish/demo/`: one fleet with all 49 hosts of the eight folders that web loads
  on top of each other. Its `scenario.yaml` is a list of `include:` folders, so it holds no
  copy of the hosts. Every host starts paused.
- `ids.yaml` in each landscape.
- The specs in `specs/photofinish/`.

### Fleets: `include:`

A scenario can build its fleet from other scenarios. `scenario.yaml` then lists sibling folders in
`include:`:

```yaml
name: demo
include:
  - scenario: healthy-27-node-SAP-cluster
    paused: true
  - scenario: hana-scale-out
    paused: true
```

Each included folder loads as it does alone. Its hosts and clusters join the fleet, in list order.
A paused include (the default) starts its hosts with a stopped agent, so web does not see them
until an action starts the agents. `paused: false` starts them. The rules for the IP shift, the
salt and the refused duplicates are in [Describe the fleet](web-e2e.md#describe-the-fleet-include).

## Check an answer without a stack

`barbecue render` prints what a host answers. It needs no Docker. Apply an action first with
`--action`:

```text
$ barbecue render --scenario scenarios/hana-scale-up --host node01 --command "corosync-cmapctl -b" | grep 'totem.token ('
runtime.config.totem.token (u32) = 5000
totem.token (u32) = 5000
$ barbecue render --scenario scenarios/hana-scale-up --host node01 --action corosync-token-drift --command "corosync-cmapctl -b" | grep 'totem.token ('
runtime.config.totem.token (u32) = 30000
totem.token (u32) = 30000
```

A command that no rule answers prints the message that the shim prints, and exits with code
127:

```text
$ barbecue render --scenario scenarios/hana-scale-up --host node01 --command "corosync-cmapctl -b totem.token"
barbecue: no rule for corosync-cmapctl -b totem.token
exit code 127
```

`--files` prints every file of the host, and `--soap GetProcessList --instance 00` prints a
SAPControl answer. For an imported scenario, add `--templates templates`.

## Reproduce a customer's output

To chase an agent bug, put the real output of a customer's command in an override file. The
controller then answers that command with the file, as it is:

```text
scenarios/<name>/overrides/<host>/<command>/<arguments>
```

`<command>` is the base name of the program. `<arguments>` are the arguments joined by `_`,
with each `/` replaced by `%`. This override answers `crmadmin -qS node01` on node01 of a copy
of `hana-scale-up`:

```text
$ find /tmp/t10b/scen/hana-scale-up/overrides -type f
/tmp/t10b/scen/hana-scale-up/overrides/node01/crmadmin/-qS_node01
$ barbecue render --scenario /tmp/t10b/scen/hana-scale-up --templates templates --host node01 --command "crmadmin -qS node01"
S_TRANSITION_ENGINE
$ barbecue render --scenario /tmp/t10b/scen/hana-scale-up --templates templates --host node02 --command "crmadmin -qS node01"
S_IDLE
```

An override is output only:

- It answers with exit code 0 and no stderr.
- It never applies an effect, so it does not change the model.
- The call log names the rule `override`.
- It answers commands only. Files and SOAP calls come from the rules.
