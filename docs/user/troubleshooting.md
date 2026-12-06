<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Troubleshooting

This page lists problems that users of barbecue meet, with their causes and fixes. Problems of
people who change barbecue itself are in [For developers: Testing barbecue](../dev/testing.md).

## Docker Desktop stops building after the disk was full

**Symptom.** After the disk of the Mac was full for a moment, no image builds and no container
starts. Docker answers with a read-only file system:

```text
failed to solve: write /var/lib/desktop-containerd/daemon/io.containerd.metadata.v1.bolt/meta.db: read-only file system
```

**Cause.** The Docker Desktop VM keeps its containerd metadata on a file system. If the disk
fills up, that file system turns read-only. It stays read-only after you free space. The running
containers can break too: in the recorded case, the PostgreSQL of a running stack turned
unhealthy, and web answered `{"database":"fail"}`.

**Fix.**

1. Free disk space.
2. Restart Docker Desktop. This stops every running stack.
3. Start your stacks again with `barbecue up`.

Before a large build, look at the free space with `df -h`. The build cache of Docker and the
images take several gigabytes.

## The images run slowly, or web and wanda crash, on an arm64 Mac

The fake-host image is `linux/amd64`, because Trento supports the agent on x86_64 only. All
images of the stack run as `linux/amd64`, and Docker Desktop emulates them on an arm64 Mac.

Web and wanda run on the BEAM, the Erlang virtual machine. The BEAM has a JIT (a just-in-time
compiler that turns code into machine code while it runs). Under emulation, the JIT code can
go stale, unless the BEAM maps its code once. On an arm64 Docker host, `barbecue up` gives web and wanda the variable `ERL_FLAGS=+JMsingle true`.
RabbitMQ does not get it: its image runs OTP 25, which rejects the flag and starts fine without
it.

On an amd64 host, nothing is emulated and no container gets `ERL_FLAGS`. The CI script
`scripts/ci_assert_native.sh` fails on an amd64 host with a container that sets it.

## The agent log shows the AMQP URL

The agent subscribes to the facts and the operations, and logs the URL of RabbitMQ at that
time. The URL holds the RabbitMQ password. fakehost copies the agent output to the container log and replaces
the password of every URL with `***`:

```text
$ docker compose -p barbecue-docs logs node01 node02 | grep -cE 'amqp://[^ ]*:[^*/ ][^@ ]*@'
0
$ docker compose -p barbecue-docs logs node01 | grep -E 'amqp://' | head -1
node01-1  | [agent] 2026-11-28 22:35:01 INFO Subscribing agent to the facts gathering reception service agentID=a4514521-... factsEngineService=amqp://trento:***@rabbitmq:5672
```

The first command counts the URLs with a password that is not masked. The agent ID of the
second line is shortened.

Still, do not paste agent log lines with a URL into an issue. Other tools can print the URL
without the mask.

## Errors in the agent log in the first seconds

These lines are normal right after the start (from For developers: `docs/evidence/increment-a.md`):

- One heartbeat `404` for each host. The first heartbeat reaches web before the first host
  discovery registers the host.
- One `sap_system_discovery` error with status `404` on a secondary HANA node, and
  `[:database_not_registered]` in the web log. The discovery of the secondary arrived before the
  discovery of the primary. The next discovery, 10 seconds later, registers the instance.

## A call says `barbecue: no rule for ...`

**Cause.** The agent ran a command that no rule of barbecue answers. The shim prints
`barbecue: no rule for <command>` on stderr and exits with code 127. The controller records the
call as unmatched.

**Fix.** List the unmatched calls:

```text
$ barbecue calls --project docs --unmatched
     2 2026-11-28T22:03:24.724569Z node01   exec corosync-cmapctl -b totem.token  -> NO RULE (127)
     3 2026-11-28T22:03:24.729502Z node01   exec hdbnsutil -sr_state  -> NO RULE (127)
```

These two calls came from shims that ran by hand. A real agent calls `corosync-cmapctl -b` and
`hdbnsutil -sr_state -sapcontrol=1`, and rules answer both. If a real agent makes an unmatched
call, the list is the to-do list for a new rule: see [For developers: Extend barbecue](../dev/extending.md).

## A command is slow, or fails in the agent log

**Symptom.** The log of a fake-host container has a line like this:

```text
fakehost: shim crm_mon -1 failed after 5.01s: barbecue: controller unreachable at http://127.0.0.1:30999 (no connection within 5s: error sending request for url (http://127.0.0.1:30999/v1/hosts/node01/exec): client error (Connect): tcp connect error: Connection refused (os error 61))
```

Or the log of the controller has a warning like this:

```text
slow exec on <host>: <command line> took <time>, waited <time> for the state lock, handled in <time>
```

The first line came from a shim that ran by hand on a Mac, so its error number is the one of
macOS. In a container, the number is 111.

**Cause.** Each command of the agent goes to the controller through a shim. The shim has two
budgets:

- It retries the connection for 5 seconds. This covers the time that a controller needs to
  restart. A controller that stays unreachable ends the call with exit code 1, and the shim
  writes the `fakehost: shim <command> failed after <seconds>s: <reason>` line to the log of the
  container. The reason names the cause, for example the refused connection. The agent logs only
  the exit status of a command, so this line is the only place that says why.
- Once connected, it waits up to 30 seconds for the answer. A busy controller makes a command
  slow. It does not make the command fail. The wait ends with `no answer from the controller ...
  within 30s` only when the controller does not answer at all.

A `slow exec` warning means that one command took more than 1 second in the controller. The
three times are the whole call, the wait for the state lock and the handling. A long wait for
the lock means that other commands, an action or a reset held it.

**Fix.**

- A `failed after` line with a refused connection: the controller is down or restarts. Look at it
  with `docker compose -p barbecue-<project> ps controller`, and start the stack again if it
  exited.
- A single `slow exec` line right after a reset or an action is normal: the commands of many
  agents queue behind the change.
- Many `slow exec` lines with a long handling time: the machine is overloaded, for example by
  image builds under emulation. Wait, or run fewer hosts.

## A fleet command ends with exit code 2

`act`, `set`, `reset` and `agent` wait until web shows the change, at most 50 seconds. If the
bound ends first, the command exits with 2 and names what is missing:

- `<hosts> did not apply generation <n> of the controller`: the fake host has not fetched the new
  files. The agent may be stopped, the container may be down, or the controller may be busy.
  Look at `barbecue status`.
- `web does not show these hosts with a passing heartbeat: <hosts>`: web has no host, or a host
  with another heartbeat. The agent may be stopped, or web may be slow.
- `web still lists these paused hosts: <hosts>`: (`reset` only) web removes a host only after its
  heartbeat stopped, so the reset waits for that. Raise the bound with `--wait=<timeout>`.
- `no new payload from <hosts>`: on a collector stack, the agents have not sent a new payload.
- `the controller or web did not answer`: neither answered within the bound and the grace of
  five seconds.

A command that refuses before any change exits with 1. Its message says why: an unknown action
or host, a missing parameter, a scenario that the stack does not serve. Nothing changed.

## A spec is broken, not failed

A broken spec did not run to its `then` steps. The message under the step says why. Two common
messages:

- `the stack has no Trento server: pass --server-url`: the stack is a collector stack, or it
  has no server. Start one with `barbecue up --with-server`.
- `this stack does not serve the scenario <name>, which the spec needs`: the controller reads
  scenarios from the folder of the scenario that the stack started with. Start a stack for the
  scenario of the spec with `barbecue up --scenario <folder>`.

## Web shows hosts from an earlier run

Web keeps its database in a volume. `barbecue down` keeps the volume, so the next stack finds
the hosts of the earlier one. The hosts of earlier specs stay too, because each spec registers
its own hosts. Remove the volumes to start from nothing:

```text
barbecue down --volumes
```

## The database or the broker rejects the passwords

PostgreSQL and RabbitMQ keep the first password of their volume. barbecue writes the passwords
once into `.barbecue/<project>/` and keeps them. If you delete that folder, or start the same
project from another checkout, the new passwords do not match the old volumes. Remove the
volumes of that project, then start it again:

```text
barbecue down --project <project> --volumes
```

The volumes hold only fake data.

## The controller token and the network

The controller has no TLS. `barbecue up` generates a token, and the fake hosts send it on every
request. The token protects the controller from other programs on your machine. It does not
protect the network: it travels as plain text. Anyone with the token can change the model and
read the call log.

- The published ports listen on `127.0.0.1` only.
- Never publish the controller port on another address.
- `barbecue controller` without `--token` warns that the API is unauthenticated. Use it on your
  own machine only.

## The call log records the arguments of commands

Each record of the call log holds the host, the time, the rule, the exit code and the command
line. A secret in the arguments of a command lands in the call log. No command of agent 3.2.0
passes a secret in its arguments: the API key and the AMQP URL travel in `agent.yaml`
and in HTTP headers, which the controller does not log. The CI uploads the call
log when a job fails.
