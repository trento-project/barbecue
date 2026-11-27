<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: live gate 1 (the merged base in containers)

This file records the first container run of commit `7c7d959`. That commit merges
increments A, B and C, the terminal UI, checks lane phase 1, import lane phase 1 and the
model lane. Docker
Desktop had broken after the disk filled up, so none of this had run in containers before.

The output below is real. It holds no secrets. Passwords, tokens and the AMQP URL stay in
`.barbecue/<project>/`, and the commands print only file paths.

## Setup

- Date: 2026-11-27. Branch `fake-agents-live`, base `7c7d959`, plus the fix `eeb7194`.
- Docker Desktop 29.9.3 on an arm64 Mac, Docker Compose 5.7.1. Every image runs as
  `linux/amd64`. Docker Desktop emulates it with Rosetta (`/run/rosetta/rosetta` shows in
  the process list of a fake host). Web and wanda get `ERL_FLAGS=+JMsingle true`.
- A prune removed the images and the build cache before this run, so the first build was a
  full one.
- The CLI ran from the worktree, so the stack state is in `.barbecue/default/` of the
  worktree, not of the main checkout.

## 0. Start from nothing

The volumes of `barbecue-default` held a Trento database and broker data with the passwords
of the main checkout's `.barbecue/default/`. The worktree generates new passwords, and the
postgres and rabbitmq images keep the first password of a volume. So I removed the three
volumes of that stack (fake data only) before the first start:

```text
$ docker volume rm barbecue-default_checks barbecue-default_postgres-data barbecue-default_rabbitmq-data
barbecue-default_checks
barbecue-default_postgres-data
barbecue-default_rabbitmq-data
```

## 1. The stack: `barbecue up --with-server --build`

The full build took 5 min 20 s: about 2 min for each Rust build under emulation, and the
pinned agent RPM. One OBS mirror dropped the connection during the RPM download, and zypper
took the next mirror.

```text
$ barbecue up --with-server --build
barbecue: wrote /Volumes/workspace/barbecue-wt/live/.barbecue/default/compose.yaml
barbecue: building the images
barbecue: starting the controller and the server
barbecue: waiting for Trento at http://127.0.0.1:24000
barbecue: pushed the agent settings to the controller
barbecue: starting the fake hosts
barbecue: waiting for 2 hosts to register
Stack barbecue-default is up.
Trento web:  http://localhost:24000  (user admin, password in /Volumes/workspace/barbecue-wt/live/.barbecue/default/admin-password)
Controller:  http://127.0.0.1:24900
  node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered
  node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
[exit 0, 5:20 total]

$ docker compose -p barbecue-default ps -a
SERVICE      IMAGE                                          STATE     PORTS
checks       registry.suse.com/trento/trento-checks:1.4.0   exited
controller   barbecue/controller:local                      running   127.0.0.1:24900->24900/tcp
node01       barbecue/fakehost:rpm-3.2.0                    running
node02       barbecue/fakehost:rpm-3.2.0                    running
postgres     registry.suse.com/suse/postgres:17.5           running   5432/tcp
rabbitmq     docker.io/rabbitmq:3.12.6-management-alpine    running   4369/tcp, 5671-5672/tcp, 15671-15672/tcp, 15691-15692/tcp, 25672/tcp
wanda        registry.suse.com/trento/trento-wanda:2.2.0    running   127.0.0.1:24001->4000/tcp
web          registry.suse.com/trento/trento-web:3.2.0      running   127.0.0.1:24000->4000/tcp

$ barbecue status
Scenario hana-scale-up (salt hana-scale-up), generation 2, unmatched calls 0
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered   passing
node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered   passing

$ barbecue calls --unmatched
barbecue: no calls

$ barbecue trento get /api/v1/hosts    (one line per host)
node01 a4514521-1676-55fc-85d0-27aaf69c3b91 heartbeat=passing agent=3.2.0 provider=kvm ips=['172.31.0.11'] cluster=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f
node02 48551a7b-a68b-5e96-a07d-ad3ef3255351 heartbeat=passing agent=3.2.0 provider=kvm ips=['172.31.0.12'] cluster=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f
```

Gate: both hosts register, and both heartbeats pass.

The agent logs hold only the known first-second errors: one heartbeat `404` per host before
the first host discovery, and one SAP system discovery `404` on node02 (see
`increment-a.md`, section 6). The `Error initializing dbus` lines of the earlier increments
are gone, because fakehost now serves systemd on D-Bus.

## 2. Specs on the mirrored model

```text
$ barbecue test specs/increment-a specs/increment-b specs/increment-c --junit junit.xml   # run 1
PASS Increment A failover (specs/increment-a/failover.yaml, 12.3s)
PASS Increment A registration (specs/increment-a/registration.yaml, 6.1s)
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 12.3s)
PASS Increment B baseline checks (specs/increment-b/baseline.yaml, 8.6s)
PASS Increment B corosync token drift (specs/increment-b/drift.yaml, 10.4s)
PASS Increment C cluster maintenance (specs/increment-c/cluster-maintenance.yaml, 10.3s)
PASS Increment C saptune apply (specs/increment-c/saptune-apply.yaml, 14.4s)
PASS Increment C saptune change (specs/increment-c/saptune-change.yaml, 14.4s)
8 specs: 8 passed, 0 failed, 0 broken (88.9s)
[exit 0]

$ barbecue test specs/increment-a specs/increment-b specs/increment-c   # run 2, same salts
...
8 specs: 8 passed, 0 failed, 0 broken (72.5s)
[exit 0]
```

Gate: all pass, exit 0. (The step lines are left out. They match `increment-c.md`,
section 5.)

A third run, after the checks and import checks below, had one broken spec:

```text
$ barbecue test specs/increment-a specs/increment-b specs/increment-c   # run 3
PASS Increment A failover (specs/increment-a/failover.yaml, 14.4s)
PASS Increment A registration (specs/increment-a/registration.yaml, 2.1s)
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 14.4s)
PASS Increment B baseline checks (specs/increment-b/baseline.yaml, 4.4s)
BROKEN Increment B corosync token drift (specs/increment-b/drift.yaml, 2.3s)
  ok      given setup: reset to hana-scale-up with salt increment-b-corosync-token-drift, wait for the hosts (2.2s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"name":"hana_cluster","provider":"kvm"} (0.0s)
  ok      given select_checks: {"checks":["156F64","A1244C","6E9B82","822E47","0B6DB2","68626E","B089BE","205AF7","3A59DC","3AD734"],"cluster":"hana_cluster"} (0.0s)
  BROKEN  given start_checks: {"cluster":"hana_cluster"} (0.0s)
          POST /api/v1/clusters/7e791833-d7c7-5b4e-bc45-95cb1b3406e6/checks/request_execution: 422 Unprocessable Entity: {"errors":[{"title":"Unprocessable Entity","detail":"No checks were selected for the target."}]}
PASS Increment C cluster maintenance (specs/increment-c/cluster-maintenance.yaml, 10.5s)
PASS Increment C saptune apply (specs/increment-c/saptune-apply.yaml, 17.6s)
PASS Increment C saptune change (specs/increment-c/saptune-change.yaml, 15.1s)
8 specs: 7 passed, 0 failed, 1 broken (80.7s)
[exit 2]

$ for i in 1 2 3 4 5 6; do barbecue test specs/increment-b; done
run 1 exit=0 PASS PASS
run 2 exit=0 PASS PASS
run 3 exit=0 PASS PASS
run 4 exit=0 PASS PASS
run 5 exit=0 PASS PASS
run 6 exit=0 PASS PASS
```

The cause is a race between the runner and web, not a container problem. Web 3.2.0
`Trento.Clusters.select_checks/2` dispatches `SelectChecks` with the default (eventual)
consistency, and `request_checks_execution/1` reads `selected_checks` from the cluster read
model. The runner sends `start_checks` right after the `select_checks` answer. When the
projector is slower than that, web answers 422. It happened in 1 of 9 drift runs. The
baseline spec has the same `select_checks` then `start_checks` order. Commit `29ed20c`
fixes this in the runner (section 8).

## 3. Checks lane phase 1 in a container

### rpm through the shim

```text
$ docker compose -p barbecue-default exec -T node01 /usr/bin/rpm -q --qf $'VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n' pacemaker
VERSION=2.1.10+20250718.fdf796ebc8
INSTALLTIME=1767225600
---
[exit 0]
$ ... exec -T node01 /usr/bin/rpm -q --qf <same> SAPHanaSR
package SAPHanaSR is not installed
[exit 1]
$ ... exec -T node01 /usr/bin/rpm -qa
barbecue: no rule for rpm -qa
[exit 127]
$ ... exec -T node01 ls -l /usr/bin/rpm /usr/lib/barbecue/rpm.real
lrwxrwxrwx 1 root root    23 Nov 27 22:20 /usr/bin/rpm -> /usr/local/bin/fakehost
-rwxr-xr-x 1 root root 19112 Aug 26 18:13 /usr/lib/barbecue/rpm.real
$ ... exec -T node01 /usr/lib/barbecue/rpm.real -q trento-agent
trento-agent-3.2.0-160000.1.4.x86_64
$ ... exec -T node01 zypper --terse versioncmp 2.1.10+20250718.fdf796ebc8 2.1.7
1
[exit 11]
```

`rpm.real` is there for people who debug the image. No code calls it: only a test and a doc
comment name it. The real `zypper --terse versioncmp` works without `/usr/bin/rpm`.

### The gatherers

```text
$ ... exec -T node01 trento-agent facts gather --gatherer package_version --argument pacemaker
INFO Gathered fact gatherer=package_version argument=pacemaker
Value:
[
  #{
    "version": "2.1.10+20250718.fdf796ebc8"
  }
]
[exit 0]

$ ... exec -T node01 trento-agent facts gather --gatherer systemd@v2 --argument pacemaker.service
INFO Gathered fact gatherer=systemd@v2 argument=pacemaker.service
Value:
#{
  "active_state": "active",
  "description": "Pacemaker High Availability Cluster Manager",
  "id": "pacemaker.service",
  "load_state": "loaded",
  "need_daemon_reload": false,
  "unit_file_preset": "disabled",
  "unit_file_state": "enabled"
}
[exit 0]

$ ... exec -T node01 trento-agent facts gather --gatherer systemd@v1 --argument pacemaker
ERROR fact gathering error: systemd-list-units-error - error getting unit states: barbecue: no rule for @systemd ListUnitsByNames pacemaker.service
[exit 1]
```

(`package_version@v1` gives the same value as `package_version`. The agent log header lines
are left out.) The systemd gatherer is `systemd`: v1 calls `ListUnitsByNames`, v2 reads the
unit properties (`GetAll`). The rules have no `ListUnitsByNames` yet, so v1 fails with the
"no rule" message, as designed.

### The list calls on D-Bus

The rules do not answer `ListJobs`, `ListUnits` or `ListUnitsByNames` yet. To check the
success replies against the real agent, I added a temporary rules file with fixed answers:
`templates/rules/zz-l1-probe.yaml`. I reset the controller and ran the agent. Then I removed
the file and reset again. The file was never committed.

```yaml
commands:
  - id: l1-probe-list-jobs
    command: "@systemd"
    args: { exact: ["ListJobs"] }
    stdout: "Id=7\nUnit=sbd.service\nJobType=start\nState=waiting\n"
  - id: l1-probe-list-units
    command: "@systemd"
    args: { exact: ["ListUnits"] }
    stdout: "Name=sshd.service\nDescription=OpenSSH Daemon\nLoadState=loaded\nActiveState=active\nSubState=running\n\nName=shutdown.timer\nDescription=Shutdown at a given time\nLoadState=loaded\nActiveState=active\nSubState=waiting\n"
  - id: l1-probe-list-units-by-names
    command: "@systemd"
    args: { regex: '^ListUnitsByNames ' }
    stdout: "Name=pacemaker.service\nDescription=Pacemaker High Availability Cluster Manager\nLoadState=loaded\nActiveState=active\nSubState=running\n"
```

```text
$ ... exec -T node01 trento-agent facts gather --gatherer systemd@v1 --argument pacemaker
INFO Gathered fact gatherer=systemd@v1 argument=pacemaker
Value:
"active"
[exit 0]

$ ... exec -T node01 trento-agent operator run --operator hostreboot --arguments '{}'
INFO Executor.Run phase=PLAN event=BEGIN operation_id= operator_name=hostreboot
INFO Executor.Run phase=PLAN event=SUCCESS diff=map[after:{"scheduled":true} before:{"scheduled":true}] operation_id= operator_name=hostreboot
INFO Operation succeeded phase=PLAN diff={"after":"{\"scheduled\":true}","before":"{\"scheduled\":true}"}
[exit 0]

$ barbecue calls --host node01    (the D-Bus lines)
  2347 ... node01   exec @systemd ListUnitsByNames pacemaker.service  -> l1-probe-list-units-by-names (0)
  2407 ... node01   exec @systemd ListJobs  -> l1-probe-list-jobs (0)
  2408 ... node01   exec @systemd ListUnits  -> l1-probe-list-units (0)
```

The `hostreboot` plan reads `ListJobs` first: one job, `sbd.service`, so no reboot job.
Then it reads `ListUnits`, which has an active `shutdown.timer`. So the plan decides that a
reboot is already scheduled, and it never runs `shutdown`. All three list replies decode in the agent's go-systemd client.

### dbus-daemon in the fake host

`ps` is not in the image, so the list comes from `/proc`:

```text
$ ... exec -T node01 sh -c '<user, pid and command line of each process from /proc>'
root 1 /sbin/docker-init -- /usr/local/bin/fakehost run
root 7 /usr/local/bin/fakehost run
messagebus 22 /run/rosetta/rosetta /usr/bin/dbus-daemon dbus-daemon --system --nofork --nopidfile
root 3860 /usr/bin/trento-agent start
$ ... exec -T node01 getent passwd messagebus
messagebus:x:499:499:User for D-Bus:/run/dbus:/usr/sbin/nologin
$ ... exec -T node01 cat /etc/dbus-1/system.d/org.freedesktop.systemd1.conf
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<!-- Written by barbecue fakehost: it serves org.freedesktop.systemd1. -->
<busconfig>
  <policy user="root">
    <allow own="org.freedesktop.systemd1"/>
    <allow send_destination="org.freedesktop.systemd1"/>
  </policy>
</busconfig>
$ ... exec -T node01 ls -l /run/dbus/
srwxrwxrwx 1 root root 0 Nov 27 22:22 system_bus_socket
$ ... exec -T node01 /usr/lib/barbecue/rpm.real -q dbus-1-daemon dbus-1-common iproute2
dbus-1-daemon-1.14.10-160000.2.2.x86_64
dbus-1-common-1.14.10-160000.2.2.noarch
iproute2-6.12-160000.4.1.x86_64
```

dbus-daemon runs as `messagebus` with the system bus config and fakehost's policy. The agent
PID is high because each controller reset with a new salt restarts the agent.

### The coverage matrix

The first run failed at the catalog copy:

```text
$ barbecue coverage --checks-image registry.suse.com/trento/trento-checks:1.4.0
barbecue: docker cp <container>:/usr/share/trento/checks/. /var/folders/.../barbecue-checks-jkPF5I failed: Error response from daemon: Could not find the file /usr/share/trento/checks/. in container <container>
[exit 2]

$ docker run --rm --platform linux/amd64 --entrypoint cat registry.suse.com/trento/trento-checks:1.4.0 /usr/bin/trento-install-checks
checks_target="/usr/share/trento/checks"
checks_virtualroot="/virtualroot/${checks_target}"
...
install -p -m 0644 "$checks_virtualroot"/* "$checks_target" || exit $?
```

The image keeps its catalog in `/virtualroot/usr/share/trento/checks`. The entrypoint copies
it to `/usr/share/trento/checks`, the folder that wanda reads, and that folder does not exist
in the image itself. Commit `eeb7194` reads the catalog from the virtual root, with a test.
After the fix:

```text
$ barbecue coverage --checks-image registry.suse.com/trento/trento-checks:1.4.0
barbecue: 148 checks, hosts node01 node02, compose project barbecue-default
barbecue: node01: gathering 78 facts
barbecue: node02: gathering 78 facts
CHECK   HOST    GATHERERS                                         OK  ERRORS  FIRST ERROR
00081D  node01  corosync-cmapctl@v1                               1   0
00081D  node02  corosync-cmapctl@v1                               1   0
0AA227  node01  ascsers_cluster@v1,cibadmin@v1                    2   0
0AA227  node02  ascsers_cluster@v1,cibadmin@v1                    2   0
0B0F87  node01  package_version@v1                                0   1       installed_saphanasr_version: fact gathering error: package-version-rpm-cmd-error - error while fetching package versi...
...
FB95CD  node02  systemd@v2                                        1   0
116 of 148 checks have a host with zero gathering errors
[exit 1, 20 s]
```

`--json` gives `{"checks": 148, "covered": 116, "uncovered": 32}` and 296 rows. The 64 rows
with an error, grouped by their first error:

```text
  12 sap-profiles-file-system-error - open /sapmnt/PRD/profile: no such file or directory
  40 package-version-rpm-cmd-error - package <name> is not installed
     (sbd 6, SAPHanaSR 4, SAPHanaSR-angi 4, python3 4, SLES_SAP-release 4, corosync 4,
      supportutils-plugin-ha-sap 2, patterns-sap-nw 2, sap-suse-cluster-connector 2,
      sapstartsrv-resource-agents 2, systemd 2, resource-agents 2, ...)
   6 saptune-cmd-error - error executing saptune command: unexpected end of JSON input
   4 fstab-file-error - open /etc/fstab: no such file or directory
   2 verify-password-shadow-error - Error getting hash: exit status 1
   2 saphostctrl-cmd-error - exit status 1
```

These come from the model and the rules, which the checks lane fills in phase 2. A gatherer
that exits 0 with "No value gathered" still counts as ok here (C1 concern 8), so 116 is an
upper bound.

## 4. Import lane phase 1 in a container

A second stack in collector mode. It uses a copy of `hana-scale-up` in
`/tmp/l1/scenarios/hana-azure`, because the CLI has no patch command and the controller API
needs the token: node02 is an Azure VM with the metadata document of the photofinish fixture
(`cloud: {provider: azure, metadata: {/metadata/instance: <document>}}`), and node01 has one
extra address (`network: {addresses: ["10.70.1.13/24"]}`).

```text
$ barbecue up --project collect --collector --port-base 26000 --subnet 172.31.9.0/24 \
    --scenario /tmp/l1/scenarios/hana-azure --templates templates --build
barbecue: wrote /Volumes/workspace/barbecue-wt/live/.barbecue/collect/compose.yaml
barbecue: building the images
barbecue: starting the controller and RabbitMQ
barbecue: pushed the collector settings to the controller
barbecue: starting the fake hosts
barbecue: waiting for a host discovery of 2 hosts
Stack barbecue-collect is up in collector mode.
Controller:  http://127.0.0.1:26900
  node01     172.31.9.11     09a8b413-dd71-554f-a2d6-14a4f5e9b4dd  collected
  node02     172.31.9.12     ebd759da-6ef9-59f4-b876-e43e7cf335d6  collected
[exit 0, 4:05 total]
```

### Extra addresses, NET_ADMIN and the interface name

```text
$ docker compose -p barbecue-collect exec -T node01 ip -brief addr
lo               UNKNOWN        127.0.0.1/8 ::1/128
tunl0@NONE       DOWN
gre0@NONE        DOWN
gretap0@NONE     DOWN
erspan0@NONE     DOWN
ip_vti0@NONE     DOWN
ip6_vti0@NONE    DOWN
sit0@NONE        DOWN
ip6tnl0@NONE     DOWN
ip6gre0@NONE     DOWN
eth0@if58        UP             172.31.9.11/24 10.70.1.13/24
$ ... exec -T node02 ip -brief addr
...
eth0@if57        UP             172.31.9.12/24
$ ... exec -T node01 sh -c 'ip route show table local | grep 169.254'
local 169.254.169.254 dev lo scope host
$ docker inspect barbecue-collect-node01-1 --format '{{.HostConfig.CapAdd}}'
[CAP_NET_ADMIN]
```

fakehost added the model address to `eth0` and routed the metadata address to `lo` without
an address on `lo`. The tunnel interfaces come from the Docker Desktop kernel. They have no
address, so the host discovery does not report them.

### Cloud metadata from the model

```text
$ ... exec -T node02 curl -s -H 'Metadata: True' 'http://169.254.169.254/metadata/instance?api-version=2021-02-01&format=json'   (name, vmSize, privateIpAddress)
vmangi02 Standard_E4s_v3 ['10.70.1.5']
$ ... exec -T node02 curl -s -o /dev/null -w '%{http_code}\n' 'http://169.254.169.254/metadata/instance?api-version=2021-02-01&format=json'   (no Metadata header)
404
$ ... exec -T node01 curl -s -w ' %{http_code}\n' -H 'Metadata: True' 'http://169.254.169.254/metadata/instance?api-version=2021-02-01&format=json'
barbecue: no metadata for GET /metadata/instance on node01 404
$ ... exec -T node02 getent hosts metadata.google.internal
169.254.169.254 metadata.google.internal

$ docker compose -p barbecue-collect logs node01 node02 | grep cloud_discovery   (one line each)
node02-1  | [agent] 2026-11-27 22:34:35 INFO Discovery tick completed id=cloud_discovery output=Cloud provider azure discovered
node01-1  | [agent] 2026-11-27 22:35:16 INFO Discovery tick completed id=cloud_discovery output=Cloud provider kvm discovered
```

The agent's cloud discovery on node02 found Azure and read the document. The round trip
below shows that its payload equals the fixture except for one key.

### The agents post to the collector

`GET /v1/collected` needs the controller token, and the lane rules keep `.barbecue/` out of
my hands, so I read it through the CLI: `barbecue roundtrip` reads `/v1/collected`. A probe
fixture with one near-empty payload per host and discovery type makes it wait for all 12:

```text
$ barbecue roundtrip --project collect --fixture /tmp/l1/probe-fixture --wait 60s
barbecue: waiting for 12 payloads of 2 hosts
node01 cloud_discovery: equal (09a8b413-dd71-554f-a2d6-14a4f5e9b4dd_cloud_discovery.json)
node01 ha_cluster_discovery: equal (09a8b413-dd71-554f-a2d6-14a4f5e9b4dd_ha_cluster_discovery.json)
node01 host_discovery: equal (09a8b413-dd71-554f-a2d6-14a4f5e9b4dd_host_discovery.json)
node01 sap_system_discovery: 1 difference (09a8b413-dd71-554f-a2d6-14a4f5e9b4dd_sap_system_discovery.json)
  $: fixture {}, collected [{"DBAddress":"","Databases":[{"Active":"yes","Container":"","Database":"PRD","Group":"","GroupId":"","Host":"node01"...
node01 saptune_discovery: equal (09a8b413-dd71-554f-a2d6-14a4f5e9b4dd_saptune_discovery.json)
node01 subscription_discovery: 1 difference (09a8b413-dd71-554f-a2d6-14a4f5e9b4dd_subscription_discovery.json)
  $: fixture {}, collected [{"arch":"x86_64","expires_at":"2031-01-15 09:00:00 UTC","identifier":"SLES_SAP","starts_at":"2026-01-15 09:00:00 UTC...
node02 cloud_discovery: equal (ebd759da-6ef9-59f4-b876-e43e7cf335d6_cloud_discovery.json)
node02 ha_cluster_discovery: equal (ebd759da-6ef9-59f4-b876-e43e7cf335d6_ha_cluster_discovery.json)
node02 host_discovery: equal (ebd759da-6ef9-59f4-b876-e43e7cf335d6_host_discovery.json)
node02 sap_system_discovery: 1 difference (ebd759da-6ef9-59f4-b876-e43e7cf335d6_sap_system_discovery.json)
  $: fixture {}, collected [{"DBAddress":"","Databases":[{"Active":"yes","Container":"","Database":"PRD","Group":"","GroupId":"","Host":"node02"...
node02 saptune_discovery: equal (ebd759da-6ef9-59f4-b876-e43e7cf335d6_saptune_discovery.json)
node02 subscription_discovery: 1 difference (ebd759da-6ef9-59f4-b876-e43e7cf335d6_subscription_discovery.json)
  $: fixture {}, collected [{"arch":"x86_64","expires_at":"2031-01-15 09:00:00 UTC","identifier":"SLES_SAP","starts_at":"2026-01-15 09:00:00 UTC...
4 differences in 4 of 12 payloads
[exit 1]
```

Every host sent all six discovery types. Here, "equal" means only that the collected object
has every key of the empty fixture object.

### Round trip against the photofinish fixture

The fixture is a copy of `crates/barbecue/tests/fixtures/photofinish/hana-scale-up-angi` with
the host names `vmangi01` and `vmangi02` changed to `node01` and `node02` in the two
host discoveries:

```text
$ barbecue roundtrip --project collect --fixture /tmp/l1/fixture
barbecue: waiting for 5 payloads of 2 hosts
node01 host_discovery: 7 differences (851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json)
  $.fully_qualified_domain_name: fixture "vmangi01", collected "node01"
  $.ip_addresses[2]: fixture "10.70.1.4", collected "10.70.1.13"
  $.ip_addresses[3]: fixture "10.70.1.13", collected missing
  $.ip_addresses[4]: fixture "f62a:7172:570f:a509:6475", collected missing
  $.netmasks[3]: fixture "24", collected missing
  $.netmasks[4]: fixture "64", collected missing
  $.os_version: fixture "15-SP5", collected "16.0"
node02 cloud_discovery: 1 difference (4b67842f-ccf7-46a4-a344-9e918648b117_cloud_discovery.json)
  $.Metadata.compute.tags: fixture "", collected missing
node02 ha_cluster_discovery: 213 differences (4b67842f-ccf7-46a4-a344-9e918648b117_ha_cluster_discovery.json)
  $.Cib.Configuration.CrmConfig.ClusterProperties[1].Value: fixture "2.1.5+20221208.a3f44794f-150500.6.14.4-2.1.5+20221208.a3f44794f", collected "2.1.10+20250718.fdf796ebc8-150700.7.9.1-2.1.10+20250718.fdf796ebc8"
  $.Cib.Configuration.CrmConfig.ClusterProperties[3].Value: fixture "hana_angi", collected "hana_cluster"
  ...
node02 host_discovery: 6 differences (4b67842f-ccf7-46a4-a344-9e918648b117_host_discovery.json)
  $.fully_qualified_domain_name: fixture "vmangi02", collected "node02"
  $.ip_addresses[2]: fixture "10.70.1.5", collected missing
  $.ip_addresses[3]: fixture "82ef:e867:1dcc:8e1a:50a6", collected missing
  $.netmasks[2]: fixture "24", collected missing
  $.netmasks[3]: fixture "64", collected missing
  $.os_version: fixture "15-SP5", collected "16.0"
node02 saptune_discovery: 46 differences (4b67842f-ccf7-46a4-a344-9e918648b117_saptune_discovery.json)
  $.status.messages[0]: fixture {"message":"sysctl.go:75: Parameter 'fs.aio-max-nr' additional defined in the following sysctl config file /usr/lib/s..., collected missing
  ...
  $.status.pid: fixture 1892, collected 6593
273 differences in 5 of 5 payloads
[exit 1]

$ barbecue roundtrip --project collect --fixture /tmp/l1/fixture --json   (summary)
keys ['differences', 'payloads'] differences 273
node01 host_discovery 851a4dd3 differences 7 first {"path": "$.fully_qualified_domain_name", "fixture": "vmangi01", "collected": "node01"}
node02 cloud_discovery 4b67842f differences 1 first {"path": "$.Metadata.compute.tags", "fixture": "", "collected": null}
node02 ha_cluster_discovery 4b67842f differences 213 first {"path": "$.Cib.Configuration.CrmConfig.ClusterProperties[1].Value", ...}
node02 host_discovery 4b67842f differences 6 first {"path": "$.fully_qualified_domain_name", ...}
node02 saptune_discovery 4b67842f differences 46 first {"path": "$.status.messages[0]", ...}
```

The format and the exit code (1 for differences) match `import-phase1.md`. The stack address
and its netmask are gone from the collected side, as the `stack_address` rule says. The
differences are expected: the model is `hana-scale-up`, not the ANGI fixture.

### Down

```text
$ barbecue down --project collect --volumes
...
 Volume barbecue-collect_rabbitmq-data Removed
 Network barbecue-collect_barbecue Removed
Stack barbecue-collect is down.
$ docker rmi barbecue/controller:local-collect barbecue/fakehost:rpm-3.2.0-collect
```

## 5. Fix forward

| Commit | What | Test |
|---|---|---|
| `eeb7194` | `barbecue coverage --checks-image` reads `/virtualroot/usr/share/trento/checks` | `the_catalog_of_a_checks_image_comes_from_its_virtual_root`: RED with `left: "c0ffee:/usr/share/trento/checks/."`, GREEN after the fix |
| `29ed20c` | The runner waits for web to store the check selection, and `start_checks` retries web's "no checks selected" 422 | Section 8 |

No other failure came from container behaviour. `29ed20c` is a runner fix that the
coordinator asked for after the first report.

## 6. Findings for the lanes

1. **Spec runner: `select_checks` then `start_checks` races web.** See section 2. Web
   projects the selection after it answers, so `request_execution` can see an empty
   selection and answer 422. Fixed in `29ed20c` (section 8).
2. **Round trip: `""` against a missing key.** Azure `compute.tags` is `""` in the fixture.
   Agent 3.2.0 leaves the key out, so the one cloud difference is noise. The ignore rules
   treat null as missing, but not `""`.
3. **Checks lane: the coverage errors** in section 3. They are packages,
   `/sapmnt/PRD/profile`, `/etc/fstab`, saptune JSON for some arguments, `getent shadow` and
   saphostctrl. Also, no rule answers `ListUnitsByNames` for `systemd@v1`. These belong to
   phase 2.
4. **Cosmetic:** the shim's "no rule" message on stderr has no newline at the end
   (`barbecue: no rule for rpm -qa` runs into the next shell prompt).

## 7. State at the end

The specs reset the controller with their own salts. A one-step spec with
`salt: hana-scale-up` put the stack back on the baseline:

```text
$ barbecue test /tmp/l1/specs/reset.yaml
PASS Reset to the baseline (/tmp/l1/specs/reset.yaml, 2.2s)
  ok      given setup: reset to hana-scale-up with salt hana-scale-up, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      then  cluster: {"health":"passing","name":"hana_cluster"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
1 specs: 1 passed, 0 failed, 0 broken (2.2s)

$ barbecue status
Scenario hana-scale-up (salt hana-scale-up), generation 94, unmatched calls 20
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered   passing
node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered   passing
```

- The unmatched calls come from the coverage run and the "no rule" checks above. The call
  log keeps the last 10 000 calls, so this count drops while the agents keep calling.
- Web also keeps the hosts and clusters of each spec salt: 18 hosts and 9 clusters, of which
  only the baseline pair sends heartbeats.
- Run `barbecue status`, `barbecue tui` and the other commands from
  `/Volumes/workspace/barbecue-wt/live`, because the stack state is in its `.barbecue/default/`.
  The admin password for web is in `.barbecue/default/admin-password` there.

## 8. Fix: wait for web to store the check selection

Commit `29ed20c` changes the runner, `crates/barbecue/src/spec/steps.rs`:

- `select_checks` reads `GET /api/v2/clusters` until web reports the requested checks as the
  `selected_checks` of the cluster. Order and repeats do not count.
- `start_checks` retries a 422 whose message says "No checks were selected". Any other error,
  another 422 included, fails at once as before.
- Both stop after `checks_timeout` (10 s), and they look every `checks_every` (250 ms). Then
  the spec is broken with the real message: web's 422, or the selection that web reports.

The mock web of the runner tests now stores the selection per cluster, can show it late, and
can answer 422 like web. The new tests in `crates/barbecue/tests/spec_runner.rs`, with the
reason for each RED before the fix:

| Test | RED before the fix |
|---|---|
| `select_checks_waits_until_web_reports_the_selection` (the selection shows on the second read, a start before that gets 422) | broken by the 422, exit 2 instead of 0 |
| `a_selection_that_web_never_reports_breaks_the_spec` | passed, exit 0 instead of 2 |
| `start_checks_retries_while_web_says_no_checks_are_selected` (422, then 202) | broken by the first 422, exit 2 instead of 0 |
| `start_checks_gives_up_with_the_real_message_at_the_bound` | one start only, no retry |
| `start_checks_does_not_retry_another_422` | passes before the fix. It is a guard: with the message check removed from the 422 test, it fails (`left: 0, right: 2`) |

After the fix: `spec_runner` 35/35, `cargo test --workspace` 381 passed, clippy and fmt clean.

Live, on `barbecue-default`:

```text
$ for i in 1 2 3 4 5; do barbecue test specs/increment-b; done
run 1 exit=0 PASS Increment B baseline checks 4.8s; PASS Increment B corosync token drift 7.5s; 2 specs: 2 passed, 0 failed, 0 broken (12.3s)
run 2 exit=0 PASS Increment B baseline checks 5.6s; PASS Increment B corosync token drift 8.4s; 2 specs: 2 passed, 0 failed, 0 broken (14.0s)
run 3 exit=0 PASS Increment B baseline checks 6.7s; PASS Increment B corosync token drift 6.1s; 2 specs: 2 passed, 0 failed, 0 broken (12.8s)
run 4 exit=0 PASS Increment B baseline checks 5.3s; PASS Increment B corosync token drift 4.8s; 2 specs: 2 passed, 0 failed, 0 broken (10.1s)
run 5 exit=0 PASS Increment B baseline checks 2.6s; PASS Increment B corosync token drift 4.8s; 2 specs: 2 passed, 0 failed, 0 broken (7.4s)
```

The `select_checks` steps now take 0.3 s to 0.9 s, where they took 0.0 s before. So web
showed the selection only after one or more reads, every time. Then the reset spec put the
stack back on the baseline (section 7).
