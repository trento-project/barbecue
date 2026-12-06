<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Command line

`barbecue` is one program with subcommands. You can run it from any folder. The stack commands
keep their state in `<project>/` of the state folder: the folder that `BARBECUE_STATE_DIR`
names, or else `.barbecue/` of the current folder. Only `up` creates it. Another command in a
folder without that state stops with `no stack <project> in <folder>`, and tells you to run `up`
first or to set `BARBECUE_STATE_DIR`. Some examples below read scenario folders and specs of the
barbecue checkout. Run those from its root.

```text
$ barbecue --help
Fake Trento agents on fake SAP hosts

Usage: barbecue <COMMAND>

Commands:
  controller   Run the controller: the HTTP service that owns the state of a scenario
  render       Print what a host answers to a command, a file read or a SOAP call
  up           Start a stack: the controller, the fake hosts and optionally a Trento Server
  down         Stop and remove a stack
  status       Show the hosts of a stack, as the controller and Trento see them
  act          Apply a named action, for example `failover`, and wait until web shows it
  set          Set one value of the model, for example `hosts[name=node01].saptune.solution`, and wait until web shows it
  reset        Put the fleet back to its scenario as it loads and wait until web shows it
  calls        List the calls the agents made
  tui          Open the terminal UI: hosts, key state, actions and the call log
  test         Run Given/When/Then specs against the stack and a Trento Server
  coverage     Gather the facts of every check on every host and print the coverage matrix, or merge saved reports of several landscapes
  roundtrip    Compare the payloads the agents sent (collector mode) with a fixture folder
  ids          Print the web IDs (hosts, clusters, databases, SAP systems) that a scenario produces
  import       Turn a photofinish fixture folder into a scenario folder
  photofinish  Put the stack in the state of a photofinish entry of web 3.2.0
  agent        Stop or start the agents of fake hosts
  trento       Query the Trento web API of the stack with its admin credentials
  help         Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version
```

`barbecue <command> --help` prints every flag of a command. This page gives the flags that you
use most, with an example.

## Conventions

- `--project <name>` selects the stack. The default is `default`. The environment variable
  `BARBECUE_PROJECT` sets it too. A project keeps its state in `<state folder>/<name>/`, and its
  compose project is `barbecue-<name>`.
- The template library comes from `--templates`, else `BARBECUE_TEMPLATES`, else `templates/`
  beside the `scenarios/` folder, else the copy that is built into barbecue. See
  [The template library](#the-template-library).
- Progress goes to stderr, and the result goes to stdout.
- `--json` prints the result as one JSON document, for scripts and CI.
- Errors print `Error: ...` or `barbecue: ...` and exit with a code other than 0.
- The commands that change a running fleet (`act`, `set`, `reset`, `agent`) wait until web shows
  the change, and share their flags and exit codes. See [The fleet commands](#the-fleet-commands).

The examples on this page ran with the project `docs`, the port base 30000 and the subnet
`172.31.13.0/24`. Most ran on a real stack. A few ran against a controller without Docker, on
the same port, to show calls that a real agent never makes. Those examples say so. The examples
of `act`, `set`, `reset`, `agent` and `photofinish` with `--no-wait` also ran against a
controller without Docker, because no agent was there to apply a change and to end a wait.

## up

Starts a stack: the controller, one container for each host of the scenario, and a Trento
Server or a collector.

| Flag | Meaning |
|---|---|
| `--with-server` | Also run Trento Server 3.2.0: web, wanda, PostgreSQL, RabbitMQ and the checks catalog. |
| `--collector` | No Trento Server. The controller takes the payloads of the agents. RabbitMQ runs, because the agent needs it. |
| `--server-url <url>` | Use an existing Trento. Needs `--admin-password-file` and the AMQP URL. A host name that points at your machine (`localhost`, `127.0.0.1`, `*.localhost`) maps to the Docker host for the fake hosts. See [Connect to an existing Trento](connect-to-trento.md). |
| `--admin-user <name>` | The Trento user that reads the API key, with `--server-url`. Default: `admin`. |
| `--admin-password-file <file>` | A file with the password of that user. |
| `--facts-service-url <url>` | The AMQP URL of the agents, with `--server-url`. It holds a password, so prefer `BARBECUE_FACTS_SERVICE_URL` or `--facts-service-url-file`. |
| `--facts-service-url-file <file>` | A file with the AMQP URL. It wins over `--facts-service-url`. |
| `--ca-file <file>` | A CA certificate (PEM) for an `https` server with a private CA. The fake hosts and barbecue trust it on top of the system CAs. |
| `--scenario <folder>` | The scenario folder. Default: `scenarios/hana-scale-up`. |
| `--templates <folder>` | The template library. See [The template library](#the-template-library). |
| `--agent-source <source>` | Where the fake-host image gets the agent: `rpm` (default), `git:<ref>` or `file:<path>`. |
| `--images <registry>` | Pull the prebuilt images from this registry, for example `ghcr.io/trento-project`, instead of building them. The stack then needs no checkout. Or set `BARBECUE_IMAGES`. |
| `--images-tag <tag>` | The tag of the prebuilt images, for example `0.1.0` or `main`. A released barbecue defaults to its own version. Or set `BARBECUE_IMAGES_TAG`. |
| `--port-base <n>` | Ports on 127.0.0.1: web at n, wanda at n+1, the controller at n+900. Default: 24000. |
| `--subnet <cidr>` | The network of the stack. Each host keeps the host part of its IP and takes the network part of this subnet. The addresses must land in the lower half of the subnet, because Docker gives the upper half to the other services. Default: `172.31.0.0/24`. |
| `--build` | Build the images, also the ones that exist. Not with `--images`. |
| `--log-level <level>` | The log level of the agents. Default: `info`. |
| `--timeout <seconds>` | The bound of each wait. Default: 900. |
| `--json` | Print the result as one JSON document. |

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
barbecue: wrote <checkout>/.barbecue/docs/compose.yaml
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


### Prebuilt images

A released barbecue needs no checkout. `--images <registry>` pulls two images instead of
building them:

- `<registry>/barbecue-fakehost:<tag>-agent-3.2.0`, the fake host with the agent 3.2.0.
- `<registry>/barbecue-controller:<tag>`.

The release workflow publishes both to `ghcr.io/trento-project` (see [For developers: CI](../dev/ci.md#releaseyml-publish-a-release)).
`<tag>` is the version of the release without its `v`, for example `0.1.0`, or `main` for the
newest build of the `main` branch. The release assets hold the CLI as a Linux x86_64 binary
(`barbecue-x86_64-unknown-linux-gnu.tar.gz`). It needs glibc 2.31 or newer, so it runs on
SLES 15 SP4, openSUSE Leap 15.4 and newer systems. On older systems, build the CLI from
source (`cargo build --release`).

A released CLI uses its own version when you give `--images` alone. A local build has no
version, so it needs `--images-tag`:

```text
$ barbecue up --project probe --collector --images ghcr.io/trento-project
Error: this barbecue is a local build and has no version to pull: pass --images-tag (BARBECUE_IMAGES_TAG), for example main
```

`up` refuses `--build`, an agent source other than `rpm`, and a tag without a registry, before
it writes any state. Check the version of a CLI with `barbecue --version`: it prints the
version and the git revision.

### The template library

The templates are the shared rules, file templates, baselines and the action library. `up`
takes them from the first of these:

1. `--templates <folder>`.
2. `BARBECUE_TEMPLATES`.
3. `templates/` two folders above the scenario folder. For `scenarios/hana-scale-up`, that is
   `templates/` of the checkout.
4. The copy that is built into barbecue. It holds the `templates/` folder of the checkout that
   built barbecue.

`barbecue ids`, `render` and `import` use the same order. The other commands read the folder
that `up` recorded for the stack. The controller image carries the same copy at `/templates`,
and compose mounts a folder of your machine over it only when the stack has one.

barbecue extracts the built-in copy once, to `<cache>/barbecue/templates/<version>-<revision>-<hash>`
(the cache is `XDG_CACHE_HOME`, else `~/Library/Caches` on macOS, else `~/.cache`). It reuses the copy only when the copy is intact
and nobody else can write it. If the cache is not private, or cannot be created, the run uses a
private folder that goes away when the run ends, and prints one warning. To try changed
templates, pass `--templates`: a build carries the templates of its checkout.

## down

Stops and removes the containers of a stack.

| Flag | Meaning |
|---|---|
| `--volumes` | Also remove the volumes: the Trento database, the broker data and the checks. |
| `--deregister` | First remove the fake hosts of the stack from Trento, for a stack on your own Trento. See [Connect to an existing Trento](connect-to-trento.md#remove-the-fake-hosts). |
| `--json` | Print the result as JSON: `project`, `down`, `volumes_removed` and `deregistered`. |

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

## The fleet commands

`act`, `set`, `reset` and `agent` change a running fleet. They share these rules:

- Each command waits until web shows the change, at most 50 seconds. `--wait=<timeout>` sets
  the bound, for example `--wait=2m`. `--no-wait` returns as soon as the controller has the
  change. A `--wait` value that does not parse is a refusal.
- With a Trento server, the wait covers the hosts that the change touches: they apply it, and one
  discovery period plus 2 seconds later web lists each of them with a passing heartbeat. The
  discovery periods are 10 seconds, and 20 seconds for subscriptions and for a whole host. On a
  collector stack, the wait ends when the controller holds a new payload of each touched host.
  A host that is paused or stopped is not waited for.
- The wait covers the heartbeat of the agents and one discovery period that web acknowledges.
  It does not prove that web finished projecting SAP systems, databases or clusters. A test
  that needs those checks them in the UI or the API.
- The command ends soon after its bound, five seconds at most, also when web or the controller
  stops answering.
- `--json` prints the result, with `waited_s` (the seconds that the wait took, or `null`
  without a wait).

| Exit code | Meaning |
|---|---|
| 0 | Web shows the change. |
| 1 | The command refused before any change: an unknown action or host, a missing or unknown parameter, a catalog error, patches that do not apply, a value that is not JSON, a scenario that the stack does not serve, or no stack. |
| 2 | An infrastructure error, or the bound ended before web showed the change. |

[Web end-to-end tests on barbecue](web-e2e.md) shows these commands in use.

## act

Applies a named action to the running stack.

| Flag | Meaning |
|---|---|
| `<action>` | The name of the action. |
| `--param <name>=<value>` | A parameter of the action. Repeat it for each parameter. `true` and `false` are booleans, an integer without a leading zero is a number, and anything else is text, so `instance=00` stays `"00"`. To keep a value like `10` text, write `"{{ params.x | string }}"` in the template. |
| `--catalog <file or folder>` | A catalog of actions in the format of the library: a file, or a folder whose `*.yaml` files are read. A folder reads only the `*.yaml` files directly in it. It skips dotfiles and ignores `.yml` files, so an action in `hosts.yml` gives "no action named …". |
| `--wait[=<timeout>]`, `--no-wait`, `--json` | See [The fleet commands](#the-fleet-commands). |

Without `--param` and `--catalog`, the action comes from the `actions.yaml` of the scenario:

```text
$ barbecue act --project docs failover
Applied failover to hana-scale-up: generation 3.
```

With `--param` or `--catalog`, barbecue expands the action on your machine, from the catalog
and the library of the stack, against the live model. It sends the patches as one change: all
apply, or none. The `actions.yaml` of the scenario is not read then. A name that the catalog and
the library both define is refused, and so is an action with deferred patches (`after`).

```text
$ barbecue act tune-host --project docs --param host=node01 --param solution=HANA --catalog /tmp/bbq-docs/catalog
Applied tune-host to hana-scale-up: generation 2.
```

The wait covers the immediate part of an action. A deferred effect may fire later, so the
output counts the deferred effects that are pending in the whole stack, for example
`; 1 deferred effect pending in the stack`. [The action format and the catalog](web-e2e.md#name-the-states-the-action-catalog)
has more examples.

An unknown action exits with code 1 and changes nothing:

```text
$ barbecue act --project docs no-such-action
barbecue: POST /v1/actions/no-such-action: 404 Not Found: "no action named \"no-such-action\""
```

## set

Sets one value of the model:

```text
barbecue set [--project <p>] [--wait[=<timeout>]] [--no-wait] [--json] <path> <value>
```

The path is a [model path](scenarios.md#address-a-value-with-a-path). The value is JSON, so text
needs quotes. It is a literal value, not a template.

```text
$ barbecue set --project docs 'hosts[name=node01].saptune.solution' '"NETWEAVER"' --no-wait
Set hosts[name=node01].saptune.solution in hana-scale-up: generation 5.
```

A value that is not JSON, or a path that selects nothing, exits with code 1. With `--json`, the
result holds `path`, `generation` and `waited_s`.

## reset

Puts the fleet back to its scenario as it loads, and waits until web shows it.

```text
barbecue reset [--project <p>] [--wait[=<timeout>]] [--no-wait] [--json] [<scenario>]
```

`<scenario>` is optional. It may only name the scenario of the stack, by its folder or its name:
another scenario would give its hosts new IDs, and web would keep the old ones. A reset to another
scenario exits with code 1.

```text
$ barbecue reset --project docs --no-wait
barbecue: not waiting: web may still list paused hosts
Reset docs to hana-scale-up: generation 7.
```

Within one bound (50 seconds by default), the reset removes the paused hosts from web, and waits
until web lists every running host with a passing heartbeat. It restarts only the agents whose
agent ID or launch values change. With `--json` the result is `scenario`, `generation`, `removed`
and `waited_s`. See [Reset the fleet](web-e2e.md#reset-the-fleet) for what a reset does.

## agent

Stops or starts the agents of fake hosts. A stopped agent sends no heartbeat and no discovery.

```text
barbecue agent stop  [--project <p>] [--wait[=<timeout>]] [--no-wait] [--json] <host name or agent ID>... | --all
barbecue agent start [--project <p>] [--wait[=<timeout>]] [--no-wait] [--json] <host name or agent ID>... | --all
```

By default, `stop` waits until web lists none of the hosts with a passing heartbeat, and
`start` waits until web lists each of them with a passing heartbeat. Without a Trento server,
both wait for the hosts only.

```text
$ barbecue agent stop --project docs node01 --no-wait
Stopped the agents of node01: generation 10.
$ barbecue agent stop --project docs node09 --no-wait
barbecue: no host or agent ID node09 in the stack (hosts: node01, node02)
```

An unknown host exits with code 1 and changes nothing. A `reset` starts every stopped agent
again.

## ids

Prints the web IDs that a scenario produces: the hosts, clusters, databases and SAP systems.
It needs no stack.

| Flag | Meaning |
|---|---|
| `<scenario>` | The scenario folder. |
| `--templates <folder>` | The template library, as for `up`. |
| `--json` | Print JSON instead of YAML. |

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

The command exits with 1 when two definitions of one name get different IDs, and the message
names both.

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
| `<fixtures>` | The fixture folder: one `<agent_id>_<discovery_type>.json` file for each agent and type. |
| `--out <folder>` | The scenario folder to write. |
| `--name <name>` | The scenario name. Default: the name of the fixture folder. |
| `--photofinish` | Import every entry of web 3.2.0: the scenarios, their named actions, the catalog of `barbecue photofinish` and the specs. `<fixtures>` is then the folder of all the fixtures, with the `photofinish.yaml` that `scripts/import_photofinish.py` writes. |
| `--specs <folder>` | With `--photofinish`, the folder to write the specs to. |
| `--templates <folder>` | With `--photofinish`, the template library, as for `up`. |

```text
$ barbecue import crates/barbecue/tests/fixtures/photofinish/sap-system-java --out /tmp/t10b/import-java
barbecue: imported crates/barbecue/tests/fixtures/photofinish/sap-system-java into /tmp/t10b/import-java
$ ls /tmp/t10b/import-java
actions.yaml
ids.yaml
scenario.yaml
tui.yaml
```

With `--photofinish`, the command writes every landscape, the `demo` fleet and the catalog. On a
debug build it took 86 seconds:

```text
$ barbecue import --photofinish crates/barbecue/tests/fixtures/photofinish --out /tmp/t10b/all --specs /tmp/t10b/specs --templates templates
barbecue: imported 12 scenarios and 112 specs from crates/barbecue/tests/fixtures/photofinish
```

See [Imported scenarios](scenarios.md#imported-scenarios) for the files.

## photofinish

Puts the stack in the state of one entry of `.photofinish.toml` of web 3.2.0. It also accepts
the command line of photofinish.

| Flag | Meaning |
|---|---|
| `<entry>...` | The entry name, for example `sap-systems-overview-NWD-00-absent`. |
| `--catalog <file>` | The catalog of the entries. Default: `photofinish.yaml` beside the scenario folder of the stack. |
| `--templates <folder>` | The template library of the stack. Default: the one that `up` recorded. |
| `--wait[=<timeout>]`, `--no-wait`, `--json` | `--wait` alone waits at most 50 seconds. The command line of photofinish (`run ...`) waits by default. |

```text
barbecue photofinish [--project <p>] [--wait[=<timeout>]] [--no-wait] [--json] <entry>...
barbecue photofinish [--project <p>] run --url <ignored> <entry> [<ignored api key>]
```

The second form is the command line of photofinish. barbecue ignores `run`, the URL and the API
key: the fake agents send to the server of their stack.

```text
$ barbecue photofinish --project pf host-vmhdbprd01-saptune-not-compliant --no-wait
Applied photofinish entry host-vmhdbprd01-saptune-not-compliant to healthy-27-node-SAP-cluster: 0 values restored, action host-vmhdbprd01-saptune-not-compliant, generation 2.
```

The command does these steps:

1. It reads the catalog `scenarios/photofinish/photofinish.yaml`, beside the scenario folder of
   the stack. For each entry, the catalog names the scenarios that can run it, its named action
   and its regions. A region is a set of payloads, for example `<host>:<discovery type>`,
   `<host>:*` or `cluster:<name>`.
2. An unknown entry, an entry without an action, an entry that web cannot show and an entry that
   the scenario of the stack cannot run are errors. The message names the reason or the scenario
   to start. Nothing changes.
3. A whole fleet on its own landscape resets the stack to the fixture identities. So does a stack
   whose hosts carry other identities, for example after salted specs.
4. Any other entry is applied on top of the stack. The regions of the entry get their base
   values back. Every other region keeps what earlier entries set, as with photofinish.
5. It applies the named action of the entry and starts the agents of its hosts, except the agents
   that `barbecue agent stop` stopped on purpose.

Exit code 0 means success. Exit code 1 means an error. Nothing changed, except after a `--wait` timeout: the change was
applied, and web did not show it in time. Entries that
barbecue refuses:

```text
$ barbecue photofinish --project pf no-such-entry --no-wait
Error: the catalog has no photofinish entry "no-such-entry"
```

### Wait until web shows the entry

Without a wait, the command returns as soon as the controller has the new model. The agents send
at their next discovery, 7 to 12 seconds later in the live run. With `--wait`, the command waits
until every host of the entry has written its new files and, on a stack with a server, web lists
each host with a passing heartbeat one discovery period later. On a collector stack, the controller
must hold a new payload of each region. Paused hosts do not count. This run came from a live
check on a stack with a server (For developers: `docs/evidence/import-phase2c.md`):

```text
$ barbecue photofinish --project import run --url "http://localhost:25000/api/v1/collect" single-hana-single-app
barbecue: single-hana-single-app is a whole fleet of single-hana-single-app: resetting the stack
barbecue: web shows single-hana-single-app after 10.6s
Applied photofinish entry single-hana-single-app to single-hana-single-app: after a reset, action single-hana-single-app, generation 4.
```

See [Web end-to-end tests on barbecue](web-e2e.md#load-a-customers-scenario-dump) for what photofinish
is still good for.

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

The HTTP API of the controller is in [For developers: Architecture](../dev/architecture.md#the-controller-api).
