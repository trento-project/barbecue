<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Photofinish and Cypress

The end-to-end tests of web (Cypress, in `test/e2e/` of trento-project/web) load their data
with photofinish. Photofinish posts saved discovery payloads to web. barbecue can take its
place: real agents on fake hosts send the same payloads, and the tests see real heartbeats.

TODO: this page describes import phase 2c, which is not merged yet. It comes from the lane
report `task-I2c-report.md` and the research `research-cypress-photofinish.md`. Run every
command again after the merge, paste the real output, and remove the TODO lines.

## How web calls photofinish

Web 3.2.0 calls photofinish from one function, `loadScenario` in
`test/e2e/cypress/pageObject/base_po.js`. It runs this command through the Cypress task
`exec`, with a timeout of 60 seconds:

```text
cd ${project_root} && ${photofinish_binary} run --url "${baseUrl}/api/v1/collect" ${scenario}
```

`project_root` is `../..`, the root of the web checkout. `photofinish_binary` is a Cypress
expose value. `scenario` is the name of an entry of `.photofinish.toml`, for example
`host-vmhdbprd01-saptune-not-compliant`.

Three things differ with barbecue:

- Most entries change one or two payloads of hosts that an earlier entry loaded. barbecue
  applies such an entry on top of the running stack and keeps the other hosts.
- Real agents send heartbeats. The tests that expect stale hosts must stop the agents.
- Web shows other cluster, database and SAP system IDs. Each scenario lists them in
  `ids.yaml`.

## Start the stack

The `demo` scenario has a container for all 49 hosts of the eight folders that web loads on top
of each other: healthy-27, scale-out, diskless SBD, multi-tenant, ANGI, Java, cost-opt and
multi-tier. Every host starts paused, so web sees no host until an entry starts it.

```text
barbecue up --with-server --scenario scenarios/photofinish/demo --templates templates
```

TODO: decide where the Cypress suite runs. One choice is the web of this stack
(`http://localhost:24000`). The other is the web of the web checkout, with
`barbecue up --server-url` (see [Connect to an existing Trento](connect-to-trento.md)).

## Load an entry: `barbecue photofinish`

```text
barbecue photofinish [--project <p>] [--wait[=<timeout>]] [--no-wait] [--json] <entry>
barbecue photofinish [--project <p>] run --url <ignored> <entry> [<ignored api key>]
```

The second form is the command line of photofinish. barbecue ignores `run`, the URL and the API
key: the fake agents send to the server of their stack.

The command does these steps:

1. It reads the catalog `scenarios/photofinish/photofinish.yaml`, beside the scenario folder
   of the stack. For each entry, the catalog names the scenarios that can run it, its named
   action and its regions. A region is a set of payloads, for example `<host>:<discovery type>`,
   `<host>:*` or `cluster:<name>`.
2. An unknown entry, an entry without an action, or an entry that the scenario of the stack
   cannot run is an error. The message names the scenario to start. Nothing changes.
3. A whole fleet on its own landscape resets the stack to the fixture identities. So does a
   stack whose hosts carry other identities, for example after salted specs.
4. Any other entry is applied on top of the stack. The regions of the entry get their base
   values back. Every other region keeps what earlier entries set, as with photofinish.
5. It applies the named action of the entry and starts the agents of its hosts.

Exit code 0 means success. Exit code 1 means an error, and then nothing changed.

### Wait until web shows the entry

Without a wait, the command returns as soon as the controller has the new model. The agents
send at their next discovery, 7 to 12 seconds later in the live run. Many web tests check web right
after `loadScenario`, so the command can wait:

- `--wait` waits at most 50 seconds, and `--wait=<timeout>` sets the bound.
- The command line of photofinish (`run ...`) waits by default. `--no-wait` turns it off.
- First, every host of the entry must write its new files. On a stack with a server, web
  must then list each host with a passing heartbeat, one discovery period later. On a
  collector stack, the controller must hold a new payload of each region. Paused hosts do not
  count.

TODO: paste a real `barbecue photofinish --wait` run.

## Point Cypress at barbecue

Cypress runs `cd ../..` before the binary, so it lands in the web checkout. barbecue must run
in its own checkout, because it reads `.barbecue/`, the catalog and `templates/` there. Give
Cypress a small wrapper script:

```sh
#!/bin/sh
# photofinish-barbecue: called by web's loadScenario as `<this> run --url <url> <entry>`.
cd /path/to/barbecue || exit 1
exec /path/to/barbecue/target/release/barbecue photofinish --project default "$@"
```

Then set the expose value, as web's CI does for photofinish:

```text
npx cypress run --expose photofinish_binary=/path/to/photofinish-barbecue
```

No spec file and no page object needs a change to load entries.

TODO: test the wrapper with web's suite and record the result.

## Stop and start agents: the heartbeat tasks

Photofinish sends no heartbeat, so web's suite fakes them with two Cypress tasks in
`test/e2e/cypress/plugins/index.js`. With real agents, the tasks must stop and start the agents
instead:

| Cypress task | barbecue command |
|---|---|
| `startAgentHeartbeat({agents})` | `barbecue agent start <agent ID>...` |
| `stopAgentsHeartbeat({agents})` | `barbecue agent stop <agent ID>...` |
| `stopAgentsHeartbeat({agents: []})` | `barbecue agent stop --all` |

A stopped agent sends neither heartbeats nor discovery payloads. Web marks the host as critical
after its heartbeat timeout. A deregistered host stays away until `barbecue agent start` or an
entry of that host. The command takes host names or agent IDs. An unknown name exits with code
1 and changes nothing.

In the live run, a stopped agent showed as critical in web after 10 seconds. A started agent
showed as passing after 4 seconds.

## Update the IDs: `ids.yaml`

Host IDs stay the same: each fake agent starts with the agent ID of its fixture. Cluster,
database and SAP system IDs differ, because the agent derives them from data that the fixtures
do not carry. `ids.yaml` in each landscape folder maps them.

```yaml
scenario: hana-scale-up-angi
replace:
  3daab481-1f21-5e32-84bc-0014bda8efdf: 9b36ce52-1659-5bfe-9e20-d3500d7755b4
  69851bfe-5364-5ea8-93e1-cbe14268ccaf: 1f3619a4-25db-5450-869d-b6e2f1b2ab33
```

`replace` maps each ID of the photofinish fixtures to the ID that web shows for the fake hosts.
Apply it as a search and replace to the Cypress fixtures (`test/e2e/cypress/fixtures/`) and to
the page objects that hold IDs. The other keys of `ids.yaml` list each host, cluster, database
and SAP system with its IDs in the payload and in web.

These IDs hold for `barbecue up`, `barbecue photofinish` and collector specs. A server spec of
`barbecue test` gets salted identities, unless it says `identities: fixed`.

## Known differences

| Difference | Why |
|---|---|
| `agent_version` is `3.2.0`. | The fixtures of web say `2.1.0`, for example in `fixtures/hosts-overview/available_hosts.js` and `fixtures/host-details/selected_host.js`. Change the expected value. |
| Each host has one more IP address. | The container address in the stack network. |
| Entries arrive later. | The agents send at their next discovery. Use the wait. |
| `sap-systems-overview-DAA` does not run. | No landscape holds its host, and a fake host also sends a host payload, which photofinish never sends. |
| `cluster-sbd-unhealthy` shows no change. | The unhealthy device of the fixture is not in `SBD_DEVICE`, and agent 3.2.0 reports only those devices. |
| `sapsystem-NWD-restore` runs without two files. | Web 3.2.0 lacks two of its files. |

TODO: the fix round of import phase 2c changes how `barbecue photofinish` treats the entries
that do not run. Update the last three rows after the merge.

## What is left in web

The research counted 21 spec files in web 3.2.0. With the heartbeat tasks rewired:

- 12 spec files need no change.
- 8 spec files need only the IDs of `ids.yaml`, and two of them the `agentVersion` value.
- `hana_scale_up_checks.cy.js` runs only against real clusters (`REAL_CLUSTER_TESTS`).

The job `test-regression` of web restores a PostgreSQL dump with photofinish IDs. barbecue does
not cover it.
