<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Quick start

This page starts a stack with two fake hosts and a Trento Server 3.2.0, changes it, tests it
and stops it. If the images exist, it takes about five minutes. The first build takes about
7 minutes on an arm64 Mac, because Docker emulates the amd64 images (7 minutes and 13 seconds
in the recorded run). It is faster on an amd64 machine.

The outputs on this page come from one run on an arm64 Mac, with its own project name, ports and
subnet: `--project docs --port-base 30000 --subnet 172.31.13.0/24`. With the defaults, web
listens on port 24000, the controller on 24900, and the hosts get addresses in
`172.31.0.0/24`. Paths, times and generations differ on your machine.

## What you need

- A checkout of https://github.com/trento-project/barbecue. The fake agents are on the branch
  `fake-agents` until that branch merges into `main`.
- Docker Desktop or Docker Engine with Docker Compose. The images are `linux/amd64`. On an
  arm64 Mac, Docker Desktop runs them with emulation.
- The Rust toolchain that `rust-toolchain.toml` names. `rustup` installs it on the first
  `cargo` command.
- Network access to `registry.suse.com` and `download.opensuse.org`. The fake-host image
  installs the agent RPM 3.2.0 from the OBS project `devel:sap:trento`.
- Free disk space for the images and the build cache. A recorded run of 27 fake hosts and
  other stacks used about 4.9 GB for the containers on the Docker VM (For developers:
  `docs/evidence/import-phase2b.md`). The images and the build cache of the two Rust builds
  come on top. Run `df -h` before the first build and
  keep at least 5 GB free. If the disk fills up, Docker Desktop breaks (see
  [Troubleshooting](troubleshooting.md)).

## 1. Get barbecue and build the command line tool

Clone the repository with the branch `fake-agents`, then build the tool in the root of the
checkout:

```text
git clone --branch fake-agents https://github.com/trento-project/barbecue.git
cd barbecue
cargo build --release -p barbecue
export PATH="$PWD/target/release:$PATH"
```

Run the `barbecue` commands of this page from the checkout root, because they name the scenarios
and specs of the checkout. The tool keeps the state of each stack in `.barbecue/<project>/` of
the current folder, or in `<project>/` of the folder that `BARBECUE_STATE_DIR` names. A released
tool needs no checkout: see [Command line](cli.md#prebuilt-images).

## 2. Start the stack

```text
$ barbecue up --project docs --port-base 30000 --subnet 172.31.13.0/24 --with-server --build
barbecue: wrote <checkout>/.barbecue/docs/compose.yaml
barbecue: building the images
...
barbecue: starting the controller and the server
...
barbecue: waiting for Trento at http://127.0.0.1:30000
barbecue: pushed the agent settings to the controller
barbecue: starting the fake hosts
barbecue: waiting for 2 hosts to register
Stack barbecue-docs is up.
Trento web:  http://localhost:30000  (user admin, password in <checkout>/.barbecue/docs/admin-password)
Controller:  http://127.0.0.1:30900
  node01     172.31.13.11    a4514521-1676-55fc-85d0-27aaf69c3b91  registered
  node02     172.31.13.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
```

The `...` stand for the output of the image build and of the image pulls. This run took
7 minutes and 13 seconds, most of it for the two Rust builds under emulation.

This is what `barbecue up` did:

1. It wrote a compose file and generated passwords in `.barbecue/<project>/`. The password
   files have mode 0600 and git ignores the folder.
2. `--build` built the two images. The default project names them `barbecue/controller:local`
   and `barbecue/fakehost:rpm-3.2.0`. Another project adds its name, for example
   `barbecue/fakehost:rpm-3.2.0-docs`. Without `--build`, compose builds only the missing
   images.
3. It started the controller, PostgreSQL, RabbitMQ, web and wanda, and waited for web.
4. It logged in to web, read the API key, and gave the agent settings to the controller.
5. It started one container for each host of the scenario and waited until web listed each
   agent.

The default scenario is `scenarios/hana-scale-up`: two nodes, one Pacemaker cluster, and one
HANA database with system replication.

## 3. Look at the stack

Open the web address that `up` printed and log in as `admin`. With the defaults, that is
`http://localhost:24000` and the password is in `.barbecue/default/admin-password`. This run
used the project `docs` and port 30000, so it printed `http://localhost:30000`, and the password
is in `.barbecue/docs/admin-password`. Web shows two hosts, the cluster `hana_cluster` and the
database `PRD`.

The command line shows the same hosts:

```text
$ barbecue status --project docs
Scenario hana-scale-up (salt hana-scale-up), generation 2, unmatched calls 0
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.13.11    a4514521-1676-55fc-85d0-27aaf69c3b91  registered   passing
node02     172.31.13.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  registered   passing
```

The generation counts the changes of the model. An unmatched call is a command that the agent
ran and that no rule of barbecue answers. Zero is what you want.

## 4. Change the landscape

Make the HANA secondary take over:

```text
$ barbecue act --project docs failover
Applied failover to hana-scale-up: generation 3.
```

The controller changed the model at once. The agents report the new roles at their next
discovery. In this run, web showed node02 as the primary 8 seconds later.

The actions of a scenario are in its `actions.yaml`. [Scenarios and actions](scenarios.md)
explains how to write your own.

## 5. See what the agents ran

The controller records every command and SOAP call of the agents:

```text
$ barbecue calls --project docs --unmatched
barbecue: no calls
$ barbecue calls --project docs --host node01 | tail -3
   222 2026-11-28T22:35:33.390687972Z node01   exec dmidecode -s bios-vendor  -> dmidecode-string (0)
   224 2026-11-28T22:35:33.462906763Z node01   exec dmidecode  -> dmidecode-all (0)
   226 2026-11-28T22:35:33.54370218Z node01   exec systemd-detect-virt  -> systemd-detect-virt (0)
```

`barbecue calls` without a flag lists every call. `barbecue calls --follow` keeps printing new
calls until you press Ctrl-C.

## 6. Run the specs

A spec describes a start state, an event and the result that Trento must show:

```text
$ barbecue test --project docs specs/increment-a --junit /tmp/t10b/junit.xml
PASS Increment A failover (specs/increment-a/failover.yaml, 14.3s)
  ok      given setup: reset to hana-scale-up with salt increment-a-failover, wait for the hosts (6.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"health":"passing","name":"hana_cluster"} (0.0s)
  ok      given cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      when  act: failover (0.1s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node02"}},"name":"hana_cluster"} (8.0s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Secondary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment A registration (specs/increment-a/registration.yaml, 6.1s)
...
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 14.3s)
...
3 specs: 3 passed, 0 failed, 0 broken (34.7s)
```

Each spec resets the controller with its own salt. A salt is a text that the host identities
derive from. As a result, each spec gets new agent IDs, and the specs never share a host in
web. [Specs](specs.md) explains the format.

## 7. Watch the stack

```text
barbecue tui
```

The terminal UI shows the hosts, key values of the model, the actions and the call log. Press
Enter to apply the selected action and `q` to quit. See [Terminal UI](tui.md).

## 8. Stop the stack

```text
barbecue down
```

The containers go away. The volumes keep the Trento database, so the next `barbecue up` finds
the same hosts in web. To start from nothing, remove the volumes too:

```text
$ barbecue down --project docs --volumes
barbecue: stopping barbecue-docs
Stack barbecue-docs is down.
```

Docker Compose also prints one line for each container, volume and network that it removes.

## Run a second stack

Two stacks on one Docker host need their own project name, ports and subnet. The outputs on
this page come from such a stack:

```text
barbecue up --project docs --port-base 30000 --subnet 172.31.13.0/24 --with-server
```

The project `docs` keeps its state in `.barbecue/docs/`, and its compose project is
`barbecue-docs`. Web listens on 30000, wanda on 30001 and the controller on 30900. Give the
same `--project docs` to every later command, or set `BARBECUE_PROJECT=docs`.
