<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Command line

`barbecue` is one program with subcommands. Run it from the root of the barbecue checkout: the
stack commands keep their state in `.barbecue/<project>/` of the current folder.

```text
$ barbecue --help
Fake Trento agents on fake SAP hosts

Usage: barbecue <COMMAND>

Commands:
  controller  Run the controller: the HTTP service that owns the state of a scenario
  render      Print what a host answers to a command, a file read or a SOAP call
  up          Start a stack: the controller, the fake hosts and optionally a Trento Server
  down        Stop and remove a stack
  status      Show the hosts of a stack, as the controller and Trento see them
  act         Apply a named action of the scenario, for example `failover`
  calls       List the calls the agents made
  tui         Open the terminal UI: hosts, key state, actions and the call log
  test        Run Given/When/Then specs against the stack and a Trento Server
  coverage    Gather the facts of every check on every host and print the coverage matrix, or merge saved reports of several landscapes
  roundtrip   Compare the payloads the agents sent (collector mode) with a fixture folder
  import      Turn a photofinish fixture folder into a scenario folder
  trento      Query the Trento web API of the stack with its admin credentials
  help        Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version
```

`barbecue <command> --help` prints every flag of a command. This page gives the flags that you
use most, with an example.

## Conventions

- `--project <name>` selects the stack. The default is `default`. The environment variable
  `BARBECUE_PROJECT` sets it too. A project keeps its state in `.barbecue/<name>/`, and its
  compose project is `barbecue-<name>`.
- Progress goes to stderr, and the result goes to stdout.
- `--json` prints the result as one JSON document, for scripts and CI.
- Errors print `Error: ...` or `barbecue: ...` and exit with a code other than 0.

The examples on this page ran with the project `docs`, the port base 30000 and the subnet
`172.31.13.0/24`. Most ran on a real stack. A few ran against a controller without Docker, on
the same port, to show calls that a real agent never makes. Those examples say so.

## up

Starts a stack: the controller, one container for each host of the scenario, and a Trento
Server or a collector.

| Flag | Meaning |
|---|---|
| `--with-server` | Also run Trento Server 3.2.0: web, wanda, PostgreSQL, RabbitMQ and the checks catalog. |
| `--collector` | No Trento Server. The controller takes the payloads of the agents. RabbitMQ runs, because the agent needs it. |
| `--server-url <url>` | Use an existing Trento. Needs `--admin-password-file` and the AMQP URL. See [Connect to an existing Trento](connect-to-trento.md). |
| `--scenario <folder>` | The scenario folder. Default: `scenarios/hana-scale-up`. |
| `--templates <folder>` | The template library. Default: `templates/` beside `scenarios/`. Imported scenarios need `--templates templates`. |
| `--agent-source <source>` | Where the fake-host image gets the agent: `rpm` (default), `git:<ref>` or `file:<path>`. |
| `--port-base <n>` | Ports on 127.0.0.1: web at n, wanda at n+1, the controller at n+900. Default: 24000. |
| `--subnet <cidr>` | The network of the stack. Each host keeps the host part of its IP. Default: `172.31.0.0/24`. |
| `--build` | Build the images, also the ones that exist. |
| `--log-level <level>` | The log level of the agents. Default: `info`. |
| `--timeout <seconds>` | The bound of each wait. Default: 900. |

You must give one of `--with-server`, `--collector` or `--server-url`:

```text
$ barbecue up --project probe
Error: pass --with-server, --collector, or --server-url with --admin-password-file
```

A collector stack prints the hosts that sent a host payload. The images existed, so this took
19 seconds:

```text
$ barbecue up --project docs --port-base 30000 --subnet 172.31.13.0/24 --collector \
    --scenario scenarios/photofinish/sap-system-java --templates templates
barbecue: wrote /Volumes/workspace/barbecue-wt/docs/.barbecue/docs/compose.yaml
barbecue: starting the controller and RabbitMQ
barbecue: pushed the collector settings to the controller
barbecue: starting the fake hosts
barbecue: waiting for a host discovery of 1 hosts
Stack barbecue-docs is up in collector mode.
Controller:  http://127.0.0.1:30900
Payloads:    barbecue roundtrip, or GET /v1/collected on the controller
  vmnwjava01 172.31.13.11    a18a203d-4f2f-4d21-b9a5-e300a9c5eeee  collected
```

The output of `barbecue up --with-server` is in the [quick start](quick-start.md).

The `git` source builds the agent from a branch, tag or commit of `trento-project/agent`. Use
it to test a fix. The `file` source copies a local binary into the image.

## down

Stops and removes the containers of a stack.

| Flag | Meaning |
|---|---|
| `--volumes` | Also remove the volumes: the Trento database, the broker data and the checks. |

```text
$ barbecue down --project docs --volumes
barbecue: stopping barbecue-docs
Stack barbecue-docs is down.
```

Docker Compose also prints one line for each container, volume and network that it removes.

## status

Shows each host as the controller and Trento see it:

```text
$ barbecue status --project docs
Scenario hana-scale-up (salt hana-scale-up), generation 3, unmatched calls 0
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.13.11    a4514521-1676-55fc-85d0-27aaf69c3b91  registered   passing
node02     172.31.13.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  registered   passing
```

With `--json`, the same data is one document. This one came after a spec, so the salt is the
salt of that spec:

```text
$ barbecue status --project docs --json | head -12
{
  "project": "docs",
  "scenario": "hana-scale-up",
  "salt": "increment-c-cluster-maintenance",
  "generation": 14,
  "unmatched_calls": 0,
  "server_url": "http://127.0.0.1:30000",
  "trento_error": null,
  "hosts": [
    {
      "name": "node01",
      "ip": "172.31.13.11",
```

Without a Trento server, the Trento columns say `unknown`, and a line says why. This ran
against a controller without Docker:

```text
$ barbecue status --project docs
Scenario hana-scale-up (salt hana-scale-up), generation 1, unmatched calls 0
Trento: the stack has no Trento server
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.13.11    a4514521-1676-55fc-85d0-27aaf69c3b91  unknown      -
node02     172.31.13.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  unknown      -
```

## act

Applies a named action of the scenario:

```text
$ barbecue act --project docs failover
Applied failover to hana-scale-up: generation 3.
```

An unknown action exits with code 1 and changes nothing.

## calls

Lists the calls of the agents from the call log of the controller.

| Flag | Meaning |
|---|---|
| `--unmatched` | Only the calls that no rule answered. |
| `--host <name>` | Only the calls of this host. |
| `--follow` | Keep printing new calls until Ctrl-C. |
| `--json` | One JSON list, or one JSON object per line with `--follow`. |

On a real stack, the agents make hundreds of calls a minute:

```text
$ barbecue calls --project docs --host node01 | tail -3
   222 2026-11-28T22:35:33.390687972Z node01   exec dmidecode -s bios-vendor  -> dmidecode-string (0)
   224 2026-11-28T22:35:33.462906763Z node01   exec dmidecode  -> dmidecode-all (0)
   226 2026-11-28T22:35:33.54370218Z node01   exec systemd-detect-virt  -> systemd-detect-virt (0)
```

The next calls went to a controller without Docker. They came from `fakehost` shims that ran
by hand on the Mac, so two of them have no rule:

```text
$ barbecue calls --project docs
     1 2026-11-28T22:03:24.718593Z node01   exec crm_mon -1  -> crm-mon-once (0)
     2 2026-11-28T22:03:24.724569Z node01   exec corosync-cmapctl -b totem.token  -> NO RULE (127)
     3 2026-11-28T22:03:24.729502Z node01   exec hdbnsutil -sr_state  -> NO RULE (127)
     4 2026-11-28T22:03:32.873829Z node01   exec crm_mon -1  -> crm-mon-once (0)
     5 2026-11-28T22:03:37.091067Z node01   exec hdbnsutil -sr_state -sapcontrol=1  -> hdbnsutil-sr-state (0)
     6 2026-11-28T22:03:37.10604Z node01   exec crmadmin -qD  -> crmadmin-dc (0)
$ barbecue calls --project docs --unmatched --json
[
  {
    "seq": 2,
    "at": "2026-11-28T22:03:24.724569Z",
    "host": "node01",
    "kind": "Exec",
    "summary": "corosync-cmapctl -b totem.token",
    "rule": null,
    "exit_code": 127
  },
  ...
]
```

Each line has the sequence number, the time, the host and the kind (`exec`, `soap` or
`effect`). Then come the call, the rule that answered and the exit code. A call through `su` shows the inner
command. With no calls, the command prints `barbecue: no calls` on stderr.

## tui

Opens the terminal UI. See [Terminal UI](tui.md).

| Flag | Meaning |
|---|---|
| `--summary <file>` | The rows of the key state panel. Default: `tui.yaml` of the scenario. |

## test

Runs specs against the stack. See [Specs](specs.md).

| Flag | Meaning |
|---|---|
| `<specs>...` | Spec files, or folders whose `*.yaml` files run in sorted order. |
| `--server-url <url>` | The web URL. Default: the one of the stack. |
| `--wanda-url <url>` | The wanda URL. Default: the host of the web URL on the port base plus one. |
| `--junit <file>` | Also write a JUnit XML report. |
| `--json` | Print the report as one JSON document. |
| `--filter <text>` | Run only the specs whose name or file contains the text. |
| `--fail-fast` | Stop after the first spec that does not pass. |
| `--setup-timeout <seconds>` | The wait for the hosts of each spec. Default: 300. |

Exit code 0: every spec passed. 1: a spec failed. 2: a spec is broken, or the run did not
start.

## coverage

Runs the fact gathering of the agent for every check of the catalog on every host, and prints
a matrix. See [Checks](checks.md).

| Flag | Meaning |
|---|---|
| `--checks-image <image>` | Read the catalog from a `trento-checks` image. |
| `--checks <folder>` | Read the catalog from a folder of check files. |
| `--merge <report>...` | Print the union of saved `--json` reports of several landscapes, without a stack. |
| `--allow-not-applicable <file>` | The checks that can apply nowhere. Default: `scenarios/coverage-not-applicable.yaml`. |
| `--web-wait <seconds>` | The wait until web knows every host and cluster. Default: 300. |
| `--json` | Print the matrix as JSON. |

A run on `hana-scale-up` took 18 seconds. The progress goes to stderr:

```text
$ barbecue coverage --project docs --checks-image registry.suse.com/trento/trento-checks:1.4.0 --json > /tmp/t10b/cov-hsu.json
barbecue: 148 checks, hosts node01 node02, compose project barbecue-docs
barbecue: node02: gathering 78 facts
barbecue: node01: gathering 78 facts
```

The exit code was 1: 84 checks apply to this landscape and all 84 have a clean host, but 64
checks apply to no host. The merge of all landscapes is the gate. See [Checks](checks.md).

Exit code 0: every check that applies has a clean host, and every check applies somewhere or
is in the allowlist. 1: some check has no clean host, or applies nowhere. 2: a setup error.

## roundtrip

Compares the payloads that the agents of a collector stack sent with a fixture folder.

| Flag | Meaning |
|---|---|
| `--fixture <folder>` | One `<agent_id>_<discovery_type>.json` file for each agent and type. |
| `--types <list>` | Compare only these discovery types, separated by commas. |
| `--wait <duration>` | The wait for a payload of every host and type, for example `120s` or `2m`. Default: `120s`. |
| `--json` | Print the report as one JSON document. |

On the collector stack of `sap-system-java`:

```text
$ barbecue roundtrip --project docs --fixture crates/barbecue/tests/fixtures/photofinish/sap-system-java --wait 180s
barbecue: waiting for 5 payloads of 1 hosts
vmnwjava01 cloud_discovery: equal (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_cloud_discovery.json)
vmnwjava01 host_discovery: equal (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_host_discovery.json)
vmnwjava01 sap_system_discovery: equal (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_sap_system_discovery.json)
vmnwjava01 saptune_discovery: equal (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_saptune_discovery.json)
vmnwjava01 subscription_discovery: equal (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_subscription_discovery.json)
5 payloads, no differences
```

A difference prints the JSON path with both values, for example
`$.os_version: fixture "15-SP5", collected "16.0"`. Exit code 0: no differences. 1:
differences. 2: a setup error, or a payload that never came.

The round-trip ignores some fields, for example timestamps, `agent_version` and the addresses
that the stack adds. `crates/barbecue/src/roundtrip/ignore.yaml` lists them with the reasons.

## import

Turns a photofinish fixture folder into a scenario folder. It needs no stack.

| Flag | Meaning |
|---|---|
| `<fixtures>` | The fixture folder. |
| `--out <folder>` | The scenario folder to write. |
| `--name <name>` | The scenario name. Default: the name of the fixture folder. |

```text
$ barbecue import crates/barbecue/tests/fixtures/photofinish/sap-system-java --out /tmp/t10b/import-java
barbecue: imported crates/barbecue/tests/fixtures/photofinish/sap-system-java into /tmp/t10b/import-java
```

## photofinish

TODO: this command comes with import phase 2c, which is not merged yet. Run its examples after
the merge.

Puts the stack in the state of one entry of `.photofinish.toml` of web 3.2.0. It also accepts
the command line of photofinish, so web's Cypress suite can call it.

```text
barbecue photofinish [--project <p>] [--wait[=<timeout>]] [--json] <entry>
barbecue photofinish [--project <p>] run --url <ignored> <entry> [<ignored api key>]
```

See [Photofinish and Cypress](photofinish-and-cypress.md).

## agent

TODO: this command comes with import phase 2c, which is not merged yet. Run its examples after
the merge.

Stops or starts the agents of fake hosts. A stopped agent sends no heartbeat and no discovery.

```text
barbecue agent stop  [--project <p>] [--json] <host name or agent ID>... | --all
barbecue agent start [--project <p>] [--json] <host name or agent ID>... | --all
```

## trento get

Sends `GET <path>` to the web of the stack and prints the JSON answer. The command logs in with
the admin password of the stack. It never prints the password or the access token.

```text
$ barbecue trento get --project docs /api/v1/hosts | head -12
[
  {
    "agent_version": "3.2.0",
    "arch": "x86_64",
    "cluster_host_status": "online",
    "cluster_id": "17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f",
    "deregistered_at": null,
    "health": "passing",
    "heartbeat": "passing",
    "hostname": "node01",
    "id": "a4514521-1676-55fc-85d0-27aaf69c3b91",
    "inserted_at": "2026-11-28T22:35:01.767824Z",
```

The path must start with `/`. The second command ran against a controller without Docker, so
the stack had no Trento server:

```text
$ barbecue trento get --project docs api/v1/hosts
Error: the API path "api/v1/hosts" must start with /, for example /api/v1/hosts
$ barbecue trento get --project docs /api/v1/hosts
Error: the stack has no Trento server
```

## render

Prints what a host answers to a command, a file read or a SOAP call. It needs no stack and no
Docker.

| Flag | Meaning |
|---|---|
| `--scenario <folder>` | The scenario folder. |
| `--host <name>` | The host to render for. |
| `--command "<line>"` | A command line. Quotes group words. |
| `--user <user>` | The user that `su` runs the command as, for example `prdadm`. |
| `--files` | Print every file of the host. |
| `--soap <operation>` | Print the answer to a SAPControl operation. `--instance` gives the instance number, `00` by default. |
| `--action <name>` | Apply an action first. Repeat it for more actions. |
| `--salt <salt>` | The salt of the identities. Default: the scenario name. |
| `--templates <folder>` | The template library. |

```text
$ barbecue render --scenario scenarios/hana-scale-up --host node01 --files | grep '^==>' | head -4
==> /etc/corosync/corosync.conf (mode 0644)
==> /etc/corosync/authkey (mode 0400)
==> /etc/sysconfig/sbd (mode 0644)
==> /etc/hostname (mode 0644)
```

A command without a rule exits with code 127, like the shim. More examples are in
[Scenarios and actions](scenarios.md#check-an-answer-without-a-stack).

## controller

Runs the controller in the foreground. `barbecue up` runs it in a container. Run it by hand to
work on templates without Docker.

| Flag | Meaning |
|---|---|
| `--scenario <folder>` | The scenario folder. |
| `--templates <folder>` | The template library. |
| `--listen <address>` | The address to listen on. Default: `127.0.0.1:24900`. |
| `--salt <salt>` | The salt of the identities. Default: the scenario name. |
| `--token <token>` | Require this bearer token on every route except `/healthz`. Or set `BARBECUE_TOKEN`. |
| `--subnet <cidr>` | Move the host IPs of the model into this network. Or set `BARBECUE_SUBNET`. |
| `--scenarios-root <folder>` | The folder that a reset can load scenarios from. Default: the parent of `--scenario`. |

```text
$ barbecue controller --scenario scenarios/hana-scale-up --templates templates --listen 127.0.0.1:30900 --subnet 172.31.13.0/24
2026-11-28T22:03:04.809039Z  WARN barbecue::controller: the API is unauthenticated: set --token or BARBECUE_TOKEN
2026-11-28T22:03:04.817053Z  INFO barbecue::controller: controller listening on 127.0.0.1:30900
```

The HTTP API of the controller is in [Architecture](../dev/architecture.md#the-controller-api).
