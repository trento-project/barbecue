<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Architecture

barbecue runs the real `trento-agent` in containers whose operating system is fake. One
controller owns the model of all the hosts and renders every answer. Each fake host forwards
every command, SOAP call and metadata request of its agent to the controller.

```text
 barbecue CLI (up, down, status, act, set, reset, agent, ids, calls, tui, test, coverage, ...)
     │ HTTP, bearer token
     ▼
 controller (barbecue controller, in its own container)
     ├── loads the scenario: model, rules, templates, baselines, actions
     ├── owns the live state: model, generation, counters, pending effects
     ├── renders every answer from the model and the templates
     ├── applies effects one at a time, and deferred effects on time
     ├── records every call (the call log)
     └── collector mode: takes the agent payloads instead of web
     ▲ HTTP, one request per faked call
     │
 ┌───┴──────────── fake host container (one per host, same image) ─────────────────┐
 │ trento-agent 3.2.0 (official RPM, or built from git, or a local binary)          │
 │ fakehost run:                                                                    │
 │   - files: long poll, then write each rendered file to its real path             │
 │   - SAPControl SOAP on /tmp/.sapstream5<NN>13 for each instance                  │
 │   - systemd on the system D-Bus                                                  │
 │   - cloud metadata on 169.254.169.254                                            │
 │   - the extra IP addresses of the model                                          │
 │   - the agent supervisor: start, stop, restart, identity                         │
 │ shims (symlinks to fakehost): crm_mon, cibadmin, crmadmin, crm, sbd, saptune,    │
 │   SUSEConnect, su, rpm, dmidecode, sudo, sysctl, df, shutdown, ...               │
 └──────────────────────────────────────────────────────────────────────────────────┘
          │ HTTP: discovery, heartbeats          │ AMQP: facts and operations
          ▼                                      ▼
     Trento Server 3.2.0: web, wanda, PostgreSQL, RabbitMQ (or the controller as collector)
```

## Why one controller

The hard part of an operation is its effect, not its command. A cluster maintenance change
must change the answers of every node. A SAP system start must change process states step by
step, on several hosts, while the agent polls. One process that owns the state does this
without locks between containers, and its logic is testable without Docker.

## The controller

The controller is `barbecue controller`. `barbecue up` runs it in the container
`barbecue/controller:local`.

At start, it loads the scenario (`barbecue_core::scenario::Scenario::load`):

1. It reads `scenario.yaml`, `actions.yaml` and the optional `rules.yaml` of the scenario. The
   folders of `include:` in `scenario.yaml` load as scenarios of their own, and their hosts and
   clusters join the fleet (see [Fleets](model.md#fleets)).
2. It reads the library rules: `templates/rules.yaml`, then `templates/rules/*.yaml` in file
   name order. Both are optional. A rule ID must be unique across all of them.
3. It merges the baselines under the values of the scenario.
4. It fills the identities that the scenario does not pin: each `machine_id`, each cluster
   `authkey_hex`, each HANA `landscape_id`. They derive from the salt.
5. It checks the uses of the action library and the `after` of every effect.

The live state is the model, its generation, the counters, the pending effects, the agent
settings and the call log. Every change of the model raises the generation by one. The fake
hosts wait on the generation to fetch new files.

### Answering a call

A shim sends `POST /v1/hosts/<host>/exec` with the command line, the user of `su` and the
standard input. The controller answers in this order:

1. An override file `overrides/<host>/<command>/<arguments>` of the scenario wins. It answers
   with exit code 0, applies no effect, and the call log names the rule `override`.
2. Else the first command rule whose command, arguments, user and hosts match, and whose
   `when` is true, answers. The rule renders its template with the model.
3. The effects of the rule apply as one unit, and the deferred ones wait (see
   [The model and the rules](model.md#effects)). The counters of the rule go up by one.
4. Without a rule, the answer is `barbecue: no rule for <command>` on stderr and exit code
   127. The call log records the call as unmatched.

A template error answers HTTP 500 with the template name and the error. The controller records
the call and keeps running.

SOAP calls take the same path: `POST /v1/hosts/<host>/soap/<instance>`, matched on the
operation name and the fields of the request. Without a SOAP rule, the answer is a SOAP fault,
and the call log records the call as unmatched.

#### Locks and slow calls

The controller keeps the state behind one lock. A command matches and renders under the read
lock, so the commands of many hosts run in parallel. It takes the write lock only for a rule with
effects or counters, or one whose calls a deferred effect counts. The effects then apply to the
model of that moment. A command that rendered before a reset applies nothing after it, because
the reset undid it. The call log has its own small lock, so a command that changes nothing else
logs under the read lock. A command wakes the timer loop only when it moves the time at which
the next deferred effect is due or expires.

Before this, every command took the write lock for its whole call. The commands of 27 agents ran
one at a time, and each `act`, reset and timer tick queued behind them.

A command that takes more than 1 second writes a warning to the log of the controller:

```text
slow exec on <host>: <command line> took <time>, waited <time> for the state lock, handled in <time>
```

The first time is the whole call. The second is the wait for the lock, and the third the time
that the controller needed. A long wait for the lock means that many commands or a long write
(a reset, an action) held it.

#### The files of a host

Each fake host long-polls its files. If the generation of the controller is not the one that the
host sent, the controller answers at once. Else it waits up to 25 seconds for a change, then
answers with the files of the current generation. As a result, each host fetches its files at
least every 25 seconds, even without a change.

The controller renders the files of a host once for each generation and keeps them until the
generation changes. The files read the model, the rules and the templates. The rules and the
templates change only at a reset. A reset and every change of the model raise the generation.
The counters change without a new generation, so file templates must not read them (see
[Traps](testing.md#traps)). The identity generation and the agent state come fresh with each
answer.

#### The model as a template value

Each template sees the whole model. The template engine needs the model as a template value,
and the conversion of a large model takes long. So the controller converts the model once for
each generation, at the first render. Every file, command and SOAP render of that generation
uses this value. A change of the model raises the generation, and the next render converts the
model again. Each render converts the host, the counters and the arguments again. So a command
template always sees the counters of now.

Before these two changes, each poll rendered the files again, and each render converted the
whole model again. The photofinish demo has 49 hosts and a model of 1 MB. On a fast laptop, the
files of one host took about 0.2 seconds of CPU, and a command took up to 10 milliseconds. On an
emulated x86 VM with 2 vCPUs, these times are about 10 times longer. There, the polls of the
paused hosts kept both cores busy, and other calls waited for many seconds.

Now the files of one host take about 14 milliseconds on the same laptop, and a command takes less
than 1 millisecond. After a change of the model, the 49 hosts get their new files in about 0.3
seconds of CPU, before about 8 seconds.

### The call log

The call log keeps the newest 10,000 records. A record has a sequence number, the time, the
host, the kind, a summary, the rule and the exit code:

- `exec`: a command. The summary is the command line. A call through `su -lc "<command>"`
  shows the inner command.
- `soap`: a SAPControl call. The summary is `<instance> <operation>`.
- `effect`: a deferred effect that failed, was refused or expired. It has no rule, so it counts
  as unmatched.

The log holds no output, no request body, no headers and no environment. `barbecue calls`,
`barbecue tui` and the steps `agent_called` and `no_unmatched_calls` read it. A reset keeps the
log, so the spec runner counts from a sequence number.

File reads never reach the controller, because fakehost writes the files in advance. So the
call log has commands and SOAP calls only.

### Collector mode

`barbecue up --collector` starts no Trento server. The agents send their discovery payloads to
the controller, which answers the two web endpoints that the agent calls:

- `POST /api/v1/collect` keeps the last payload of each host and discovery type. It checks the
  API key header `x-trento-apikey` against the key that the stack generated.
- `POST /api/v1/hosts/<agent_id>/heartbeat` answers success.

RabbitMQ still runs, because the agent does not start without it. `GET /v1/collected` lists the
payloads. `barbecue roundtrip` and the spec step `payloads_match` compare them with photofinish
fixtures. A reset empties the payloads.

### The controller API

The CLI, fakehost and the spec runner use this API. A controller with a token wants it on every
route under `/v1`.

| Route | Purpose |
|---|---|
| `GET /healthz` | Health check. No token. |
| `GET /v1/state` | The scenario, the salt, the generation, the model, the pending effects and the failed effects. |
| `POST /v1/actions/{name}` | Apply a named action. |
| `POST /v1/patches` | Apply a list of patches. |
| `POST /v1/reset` | Load the scenario again: `{ "scenario"?: <folder name>, "salt"?: <salt>, "identities"?: "fixed" \| "salted" }`. `fixed` keeps the identities that an imported scenario pins, and is the default. |
| `GET /v1/hosts`, `GET /v1/hosts/{host}` | The hosts: name, IP, machine ID, agent ID, instances, synced generation, agent settings. |
| `GET /v1/hosts/{host}/files?after=<generation>` | The rendered files, the `identity_generation` of the host and whether its agent runs. Waits up to 25 seconds for a generation above `after`. |
| `POST /v1/hosts/{host}/exec` | Answer a command: `{ argv, user?, stdin? }`. |
| `POST /v1/hosts/{host}/soap/{instance}` | Answer a SAPControl SOAP request. The header `x-barbecue-generation` names the generation of the answer. |
| `GET /v1/hosts/{host}/agent-config` | The `agent.yaml` of the host. |
| `GET /v1/hosts/{host}/network` | The extra addresses of the host. |
| `ANY /v1/hosts/{host}/metadata/{path}` | Answer a cloud metadata request. |
| `PUT /v1/agent-settings` | Set the web URL, the API key, the AMQP URL and the log level of the agents. |
| `GET /v1/calls?after=&host=&unmatched=` | The call log. |
| `GET /v1/collected`, `GET /v1/collected/{host}/{type}` | The collected payloads. |
| `POST /api/v1/collect`, `POST /api/v1/hosts/{id}/heartbeat` | The web endpoints of the agent, for collector mode. They check the API key, not the token. |

The hosts of a running controller (project `docs`, subnet `172.31.13.0/24`):

```text
$ curl -s http://127.0.0.1:30900/v1/hosts | python3 -m json.tool | head -12
[
    {
        "name": "node01",
        "ip": "172.31.13.11",
        "machine_id": "c98281042d62423b0f8e8918bb0976b2",
        "agent_id": "a4514521-1676-55fc-85d0-27aaf69c3b91",
        "sap_instances": [
            "00"
        ],
        "synced_generation": null,
        "agent": {}
    },
```

The machine ID is `hex(sha256("barbecue:hana-scale-up:node01"))[0..32]`:

```text
$ printf 'barbecue:hana-scale-up:node01' | shasum -a 256 | cut -c1-32
c98281042d62423b0f8e8918bb0976b2
```

## fakehost

`fakehost` is one binary with three modes:

- Started under another name (a symlink such as `crm_mon`), it is a shim.
- `fakehost run` is the entry point of the container.
- `fakehost install-shims` creates the symlinks at build time.

### Shims

The image puts a symlink to fakehost at each path that agent 3.2.0 calls:

- Cluster tools: `/usr/sbin/crm_mon`, `/usr/sbin/cibadmin`, `/usr/sbin/crmadmin`,
  `/usr/sbin/crm`, `/usr/sbin/sbd` and `corosync-cmapctl`.
- Host tools: `/usr/sbin/dmidecode`, `/usr/bin/systemd-detect-virt`, `SUSEConnect`, `saptune`,
  `/usr/bin/rpm`, `/usr/bin/sudo`, `/sbin/sysctl`, `/usr/bin/df` and `shutdown`.
- SAP tools: `/usr/bin/su`, `/usr/sap/hostctrl/exe/saphostctrl` and
  `/usr/sap/hostctrl/exe/sapcontrol`.

The agent runs `corosync-cmapctl`, `SUSEConnect`, `saptune` and `shutdown` by name, so they get
a shim in `/usr/bin` and in `/usr/sbin`. The real `rpm` moves to `/usr/lib/barbecue/rpm.real`
after the last package install. `crates/fakehost/src/install.rs` names the agent source line of
each path.

A shim sends its command line and standard input to the controller, prints the answer and exits
with the exit code of the answer. The agent runs the SAP tools as
`/usr/bin/su -lc "<command>" <sid>adm`, so the `su` shim sends the inner command and the user.
A shim call has two budgets. The shim retries the connection for 5 seconds, the time that a
controller takes to restart. Once connected, it waits up to 30 seconds for the answer, so a slow
controller makes a command slow, not failed. If the controller does not answer in time, the shim
exits with code 1 and a message, and the agent never hangs. A failed call also writes one line to
the stderr of PID 1, which is the log of the container, because the agent logs only the exit
status of a command:

```text
fakehost: shim <command line> failed after <seconds>s: <reason>
```

The reason of a failed connection names its cause, for example the refused connection. See
[Troubleshooting](../user/troubleshooting.md#a-command-is-slow-or-fails-in-the-agent-log).

This run used the shims on a Mac, against a controller without Docker:

```text
$ BARBECUE_CONTROLLER=http://127.0.0.1:30900 BARBECUE_HOST=node01 ./crm_mon -1
Cluster Summary:
  * Stack: corosync (Pacemaker is running)
  * Current DC: node01 - partition with quorum
  * 2 nodes configured
  * 4 resource instances configured
$ BARBECUE_CONTROLLER=http://127.0.0.1:30900 BARBECUE_HOST=node01 ./su -lc "hdbnsutil -sr_state -sapcontrol=1" prdadm | head -3
SAPCONTROL-OK: <begin>
online=true
mode=primary
```

`Current DC` names the DC, the designated coordinator: the node that makes the decisions of the
Pacemaker cluster.

### The run loop

`fakehost run` brings the host up and keeps it in sync:

- **Files.** It long-polls `GET /v1/hosts/<host>/files` and writes each file to its real path.
  It removes a file that the controller stops listing, but only a file that it created
  itself. Image files such as `/etc/passwd` stay. A bind-mounted file such as `/etc/hosts` gets
  an in-place write.
- **SAPControl.** It serves the socket `/tmp/.sapstream5<NN>13` for each instance number and
  forwards each request. The agent reads the sapcontrol folder right after the SOAP calls. So a
  SOAP answer waits until the files of its generation are on disk, for at most 2 seconds.
- **systemd.** It runs `dbus-daemon --system` and serves a minimal `org.freedesktop.systemd1`.
  Each method call becomes an exec request with the command line `@systemd <Method> <args>...`,
  so rules answer systemd like any command.
- **Cloud metadata.** It binds `169.254.169.254` in the container and forwards each request to
  `/v1/hosts/<host>/metadata/<path>`. Compose points `metadata.google.internal` at the same
  address.
- **Addresses.** It adds the addresses of `network.addresses` to the container interface with
  `ip addr add`, and removes the ones that the model drops. This needs the capability
  `NET_ADMIN`, which works in the container only.
- **The agent.** It writes `/etc/trento/agent.yaml` from the agent settings and runs
  `trento-agent start`. After an exit, it starts the agent again. While the model says
  `agent.running: false`, it keeps the agent stopped. An imported host starts the agent with `--force-agent-id`. A host
  with `hardware` gets fake `/proc` files, and the agent reads them through `HOST_PROC`.
- **Logs.** It copies the agent output to the container log and replaces the password of every
  URL with `***`.
- **An outside server.** For a Trento outside the stack (`up --server-url`), compose maps a name
  that points at the docker host with `extra_hosts` and sets `BARBECUE_KEEP_HOSTS` to the mapped
  names. fakehost copies docker's lines for them from `/etc/hosts` at its start and appends them
  to every `/etc/hosts` that it writes from the model. Without that, the file sync would
  overwrite the line, and the agent would resolve the name through DNS again. With `--ca-file`,
  fakehost also copies the CA certificate to `/etc/pki/trust/anchors/` and trusts it.

The agent has no systemd in the container. It starts with `trento-agent start` and a generated
`agent.yaml`.

## The stack

`barbecue up` writes `.barbecue/<project>/compose.yaml` and runs `docker compose`.

| Item | Value |
|---|---|
| Compose project | `barbecue-<project>`. The default project is `default`. |
| State folder | `<state folder>/<project>/`: the compose file, `stack.json`, the generated secrets and the env files, mode 0600. The state folder is `BARBECUE_STATE_DIR`, else `.barbecue/` of the current folder. Only `up` creates it. |
| Images | `barbecue/fakehost:rpm-3.2.0` and `barbecue/controller:local`. A project other than `default` adds `-<project>` to each tag, so it never replaces the images of another stack. With `--images <registry>`: `<registry>/barbecue-fakehost:<tag>-agent-3.2.0` and `<registry>/barbecue-controller:<tag>`, and the compose file has no build sections. |
| Templates | `--templates`, else `BARBECUE_TEMPLATES`, else `templates/` two folders above the scenario, else the copy built into barbecue (the `include_dir` crate embeds `templates/`). `stack.json` records the folder, and nothing for the built-in copy. The controller image carries `/templates`, and compose mounts a folder over it only when the stack has one. |
| Ports | On `127.0.0.1` only: web at the port base, wanda at the port base + 1, the controller at the port base + 900. The default port base is 24000. |
| Network | `--subnet`, default `172.31.0.0/24`. The lower half holds the static IPs of the hosts. Docker gives addresses of the upper half to the other services. |
| Server images | `registry.suse.com/trento/trento-web:3.2.0`, `registry.suse.com/trento/trento-wanda:2.2.0` and `registry.suse.com/trento/trento-checks:1.4.0`. PostgreSQL is `registry.suse.com/suse/postgres:17.5`. RabbitMQ is `docker.io/rabbitmq:3.12.6-management-alpine`, the one image that does not come from `registry.suse.com`. |
| Platform | `linux/amd64` for every service. On an arm64 Docker host, web and wanda get `ERL_FLAGS=+JMsingle true`. |

The services of a stack with a server, as `docker compose ps` showed them for the project
`docs` (port base 30000):

```text
$ docker compose -p barbecue-docs ps -a --format 'table {{.Service}}\t{{.Image}}\t{{.State}}\t{{.Ports}}'
SERVICE      IMAGE                                          STATE     PORTS
checks       registry.suse.com/trento/trento-checks:1.4.0   exited
controller   barbecue/controller:local-docs                 running   127.0.0.1:30900->24900/tcp
node01       barbecue/fakehost:rpm-3.2.0-docs               running
node02       barbecue/fakehost:rpm-3.2.0-docs               running
postgres     registry.suse.com/suse/postgres:17.5           running   5432/tcp
rabbitmq     docker.io/rabbitmq:3.12.6-management-alpine    running   4369/tcp, 5671-5672/tcp, 15671-15672/tcp, 15691-15692/tcp, 25672/tcp
wanda        registry.suse.com/trento/trento-wanda:2.2.0    running   127.0.0.1:30001->4000/tcp
web          registry.suse.com/trento/trento-web:3.2.0      running   127.0.0.1:30000->4000/tcp
```

Each host keeps the host part of its IP from the model and takes the network part of the
subnet. Web links an application instance to its database by IP, and the agent reports the real
interface IPs, so the IPs must be fixed. Two stacks on one Docker host need two subnets, two
port bases and two project names.

The fake hosts start after web is ready, because they need the API key. In collector mode, the
controller and RabbitMQ start first, then the hosts.

The wanda image ships no checks. A one-shot `checks` service copies the catalog of the
`trento-checks` image into a volume that wanda reads.

### The image builds

The fake-host image (`images/fakehost/Dockerfile`) builds `fakehost` in `bci/rust`, then
installs the agent from one of three sources:

- `rpm`: `trento-agent=3.2.0` from the OBS repository `devel:sap:trento/SLES16.0`.
- `git:<ref>`: builds a branch, tag or commit of `trento-project/agent` in `bci/golang`.
- `file:<path>`: copies a local binary.

It adds `iproute2`, `dbus-1-daemon`, `dbus-1-common` and `procps`, moves `rpm` aside and
installs the shims. Every base image comes from `registry.suse.com/bci/`. The cargo build uses
a cache mount: `barbecue-target-amd64` for the default project, and
`barbecue-target-amd64-<project>` for the others.
