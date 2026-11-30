<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Design: fake Trento agents with barbecue

The user documentation of the current behavior is in [docs/user/](../user/README.md), and the developer documentation in [docs/dev/](../dev/README.md).

Status: approved approach (B) on 2026-11-27. This document is the reference for the `fake-agents` branch.

## 1. Purpose

Run real Trento agents on fake SAP hosts. A Trento Server then sees hosts, clusters, SAP systems, check results and operation results that we choose and change on purpose.

The tool serves four jobs:

1. Find agent bugs. The real `trento-agent` binary runs. Only the operating system around it is fake.
2. Drive web and wanda in demos with believable data that changes live.
3. Support UI work with many states that are quick to produce.
4. Run end-to-end tests, locally and in CI, in a deterministic way.

The end goal is automation: a test describes a situation, an event and the expected result, in the form "given, when, then", and the tool checks the result.

## 2. Goals and non-goals

Goals:

- One generic fake-host image plays any host. Its role comes from the scenario, not from files baked into the image.
- A scenario describes a whole SAP environment once. All hosts render their answers from that one model, so they agree with each other.
- Live changes: a named action (for example "failover") patches the model. The agents report the new state at their next discovery.
- Checks: fact gathering returns outputs rendered from the model, so a change in the model changes the check result.
- Operations: commands that the agent runs for an operation change the model, so the next discovery and the next fact gathering see the effect.
- A CLI for people (readable output, a terminal UI) and for CI (JSON output, JUnit reports, exit codes, no prompts).
- Given/When/Then test specs with assertions on the Trento API and on the calls that the agents made.

Non-goals:

- Load testing with hundreds of hosts.
- Agents on architectures that Trento rejects (`aarch64`). The fake-host image is `linux/amd64`.
- A replacement for photofinish in the web repository. That can come later, on top of this tool.

## 3. Approaches considered

| Approach | Summary | Verdict |
|---|---|---|
| A. Shared folder | Every fake host reads one mounted scenario folder and renders its own answers. | Good for discovery and checks. Operations need writes from many containers to one folder. |
| B. Central controller | One controller owns the scenario and the live state, renders every answer, and applies writes in order. Fake hosts forward each call to it. | Chosen. It covers discovery, checks and operations, and it keeps the logic in one testable process. |
| C. Static shims | barbecue today: shell shims and fixed outputs per host. | Too static. No operations, no consistent live changes. |

Language: Rust (decision by the maintainer). Home: a branch of `trento-project/barbecue`.

## 4. Architecture

```text
 barbecue CLI  (people and CI: up, down, status, act, test, tui)
     │  HTTP
     ▼
 barbecue controller
     ├── loads the scenario folder: model, templates, overrides, actions
     ├── owns the live state (model plus applied patches)
     ├── renders every answer from templates and the current state
     ├── applies operation effects (writes) one at a time
     └── records every call (the call log, for assertions and the TUI)
     ▲  HTTP (one request per faked call)
     │
 ┌───┴────────────── fake host container (one per host, same image) ───────────┐
 │ trento-agent (official RPM, or another source)                              │
 │ fakehost: - shims on PATH (crm_mon, cibadmin, SUSEConnect, saptune, ...)    │
 │             forward argv and stdin, print stdout and stderr, exit with code │
 │           - files rendered by the controller, written to their real paths   │
 │           - SAPControl SOAP on /tmp/.sapstream5<NN>13, forwarded            │
 │           - agent.yaml written from the controller's agent settings         │
 └─────────────────────────────────────────────────────────────────────────────┘
          │ HTTP collect, heartbeats            │ AMQP facts and operations
          ▼                                     ▼
                         Trento Server (web, wanda, PostgreSQL, RabbitMQ)
```

### 4.1 Components

- `barbecue` (one Rust binary, several subcommands):
  - `barbecue controller`: the HTTP server that owns the state.
  - `barbecue up` and `barbecue down`: start and stop a stack with docker compose.
  - `barbecue status`, `barbecue act`, `barbecue calls`: inspect and change a running scenario.
  - `barbecue test`: run Given/When/Then specs and write reports.
  - `barbecue tui`: a terminal UI to watch and drive a scenario.
- `fakehost` (a small Rust binary inside the fake-host image): one binary that acts as every shim, as the SOAP socket server and as the file syncer. As a shim, it reads the name it was started with.
- Images:
  - `fakehost` image: `registry.suse.com/bci/bci-base:16.0` for `linux/amd64`, the agent, and the `fakehost` binary.
  - `controller` image: the `barbecue` binary.
- A compose file that can also start a Trento Server (SUSE registry images 3.2.0), so a test stack runs anywhere Docker runs.

### 4.2 Why a controller

The hard part of operations is the effect, not the command. A cluster maintenance change must change the answers of every node. A SAP system start must change process states step by step, on several hosts, while the agent polls. One process that owns the state does this without locks between containers.

## 5. Scenarios

### 5.1 Where they live

- Scenarios shipped with barbecue live in `scenarios/` in this repository.
- The CLI accepts any folder (`--scenario <path>`). Other repositories (web, agent, checks) can keep their own scenarios next to their tests and use the barbecue images.
- A separate scenarios repository is not needed now. If many repositories start to share the same scenarios, they can move without a format change.

### 5.2 Folder layout

```text
scenarios/hana-scale-up/
  scenario.yaml        # the model: hosts, cluster, HANA, provider, saptune, ...
  actions.yaml         # named patches, for example failover or corosync-token-drift
  overrides/           # optional raw outputs that win over templates
    node01/crm_mon/--inactive_-X.xml
```

The shared template library lives in `templates/` at the repository root. A scenario can add or replace templates in its own `templates/` folder.

### 5.3 The model

The model is YAML. It holds facts, not file contents. Example (shortened):

```yaml
name: hana-scale-up
hosts:
  - name: node01
    machine_id: "11111111111111111111111111111111"
    ip: 10.10.0.11
  - name: node02
    machine_id: "22222222222222222222222222222222"
    ip: 10.10.0.12
cluster:
  name: hana_cluster
  nodes: [node01, node02]
  dc: node01
  maintenance: false
  corosync: { token: 30000, consensus: 36000 }
  sbd: { devices: [/dev/vdb], watchdog_timeout: 5, msgwait_timeout: 10 }
hana:
  sid: PRD
  instance: "00"
  primary: node01
  secondary: node02
  sr_mode: sync
  sr_status: SOK
saptune: { version: "3.1.2", solution: HANA, compliant: true }
provider: kvm
```

- Machine IDs are fixed, so agent IDs are fixed, so tests can name hosts by ID.
- Nothing in the model is random. Two runs of the same scenario give the same answers.

### 5.4 Actions

An action is a named list of patches on the model. Example:

```yaml
failover:
  - set: { path: hana.primary, value: node02 }
  - set: { path: hana.secondary, value: node01 }
  - set: { path: cluster.dc, value: node02 }
corosync-token-drift:
  - set: { path: cluster.corosync.token, value: 5000 }
```

`barbecue act <name>` applies an action. A test step can apply one too.

### 5.5 Templates and overrides

- A template renders one answer: a command output, a file, or a SOAP reply. The engine is `minijinja`. The template sees the whole model and the current host.
- A command is matched by its name and its arguments. The match rules live in `templates/commands.yaml`. They map an argument pattern to a template, an exit code and an optional effect.
- An override file (`overrides/<host>/<command>/<args>`) wins over the template. To chase an agent bug, put the customer's real output there.

### 5.6 Effects (operations)

A command rule can carry an effect: a patch that the controller applies at each run of that command. Example: `crm maintenance on` sets `cluster.maintenance: true`. The next `crm_mon` and `cibadmin` answers show it on every node.

Changes that take time use counters, not clocks. Example: after `StartSystem`, `GetProcessList` answers "yellow" for the next two calls, then "green". The result does not depend on timing, so tests stay deterministic.

## 6. The fake surface

| Increment | Surface | Status target |
|---|---|---|
| A. Discovery, heartbeats, live changes | Cluster, SAP, subscription, saptune and provider tools, SAPControl SOAP, files. | First. |
| B. Checks | Gatherer outputs for the chosen checks. | Second. |
| C. Operations | Effects for `crm` and `saptune`. | Third. |
| Later | systemd over D-Bus, cloud metadata, SAP start and stop. | Open. |

Increment A covers:

- Cluster: `crm_mon`, `cibadmin`, `crmadmin`, `corosync-cmapctl`, `sbd`.
- Host: `SUSEConnect`, `saptune`, `dmidecode`, `systemd-detect-virt`.
- SAP: `sappfpar`, `hdbnsutil`, the HANA python scripts, SAPControl SOAP.
- Files under `/etc` and `/usr/sap`.

When the agent runs a command that has no rule, the controller records it as "unmatched" and the shim exits with 127. The list of unmatched calls is the to-do list for new rules.

## 7. Given/When/Then test specs

A spec is a YAML file. Example:

```yaml
name: Corosync token drift turns the check critical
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
  - agent_called: { host: node01, command: corosync-cmapctl, args_contain: ["-b"] }
  - no_unmatched_calls: true
```

The action `corosync-token-drift` sets the corosync token to 30000, the value for Azure and AWS.
Check 156F64 expects 5000 on kvm. `select_checks` chooses the checks, and `start_checks` takes
only the cluster. The full spec is `specs/increment-b/drift.yaml`, and
[docs/user/specs.md](../user/specs.md) describes every step.

Rules:

- Every assertion polls until it passes or its time runs out (`within`). There are no fixed sleeps.
- `given` steps run first and must pass. A failing `given` marks the spec as broken, not as failed.
- `start_checks` first waits until web lists every node of the cluster in the model as a member of
  the cluster. A checks execution runs on the members of the moment it starts, so a node that
  joins later would not gather for it. A node that never joins marks the spec as broken.
- `request_operation` on a cluster, or on a host of a cluster, first waits until web lists the
  nodes (or that host) as members of the cluster: web answers 404 until then. A 404 within the
  bound is tried again.
- `request_operation` and `operation` name a target: `{ cluster }`, `{ host }`, `{ cluster, host }`, `{ sap_system }`, `{ sap_system, host, instance_number }` or `{ database }`. A SAP system or a database is the one with that SID that has an instance on the hosts of the spec. `sap_system: { sid, ... }` checks the fields of that system in web, as `database` does.
- `agent_called` looks for a command (`command`, `args_contain`) or a SAPControl SOAP operation (`soap`, and `instance` for one instance number).
- Reports: readable text on a terminal, JSON with `--json`, JUnit XML with `--junit <file>`. Exit code 0 means that every spec passed.

## 8. The CLI for people and for CI

- People: colored, short output. `barbecue tui` shows hosts, state, the call log and the actions, and applies an action with one key.
- CI: `--json` on every command, no prompts, no color without a terminal, JUnit reports, exit codes.

## 9. The agent

The fake-host image installs the agent from one of these sources:

- `rpm` (default): the released RPM from OBS `devel:sap:trento`, repository `SLES16.0`, `x86_64`.
- `git`: build a branch, tag or commit from `trento-project/agent`. Use it to test a fix.
- `file`: copy a local binary into the image.

The agent starts with `trento-agent start` and a generated `/etc/trento/agent.yaml`. There is no systemd in the container.

The agent.yaml sets every discovery period, because the model can change at any time and web must see a change within one short period. Agent 3.2.0 runs the cluster, SAP system, cloud and host discoveries every 10 s, and the subscription and saptune discoveries every 900 s. The fake agents run saptune every 10 s too, and subscription every 20 s, the shortest period the agent accepts for it (`barbecue_core::agent::DISCOVERY_PERIODS`).

## 10. Security

- Scenarios hold no secrets. The API key and the RabbitMQ URL reach the controller at run time, and the fake hosts fetch them from it.
- The controller listens on the compose network and on `127.0.0.1`. It has no authentication, so it must not be exposed.
- The fake-host image runs only the agent and `fakehost`.

## 11. Decisions after the builder check

These calls were made by the implementer while the maintainer was away. Each one can change later.

1. Server ownership: `barbecue test` uses one Trento Server per run. Each spec gets its own host identities: the machine IDs and the corosync authkey derive from the spec name and the host name, unless the scenario pins them. Specs therefore never share hosts, and the runner scopes every assertion to the hosts of its spec. The same rule lets specs run against any existing server (`--server-url`).
2. Networking: each stack has its own subnet, and every fake host gets a static IP from the model. Web links an application instance to its database by IP, and the agent reports the real interface IPs, so the IPs must be fixed. Two stacks on one Docker host need two subnets.
3. Done for increment A: the scenario `hana-scale-up` shows two hosts, one cluster and the HANA database with system replication, with heartbeats, and the action `failover` shows in web. A SAP system with ASCS/ERS and application servers comes next. Without an application instance linked to a database, web shows no SAP system.
4. Done for increment B: a small set of checks that read rendered files or faked commands runs to the end on the cluster. One spec shows a drift that changes a result. Checks that need D-Bus (`systemd@v2`) and the gatherers `passwd`, `groups`, `hosts` and `dir_scan` come later.
5. Versions: everything is pinned to the 3.2 release (agent 3.2.0, server 3.2.0, `trento-checks` 1.4.0). The rule format leaves room for a version key.
6. The old images `hana_node01` and `hana_node02` stay as they are. Removing them is a maintainer decision.

Facts from the agent source (v3.2.0) that shape the build:

- The agent calls absolute paths: `/usr/sbin/{crm_mon,cibadmin,crmadmin,crm,sbd,dmidecode}` and `/usr/bin/systemd-detect-virt`. The shims sit at those paths.
- It runs `sappfpar`, `hdbnsutil` and the HANA python scripts as `/usr/bin/su -lc "<command>" <sid>adm`. The shim for `su` unwraps the command and forwards it.
- It runs `rpm -q`, `zypper versioncmp`, `SUSEConnect` and `saptune` by name.
- The cluster ID is the MD5 of `/etc/corosync/authkey`, so the authkey comes from the model.
- It resolves `SAPDBHOST` through DNS, so the containers get host entries for every host of the model.
- Without D-Bus, host discovery reports `pacemaker.service` as `unknown` and carries on.
- File reads never reach the controller, so assertions on calls cover commands and SOAP only.
- The wanda image ships no checks. The stack mounts the catalog from the `trento-checks` image.

## 12. Left to the implementation

- The exact list of command rules and templates, driven by the unmatched-call log and the agent source at v3.2.0.
- The Trento API calls that the test runner uses, taken from the web and wanda routers at their release tags.
- The YAML crate: `serde_yaml` is unmaintained, so the plan picks a maintained one.
