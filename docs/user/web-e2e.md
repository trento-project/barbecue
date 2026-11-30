<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Web end-to-end tests on barbecue

The end-to-end tests of web (Cypress, in `test/e2e/` of trento-project/web) drive a fleet of
fake hosts with the barbecue command line. Real agents send the payloads and the heartbeats.
A test changes the fleet with one command, and the command returns when web shows the change.
So the tests need no sleeps.

This page describes the commands and the files that such a test suite uses. The reasons for
the design are in [For developers: Web e2e tests on barbecue](../design/web-e2e-on-barbecue.md).

Photofinish is not part of this flow. It stays useful for something else: loading the scenario
dumps of customers. See [Load a customer's scenario dump](#load-a-customers-scenario-dump).

## The pieces

Web keeps three things in its own repository. A new test state needs no barbecue release.

- **A fleet**: a scenario folder whose `scenario.yaml` includes the base scenarios that the
  specs need. See [Describe the fleet](#describe-the-fleet-include).
- **An action catalog**: a YAML file or folder with one action for each intent of a test, with
  parameters. See [Name the states](#name-the-states-the-action-catalog).
- **Cypress commands** that call the barbecue command line. The design names them
  `cy.fleet.reset`, `cy.fleet.act`, `cy.fleet.set`, `cy.fleet.stopAgent` and
  `cy.fleet.startAgent`. Each one runs one command of this table and shows its message when
  the command fails.

| What a test needs | Command |
|---|---|
| Start from a clean fleet | `barbecue reset` |
| Put the fleet in a named state | `barbecue act <name> --param k=v --catalog <file or folder>` |
| Set one value that no action names | `barbecue set <path> <json>` |
| Stop the agent of a host | `barbecue agent stop <host> --wait` |
| Start the agent of a host | `barbecue agent start <host> --wait` |
| Read the IDs that web shows | `barbecue ids <scenario folder>` |

Every command that changes the fleet takes `--project <name>`. Every one waits until web shows
the change, at most 50 seconds by default. `--wait=<timeout>` changes the bound and `--no-wait`
turns the wait off. Web runs the CLI through `cy.task('barbecue', …)` with a timeout of the
wait plus 30 seconds. A task that calls barbecue must set a timeout above the bound.

## Start the fleet

Web runs from source on `localhost:4000`, and its RabbitMQ listens on a host port. The fleet
connects to that web in external mode: `--server-url`. The CLI of a released barbecue needs
no checkout. It pulls the images of its own version, and it carries its own template library.

```text
export BARBECUE_FACTS_SERVICE_URL='amqp://trento:<password>@localhost:5673'
barbecue up --project e2e --images ghcr.io/trento-project \
  --server-url http://localhost:4000 --admin-password-file <file> \
  --scenario test/e2e/barbecue/scenarios/fleet
```

`localhost` points into each container, so barbecue gives the fake hosts the name
`host.docker.internal` for it. [Connect to an existing Trento](connect-to-trento.md) explains
this and the other options. `--images` is in [the `up` flags](cli.md#up).

A stack serves one scenario. Web's suite starts one fleet for each web, because each web has
its own database.

## Describe the fleet: `include:`

A fleet scenario lists base scenarios in `include:`. Each base is a sibling folder with its
own `scenario.yaml`. A base is paused unless it says `paused: false`: its hosts exist in the
fleet, but their agents do not run, so web does not see them. An action starts them.

```yaml
name: web-fleet
include:
  - scenario: sap-system-java
    paused: false
  - scenario: hana-scale-up-cost-opt
```

The hosts and the clusters of each base join the fleet in list order. This is the fleet of
that file, with the web IDs that `barbecue ids` prints (a run with the scenarios
`sap-system-java` and `hana-scale-up-cost-opt` of this repository):

```text
$ barbecue ids /tmp/bbq-docs/scen/web-fleet --templates templates
hosts:
  vmhdbcost01: fa7a5602-232b-5389-96a6-f5f5de6ff9a2
  vmhdbcost02: 2372b24f-3d7a-5d01-9b1a-a2c4c95c53d4
  vmnwjava01: a18a203d-4f2f-4d21-b9a5-e300a9c5eeee
clusters:
  hana_cost_opt: 49aa601b-f4b8-5d1f-a10b-1c9ec375d36d
databases:
  HDC: 80c578ae-b8db-5752-86a9-beb1041366a1
  QAS: 6c72cede-4721-511d-8b28-cf5526dad6e6
sap_systems: {}
```

The rules of `include:`:

- Each base loads as it does alone: its baselines, its checks, its identities.
- The IP addresses of an included base move up by the number of hosts before it in the fleet.
  The imported bases all number their hosts from `172.31.0.11`, so the shift keeps the
  addresses apart. Here `vmnwjava01` keeps its address, and the two hosts of the second base
  start one address later.
- A host name, a cluster name or an IP address that two bases hold is an error that names both
  bases. So is a base that is listed twice, and a base that includes another one.
- A base takes its own name as the salt for the identities that it does not pin. When the
  fleet loads with another salt, for example the salt of a spec, the base takes
  `<salt>/<name>`.
- The actions, the rules and the templates of an included folder stay out of the fleet. Put the
  actions in the catalog.

A fleet that lists the same host twice stops before it starts:

```text
$ barbecue ids /tmp/bbq-docs/scen/clash --templates templates
Error: host "vmhdbcost02" is in both scenarios "hana-scale-up-cost-opt" and "hana-scale-up-cost-opt-copy": a fleet has one host per name
```

Make the first version of a base with `barbecue import <fixtures> --out <folder>`. After that,
the base belongs to your repository, and you edit it by hand.

## Name the states: the action catalog

A catalog holds actions in the format of the library of barbecue (`templates/actions/library/`):
the name of the action, then a list of patches. A string of a patch is a template. It reads the
parameters as `{{ params.<name> }}`.

```yaml
# Start the agents of a host that its fleet holds paused.
join-host:
  - set: { path: "hosts[name={{ params.host }}].agent.running", value: true }

tune-host:
  - set: { path: "hosts[name={{ params.host }}].saptune.solution", value: "{{ params.solution }}" }
```

Write one action for each intent, not one for each state. A `tune-host` action with a
`solution` parameter replaces a file for each solution.

`--catalog` takes one file, or a folder. A folder gives every `*.yaml` file directly in it, in
file name order. It does not read files in a sub-folder, it skips dotfiles, and it ignores
`.yml` files: an action in a `hosts.yml` gives "no action named …". Each parameter is required,
and an unknown parameter is an error.

```text
$ barbecue act tune-host --project docs --param host=node01 --param solution=HANA --catalog /tmp/bbq-docs/catalog
Applied tune-host to hana-scale-up: generation 2.
```

How `--param` reads a value:

| Value | Becomes |
|---|---|
| `true`, `false` | A boolean. |
| An integer without a leading zero, for example `3` or `-3` | A number. |
| Anything else, for example `00`, `+3`, `1.5`, `True` | Text. |

So `instance=00` stays the text `"00"`. A name goes up to the first `=`, so `query=a=b` gives
the text `a=b`.

To keep a value that looks like a number as text, for example the instance number `10`, write
`"{{ params.x | string }}"` in the template, with the quotes. The value then renders as `"10"`.

The action runs as one patch. All its changes apply, or none applies. barbecue expands the
action on your machine, against the live model, and sends the patches to the controller.
`--json` prints `action`, `scenario`, `generation`, `pending` and `waited_s`:

```text
$ barbecue act tune-host --project docs --param host=node01 --param solution=HANA --catalog /tmp/bbq-docs/catalog --json
{
  "action": "tune-host",
  "generation": 4,
  "pending": 0,
  "scenario": "hana-scale-up",
  "waited_s": null
}
```

`waited_s` is `null` here because the run used `--no-wait`. `pending` counts the deferred
effects of the whole stack, not only those of this action.

Some requests are refused before any change. Each exits with code 1:

```text
$ barbecue act tune-host --project docs --param host=node01 --catalog /tmp/bbq-docs/catalog
barbecue: library action "tune-host" needs the parameter solution
$ barbecue act no-such --project docs --param a=1 --catalog /tmp/bbq-docs/catalog
barbecue: no action named "no-such" in the catalog /tmp/bbq-docs/catalog or the built-in library (with --param or --catalog, the scenario's actions.yaml is not read)
$ barbecue act saptune-solution --project docs --param host=node01 --param solution=HANA --catalog /tmp/bbq-docs/catalog2
barbecue: library action "saptune-solution" is in both /tmp/bbq-docs/catalog2/actions.yaml and <checkout>/templates/actions/library/saptune.yaml
```

The last message says that a name must be new: two files of the catalog, or the catalog and
the library, may not both define it. An action with deferred patches (`after`) cannot come
from a catalog.

Without `--param` and `--catalog`, `barbecue act` applies an action of the `actions.yaml` of
the scenario, as before.

## Reset the fleet

`barbecue reset` puts the fleet back to its scenario as it loads, then waits until web shows
it. A spec calls it first.

```text
$ barbecue reset --project fleet web-fleet --no-wait
barbecue: not waiting: web may still list paused hosts
Reset fleet to web-fleet: generation 3.
```

What a reset does:

- It reloads the scenario of the stack with the identities that `barbecue up` gave. The
  argument is the stack's own scenario, by its folder or its name. Any other scenario is
  refused, because its hosts would get new IDs and web would keep the old ones next to them:

  ```text
  $ barbecue reset --project fleet nothing --no-wait
  barbecue: reset only returns a stack to its own scenario (web-fleet); start another stack for nothing
  ```

- Every stopped agent runs again, and the hosts of a paused include are paused again.
- It restarts only the agents whose launch values change. Each host has its own identity
  generation. A host gets a new one when its agent ID or its launch settings (the forced ID,
  `HOST_PROC`, the Prometheus flags) differ from its last launch. The other agents run on,
  and they report the reset in their next discovery. A reset to the same scenario with the same
  identities restarts no agent.
- It removes the paused hosts that web still lists. Web must mark each one critical first, so
  the reset waits for that and then deregisters the host.
- It waits until web lists every running host with a passing heartbeat. A host that a test
  removed from web comes back at the next discovery of its agent, and the reset waits for it.

The wait of `reset`, `act` and `agent --wait` covers the heartbeat of the agents and one
discovery period that web acknowledges. It does not prove that web finished projecting SAP
systems, databases or clusters. A test that needs those checks them in the UI or the API.

All of this happens within one bound: `--wait=<timeout>`, 50 seconds by default. `--no-wait`
only reloads the model, and web may still list paused hosts. With `--json`, the result is
`scenario`, `generation`, `removed` (the names of the hosts that the reset removed from web)
and `waited_s`:

```text
$ barbecue reset --project fleet --no-wait --json
barbecue: not waiting: web may still list paused hosts
{
  "generation": 4,
  "removed": [],
  "scenario": "web-fleet",
  "waited_s": null
}
```

The reset refuses a scenario that gained a host after `barbecue up`, because that host has no
container.

## Set one value

`barbecue set` changes one value of the model. Use it for a state that no action names.

```text
$ barbecue set --project docs 'hosts[name=node01].saptune.solution' '"NETWEAVER"' --no-wait
Set hosts[name=node01].saptune.solution in hana-scale-up: generation 5.
```

The value is JSON. Text needs quotes, so `'"HANA"'` is text, and `3`, `false`, `null` and
`'{"tuning": "not-tuned"}'` are other types. The value is not a template: `'"{{ 1+1 }}"'` sets
the text `{{ 1+1 }}`. The path grammar is in [Scenarios and actions](scenarios.md#address-a-value-with-a-path).

A value that is not JSON, and a path that selects nothing, exit with code 1 and change
nothing:

```text
$ barbecue set --project docs 'hosts[name=node01].saptune.solution' NETWEAVER --no-wait
barbecue: the value "NETWEAVER" is not JSON (expected value at line 1 column 1): text needs quotes, for example '"HANA"'
$ barbecue set --project docs 'hosts[name=node09].saptune.solution' '"X"' --no-wait
barbecue: POST /v1/patches: 400 Bad Request: "path \"hosts[name=node09].saptune.solution\": segment \"hosts[name=node09]\": no item with name=\"node09\""
```

## Stop and start agents

A stopped agent sends neither heartbeats nor discovery payloads. Web marks the host critical
after its heartbeat timeout. The commands take host names or agent IDs, or `--all`:

```text
$ barbecue agent stop --project docs node01 --no-wait
Stopped the agents of node01: generation 10.
$ barbecue agent start --project docs --all --no-wait --json
{
  "generation": 11,
  "started": [
    "node01",
    "node02"
  ],
  "waited_s": null
}
```

Without `--no-wait`, the commands wait:

- `agent stop` waits until the hosts applied the change, then until web lists none of them
  with a passing heartbeat. Web refuses to deregister a host whose heartbeat is recent, so a
  test that deregisters the host can go on after the stop.
- `agent start` waits until the hosts applied the change, then until web lists each of them
  with a passing heartbeat.
- Without a Trento server, both wait for the hosts only.

In the live run of the import lane, a stopped agent showed as critical in web after 10 seconds,
and a started agent showed as passing after 4 seconds. An unknown host name exits with code 1
and changes nothing:

```text
$ barbecue agent stop --project docs node09 --no-wait
barbecue: no host or agent ID node09 in the stack (hosts: node01, node02)
```

`reset` starts every stopped agent again.

## Read the IDs

Host IDs are the agent IDs. Cluster, database and SAP system IDs follow from the model.
`barbecue ids <scenario folder>` prints the IDs that web shows, by the names that a test author
knows. It needs no stack. `--json` prints JSON instead of YAML, and `--templates` names the
template library, as for `up`.

```text
$ barbecue ids scenarios/hana-scale-up
hosts:
  node01: a4514521-1676-55fc-85d0-27aaf69c3b91
  node02: 48551a7b-a68b-5e96-a07d-ad3ef3255351
clusters:
  hana_cluster: 17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f
databases:
  PRD: c520b022-7d2b-5ecd-bb14-6afbec4d091c
sap_systems: {}
```

The command refuses a scenario in which two definitions of one name get different IDs. The
message names the map, the key and both IDs.

Use the output when you write the expected IDs of a test, and when you edit the identity
values of a base.

## Exit codes

The commands `act`, `set`, `reset` and `agent` use the same codes:

| Code | Meaning |
|---|---|
| 0 | Web shows the change. |
| 1 | The command refused before any change: an unknown action or host, a missing or unknown parameter, a catalog error, patches that do not apply, a value that is not JSON, no stack. |
| 2 | An infrastructure error, or the bound ended before web showed the change. The message names the hosts that did not show it. |

The commands that wait end soon after their bound (five seconds of grace), also when web or
the controller stops answering. `reset`, `act` with the same parameters, `agent stop` and
`agent start` can run twice with the same result.

```text
$ barbecue act failover --project docs --wait=4s
barbecue: act failover: after 4s, node01, node02 did not apply generation 12 of the controller
```

This run had no agents that could apply the change, so the wait ended at its bound.

## Load a customer's scenario dump

Photofinish posts saved discovery payloads to web. Support still uses payload dumps of
customers. barbecue loads such a dump with real agents:

1. Turn the dump into a scenario. The folder holds one file for each agent and discovery type,
   named `<agent_id>_<discovery_type>.json`:

   ```text
   barbecue import <dump folder> --out <scenario folder>
   ```

   See [Imported scenarios](scenarios.md#imported-scenarios).

2. Start a stack on that scenario with `barbecue up --with-server --scenario <scenario folder>
   --templates templates`, or against your own Trento (see
   [Connect to an existing Trento](connect-to-trento.md)).

3. Compare what the agents send with the dump: `barbecue roundtrip` on a collector stack. See
   [Command line](cli.md#roundtrip).

`barbecue photofinish <entry>` also puts a stack in the state of one entry of `.photofinish.toml`
of web 3.2.0. It accepts the command line of photofinish, so a script that calls photofinish
can call barbecue instead. See [Command line](cli.md#photofinish).

### Differences from photofinish

| Difference | Why |
|---|---|
| `agent_version` is `3.2.0`. | The fixtures of web say `2.1.0`. Change the expected value. |
| Each host has one more IP address. | The container address in the stack network. |
| Cluster, database and SAP system IDs differ from the fixtures. | The agent derives them from data that the fixtures do not carry. `ids.yaml` in each landscape folder maps them, and `barbecue ids` prints them. |
| Entries arrive later. | The agents send at their next discovery. Use the wait. |
| `sap-systems-overview-DAA` is refused. | No landscape holds its host. A fake host also sends a host payload, which photofinish never sends. |
| `cluster-sbd-unhealthy` is refused. | The unhealthy device of the fixture is not in `SBD_DEVICE`, and agent 3.2.0 reports only those devices. |
| `sapsystem-NWD-restore` runs without two files. | Web 3.2.0 lacks two of its files. |

barbecue refuses an entry that it cannot reproduce, before it changes the stack. The message
holds the reason:

```text
$ barbecue photofinish --project pf sap-systems-overview-DAA --no-wait
Error: entry sap-systems-overview-DAA is not reproduced, it has no action: no landscape holds a host of agent 2ace860d-38e9-55f4-b051-faf4336e71d6: a fake host needs the host payload of its agent, and the real agent would send it, so web would show a host that photofinish never registers
```

`ids.yaml` has this shape:

```yaml
scenario: hana-scale-up-angi
replace:
  3daab481-1f21-5e32-84bc-0014bda8efdf: 9b36ce52-1659-5bfe-9e20-d3500d7755b4
  69851bfe-5364-5ea8-93e1-cbe14268ccaf: 1f3619a4-25db-5450-869d-b6e2f1b2ab33
```

`replace` maps each ID of the photofinish fixtures to the ID that web shows for the fake hosts.
Apply it as a search and replace to a test suite that holds the fixture IDs. The other keys
list each host, cluster, database and SAP system with its IDs in the payload and in web, and
the differences that a round-trip expects.

These IDs hold for `barbecue up`, `barbecue photofinish` and collector specs. A server spec of
`barbecue test` gets salted identities, unless it says `identities: fixed`.
