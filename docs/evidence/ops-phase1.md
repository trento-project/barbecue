<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: operations, phase 1 (lane `ops`)

This file records the live gate of the phase 1 operations. The real Trento agent 3.2.0 runs
on the two fake hosts of `hana-scale-up`. Web 3.2.0 and wanda 2.2.0 run in the same stack,
`barbecue-ops`. Nine operation specs ran twice and passed both times. They cover these
operations:

- Cluster maintenance of a resource, of a child resource and of a node.
- Cluster resource refresh.
- Crm cluster start and stop.
- Pacemaker enable and disable.
- Host reboot.

The specs of increments A, B and C passed on the same stack.

The output below is real. It holds no secrets: the passwords, the tokens and the API key stay
in `.barbecue/ops/`. This file quotes no agent log line.

## Setup

- Date: 2026-11-28. The times below are UTC. Local time is UTC+1.
- Code: branch `fake-agents-ops` at `294360e`, which merges `fake-agents` at `94b16b6`
  (`351a9de`), plus the commit that adds this file.
- Docker 29.9.3, Docker Compose v5.7.1, on an arm64 Mac. The fake hosts run as
  `linux/amd64` under emulation.
- Stack: project `ops`, port base 28000, subnet 172.31.11.0/24. The other stacks on the
  machine were not touched.
- Images: `barbecue/fakehost:rpm-3.2.0-ops` and `barbecue/controller:local-ops`, built for
  this stack. `trento-web:3.2.0`, `trento-wanda:2.2.0`, `trento-checks:1.4.0`,
  `postgres:17.5`, `rabbitmq:3.12.6-management-alpine`.
- In the fake host: `trento-agent-3.2.0-160000.1.4.x86_64`, `procps-4.0.5-160000.2.2`,
  `dbus-1-daemon-1.14.10-160000.2.2`.

```text
$ barbecue up --project ops --with-server --port-base 28000 --subnet 172.31.11.0/24 --build
...
barbecue: waiting for 2 hosts to register
Stack barbecue-ops is up.
Trento web:  http://localhost:28000  (user admin, password in .../.barbecue/ops/admin-password)
Controller:  http://127.0.0.1:28900
  node01     172.31.11.11    a4514521-1676-55fc-85d0-27aaf69c3b91  registered
  node02     172.31.11.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
```

## 1. The image

The host reboot operator runs `shutdown`, `pgrep` and `test` by name (agent v3.2.0
`hostreboot_v1.go`).

The first image had the `shutdown` shim on both paths, but no `pgrep`. The agent then got an
exec error where a real SLES host answers exit code 1. Both mean "no shutdown process". Even
so, the fake now runs the real tool: commit `1100a62` installs `procps` from the SLE_BCI
repository. After the rebuild:

```text
$ docker compose -p barbecue-ops exec -T node02 sh -c 'ls -l /usr/sbin/shutdown /usr/bin/shutdown; ...'
lrwxrwxrwx 1 root root 23 Nov 27 23:44 /usr/bin/shutdown -> /usr/local/bin/fakehost
lrwxrwxrwx 1 root root 23 Nov 27 23:44 /usr/sbin/shutdown -> /usr/local/bin/fakehost
pgrep: /usr/bin/pgrep
pkill: /usr/bin/pkill
procps-4.0.5-160000.2.2.x86_64
-rwxr-xr-x 1 root root 39152 Sep  9 13:23 /usr/bin/test

$ docker compose -p barbecue-ops exec -T node02 pgrep -a -f shutdown; echo "exit $?"
exit 1
$ docker compose -p barbecue-ops exec -T node02 ps -eo pid,args
    PID COMMAND
      1 /sbin/docker-init -- /usr/local/bin/fakehost run
      7 /usr/local/bin/fakehost run
     22 /run/rosetta/rosetta /usr/bin/dbus-daemon dbus-daemon --system --nofork --nopidfile
     23 /usr/bin/trento-agent start
```

A trap for the next person: run inside `sh -c '... pgrep -f shutdown'`, pgrep finds the shell
itself, whose command line holds the word. The agent runs pgrep directly and finds nothing,
as above.

## 2. The operation specs, twice

```text
$ barbecue test --project ops specs/operations
barbecue: running 9 specs against http://127.0.0.1:28000
barbecue: spec "Operations cluster maintenance of a child resource": Passed
barbecue: spec "Operations cluster maintenance of a node": Passed
barbecue: spec "Operations cluster maintenance of a resource": Passed
barbecue: spec "Operations cluster resource refresh": Passed
barbecue: spec "Operations crm cluster start": Passed
barbecue: spec "Operations crm cluster stop": Passed
barbecue: spec "Operations host reboot": Passed
barbecue: spec "Operations pacemaker disable": Passed
barbecue: spec "Operations pacemaker enable": Passed
9 specs: 9 passed, 0 failed, 0 broken (153.3s)

$ barbecue test --project ops specs/operations
...
9 specs: 9 passed, 0 failed, 0 broken (131.3s)
```

Every spec checks four things: the operation result (`updated`), the state that web shows
afterwards, the mutating call of the agent (`agent_called`), and `no_unmatched_calls`.

## 3. Increments A, B and C on the same stack

```text
$ barbecue test --project ops specs/increment-a specs/increment-b specs/increment-c
barbecue: spec "Increment A failover": Passed
barbecue: spec "Increment A registration": Passed
barbecue: spec "Increment A sr broken": Passed
barbecue: spec "Increment B baseline checks": Passed
barbecue: spec "Increment B corosync token drift": Passed
barbecue: spec "Increment C cluster maintenance": Passed
barbecue: spec "Increment C saptune apply": Passed
barbecue: spec "Increment C saptune change": Passed
8 specs: 8 passed, 0 failed, 0 broken (89.5s)
```

## 4. Host reboot: the heartbeat gap

First the spec stops HANA on node02, stops its cluster stack and disables pacemaker. It waits
until web shows all three. Then it requests `reboot` on node02. The steps after it:

```text
round 1:
  ok      then  operation: {"result":"updated","target":{"host":"node02"}} (2.0s)
  ok      then  agent_called: {"args_contain":["-r +1"],"command":"shutdown","host":"node02"} (0.0s)
  ok      then  host: {"heartbeat":"critical","name":"node02"} (16.1s)
  ok      then  host: {"heartbeat":"passing","name":"node02"} (24.2s)
  ok      then  host: {"heartbeat":"passing","name":"node01"} (0.0s)
round 2:
  ok      then  host: {"heartbeat":"critical","name":"node02"} (14.1s)
  ok      then  host: {"heartbeat":"passing","name":"node02"} (26.2s)
```

The times come from three sources:

- The call log gives the COMMIT (`barbecue calls --project ops --json`).
- fakehost's own log lines give the agent stop and start (`docker logs -t`, only the
  `[fakehost]` lines).
- A script polled web's `GET /api/v1/hosts` every 2 s for the hosts of the running spec.

```text
Event (UTC)                                               Round 1                Round 2
shutdown -r +1 ... answered (rule shutdown-reboot, exit 0) 23:47:24.04            23:50:25.95
fakehost: agent.running is false, stopping the agent       23:47:34.06 (+10.0 s)  23:50:35.97 (+10.0 s)
web shows node02 critical, first poll                      23:47:41    (+17 s)    23:50:40    (+14 s)
fakehost: agent.running is true, starting the agent        23:48:04.06 (+40.0 s)  23:51:05.97 (+40.0 s)
web shows node02 passing, first poll                       23:48:06    (+42 s)    23:51:07    (+41 s)
```

node01 stayed `passing` all the time. The script also showed both hosts `critical` once, at
23:50:13, right after the reset of round 2. Those were the hosts of round 1 with the same
IDs, whose agents had stopped at the next reset. Their new agents came up 2 s later.

The `VERIFY` phase runs `test -f /run/systemd/shutdown/scheduled`. It reads the file that
fakehost writes after the long poll wakes. In both rounds the operation ended `updated`, and
the call log holds no `shutdown -c` (the rollback). So the first `VERIFY` found the file both
times, and I added no fix for the race.

```text
2026-11-27T23:47:24.044266503Z node02 Exec shutdown -r +1 Host reboot scheduled by automation shutdown-reboot 0
2026-11-27T23:50:25.95455242Z node02 Exec shutdown -r +1 Host reboot scheduled by automation shutdown-reboot 0
```

## 5. Maintenance of a child resource

Web 3.2.0 offers the maintenance operation on the child rows of a clone. The spec
`cluster-maintenance-child-resource.yaml` passed in both rounds and once more alone.

To show the state in between, a throwaway spec (not in the repository) only turned
maintenance on for `rsc_SAPHana_PRD_HDB00`. Then `GET /api/v2/clusters` showed this for its
cluster. Both instances are unmanaged, while the clone and the topology clone stay managed:

```text
cluster 75b3c0aa-0472-5ee3-a834-7ab60299b0ec hana_cluster maintenance_mode False
   rsc_SAPHana_PRD_HDB00 node node01 role Promoted managed False | parent msl_SAPHana_PRD_HDB00 managed True
   rsc_SAPHana_PRD_HDB00 node node02 role Unpromoted managed False | parent msl_SAPHana_PRD_HDB00 managed True
   rsc_SAPHanaTopology_PRD_HDB00 node node01 role Started managed True | parent cln_SAPHanaTopology_PRD_HDB00 managed True
   rsc_SAPHanaTopology_PRD_HDB00 node node02 role Started managed True | parent cln_SAPHanaTopology_PRD_HDB00 managed True
```

After the committed spec ran again (on, then off), its cluster showed the child managed:

```text
cluster 7467046b-b387-5194-b1f8-ea8ad4afbcb8 updated_at 2026-11-27T23:54:36.458938Z
   rsc_SAPHana_PRD_HDB00 node node01 managed True
   rsc_SAPHana_PRD_HDB00 node node02 managed True
```

## 6. Unmatched calls

```text
$ barbecue calls --project ops --unmatched
   115 2026-11-27T23:44:04.530875549Z node01   exec rpm -qf   -> NO RULE (127)
```

The only unmatched call came from me, not from the agent. My first image check ran
`rpm -qf "$(command -v pgrep)"` while pgrep was missing. So the rpm shim got `rpm -qf ""`.
It happened before any spec ran. The call log then held 4913 calls, with no deferred-effect
failure (kind `Effect`).

## 7. Teardown

After the runs, I brought the stack down with its volumes and removed the two `-ops` images.
No container, volume, network or image of the stack is left.

```text
$ barbecue down --project ops --volumes
...
 Volume barbecue-ops_checks Removed
 Volume barbecue-ops_rabbitmq-data Removed
 Volume barbecue-ops_postgres-data Removed
 Network barbecue-ops_barbecue Removed
Stack barbecue-ops is down.
$ docker rmi barbecue/fakehost:rpm-3.2.0-ops barbecue/controller:local-ops
...
Untagged: barbecue/controller:local-ops
```

## 8. After the merge of the checks lane

Commit `503ee25` merges `fake-agents` at `afd50ea` (the checks lane). The merge changes the
file removal of fakehost: it now removes only the files that fakehost created. A file that
was there before its first write, such as the image's `/etc/passwd`, stays. The image also
gains the account copy and the sudo, sysctl and df shims. So I rebuilt the stack and ran the
operation specs once more:

```text
$ barbecue up --project ops --with-server --port-base 28000 --subnet 172.31.11.0/24 --build
...
Stack barbecue-ops is up.
$ docker compose -p barbecue-ops exec -T node02 sh -c 'ls -l ...; command -v pgrep; ls /usr/lib/barbecue/accounts'
lrwxrwxrwx/usr/bin/df -> /usr/local/bin/fakehost
lrwxrwxrwx/usr/bin/shutdown -> /usr/local/bin/fakehost
lrwxrwxrwx/usr/bin/sudo -> /usr/local/bin/fakehost
lrwxrwxrwx/usr/sbin/shutdown -> /usr/local/bin/fakehost
/usr/bin/pgrep
group
passwd
shadow
$ barbecue test --project ops specs/operations
barbecue: spec "Operations cluster maintenance of a child resource": Passed
barbecue: spec "Operations cluster maintenance of a node": Passed
barbecue: spec "Operations cluster maintenance of a resource": Passed
barbecue: spec "Operations cluster resource refresh": Passed
barbecue: spec "Operations crm cluster start": Passed
barbecue: spec "Operations crm cluster stop": Passed
barbecue: spec "Operations host reboot": Passed
barbecue: spec "Operations pacemaker disable": Passed
barbecue: spec "Operations pacemaker enable": Passed
9 specs: 9 passed, 0 failed, 0 broken (161.4s)
```

The host reboot of this run:

```text
2026-11-28T00:08:42.311592386Z node02 shutdown -r +1 Host reboot scheduled by automation shutdown-reboot 0
2026-11-28T00:08:52.337630960Z [fakehost] agent.running is false, stopping the agent
2026-11-28T00:09:22.353517210Z [fakehost] agent.running is true, starting the agent
  then host: {"heartbeat":"critical","name":"node02"} (16.1s)
```

After the specs, node02 had no scheduled file left, and its `/etc/passwd` still held the
image accounts:

```text
$ docker compose -p barbecue-ops exec -T node02 sh -c 'ls -la /run/systemd/shutdown/; wc -l /etc/passwd; grep -c messagebus /etc/passwd'
total 8
drwxr-xr-x 2 root root 4096 Nov 28 00:08 .
drwxr-xr-x 3 root root 4096 Nov 28 00:08 ..
5 /etc/passwd
1
$ barbecue calls --project ops --unmatched
barbecue: no calls
```

The call log held 1409 calls and no deferred-effect failure. Then I brought the stack down
with its volumes and removed the two `-ops` images again.
