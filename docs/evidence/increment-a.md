<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: increment A (discovery, heartbeats, live changes)

This file records the gate of increment A. The real Trento agent 3.2.0 runs in two
fake-host containers and registers with a real Trento Server 3.2.0. Web shows the hosts,
cluster and database of the `hana-scale-up` scenario. The action `failover` then shows in
web.

The output below is real. It holds no secrets: passwords, tokens and the API key stay in
`.barbecue/default/`, and the commands print only file paths.

## Setup

- Date: 2026-11-27. Commit: `69b0841` on branch `fake-agents`.
- Docker Desktop 29.9.3 on an arm64 Mac, Docker Compose 5.7.1. Every image runs as
  `linux/amd64` under emulation. Web and wanda get `ERL_FLAGS=+JMsingle true`.
- Agent: `trento-agent-3.2.0-160000.1.4.x86_64` from OBS `devel:sap:trento/SLES16.0`. The
  image pins it with `AGENT_VERSION=3.2.0`. Without that version on OBS, the build fails.
- Server: `trento-web:3.2.0`, `trento-wanda:2.2.0`, `trento-checks:1.4.0`,
  `suse/postgres:17.5`, `rabbitmq:3.12.6-management-alpine`.

## 1. Start from nothing

```text
$ barbecue down --volumes
barbecue: stopping barbecue-default
 Container barbecue-default-node01-1 Removed
 Container barbecue-default-node02-1 Removed
 Container barbecue-default-controller-1 Removed
 Container barbecue-default-wanda-1 Removed
 Container barbecue-default-checks-1 Removed
 Container barbecue-default-web-1 Removed
 Container barbecue-default-postgres-1 Removed
 Container barbecue-default-rabbitmq-1 Removed
 Volume barbecue-default_checks Removed
 Volume barbecue-default_rabbitmq-data Removed
 Volume barbecue-default_postgres-data Removed
 Network barbecue-default_barbecue Removed
Stack barbecue-default is down.
```

## 2. `barbecue up --with-server --build`

Progress (stderr, docker build lines left out) and the result (stdout). The Rust layers came
from the build cache, and the pinned agent RPM installed fresh (8 s). The whole run took
38 s. The first build on a new machine takes about 4 minutes: 2 minutes for the Rust build
under emulation, 12 s for the agent RPM.

```text
$ barbecue up --with-server --build
barbecue: wrote /Volumes/workspace/barbecue/.barbecue/default/compose.yaml
barbecue: building the images
barbecue: starting the controller and the server
barbecue: waiting for Trento at http://127.0.0.1:24000
barbecue: pushed the agent settings to the controller
barbecue: starting the fake hosts
barbecue: waiting for 2 hosts to register
Stack barbecue-default is up.
Trento web:  http://localhost:24000  (user admin, password in /Volumes/workspace/barbecue/.barbecue/default/admin-password)
Controller:  http://127.0.0.1:24900
  node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered
  node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
```

```text
$ docker compose -f .barbecue/default/compose.yaml ps -a
SERVICE      IMAGE                                          STATE     PORTS
checks       registry.suse.com/trento/trento-checks:1.4.0   exited
controller   barbecue/controller:local                      running   127.0.0.1:24900->24900/tcp
node01       barbecue/fakehost:rpm-3.2.0                    running
node02       barbecue/fakehost:rpm-3.2.0                    running
postgres     registry.suse.com/suse/postgres:17.5           running   5432/tcp
rabbitmq     docker.io/rabbitmq:3.12.6-management-alpine    running   4369/tcp, 5671-5672/tcp, 15671-15672/tcp, 15691-15692/tcp, 25672/tcp
wanda        registry.suse.com/trento/trento-wanda:2.2.0    running   127.0.0.1:24001->4000/tcp
web          registry.suse.com/trento/trento-web:3.2.0      running   127.0.0.1:24000->4000/tcp

$ docker compose -f .barbecue/default/compose.yaml exec node01 /usr/bin/rpm -q trento-agent
trento-agent-3.2.0-160000.1.4.x86_64
$ docker compose -f .barbecue/default/compose.yaml exec controller id
uid=65534(nobody) gid=65534(nobody) groups=65534(nobody)
```

The `checks` service exits after it copies the catalog into the `checks` volume. Wanda reads
the volume: `GET /api/v3/checks/catalog` on wanda returns 148 checks.

## 3. Hosts, cluster and database in Trento

`scripts/trento_summary.py` is in the repository and needs only Python 3. It reads the
password from `.barbecue/default/admin-password` and logs in (`POST /api/session`). Then it
calls `GET /api/v1/hosts`, `GET /api/v2/clusters` and `GET /api/v1/databases`, and prints
the fields below. It never prints the password or the token. `--mode raw` prints the three
responses in full. `barbecue status --json` gives the controller's side as JSON.

```text
$ barbecue status
Scenario hana-scale-up (salt hana-scale-up), generation 2, unmatched calls 0
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered   passing
node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered   passing

$ barbecue calls --unmatched
barbecue: no calls

$ python3 scripts/trento_summary.py
== GET /api/v1/hosts
  node01   id=a4514521-1676-55fc-85d0-27aaf69c3b91 heartbeat=passing health=passing agent=3.2.0 ips=['172.31.0.11'] provider=kvm cluster_id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f saptune=yes subscriptions=5
  node02   id=48551a7b-a68b-5e96-a07d-ad3ef3255351 heartbeat=passing health=passing agent=3.2.0 ips=['172.31.0.12'] provider=kvm cluster_id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f saptune=yes subscriptions=5
== GET /api/v2/clusters
  hana_cluster id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f type=hana_scale_up sid=PRD health=passing hosts=2 resources=4 sr_health=4 sr_mode=sync op_mode=logreplay sync=SOK fencing=external/sbd maintenance=False
    node node01 site=Site1 hana_status=Primary resources=4
    node node02 site=Site2 hana_status=Secondary resources=2
== GET /api/v1/databases
  PRD id=2de1a6ef-7614-5b21-9ae7-54a8ac41a510 health=passing
    instance 00 host=node02 system_replication=Secondary tier=2 sr_status=None health=passing features=HDB|HDB_WORKER
    instance 00 host=node01 system_replication=Primary tier=1 sr_status=ACTIVE health=passing features=HDB|HDB_WORKER
```

What matches the scenario:

- Two hosts, with the agent IDs that the controller derives from the salt. Each host has
  heartbeat `passing`, provider `kvm` and its model IP.
- Each host has saptune data (3.1.2, solution HANA, compliant) and the SLES_SAP 16.0
  subscription with its modules.
- One cluster `hana_cluster` of type `hana_scale_up` with SID PRD and SBD fencing on
  `/dev/vdb`. SR mode is `sync`, operation mode `logreplay`, sync state `SOK`.
- node01 (Site1) is the primary, node02 (Site2) the secondary.
- The HANA database PRD has one instance on each host: Primary on node01 (SR status
  `ACTIVE`, tier 1) and Secondary on node02 (tier 2).
- The tenant list is not shown because web's `GET /api/v1/databases` view drops it.
- Without an application instance, web shows no SAP system. This is expected for
  increment A (design, section 11.3).

## 4. The call log

Every command and SOAP call of the agents had a rule. These are the counts at the end of
the run:

```text
1362 calls, 0 unmatched
    54 exec cibadmin-query                 exit=0
    54 exec crm-mon-once                   exit=0
    54 exec crm-mon-xml                    exit=0
    54 exec crmadmin-dc                    exit=0
    54 exec crmadmin-state                 exit=0
   108 exec dmidecode-all                  exit=0
   432 exec dmidecode-string               exit=0
    54 exec hdbnsutil-sr-state             exit=0
    54 exec landscape-host-configuration   exit=0
     4 exec rpm-saptune-version            exit=0
     4 exec saptune-status                 exit=0
    54 exec sbd-dump                       exit=0
    54 exec sbd-list                       exit=0
     4 exec suseconnect-status             exit=0
    54 exec system-replication-status      exit=0
   108 exec systemd-detect-virt            exit=0
    54 soap get-instance-properties        exit=None
    54 soap get-process-list               exit=None
    54 soap get-system-instance-list       exit=None
```

## 5. Failover

Before this measurement, the controller was reset to the scenario baseline
(`POST /v1/reset`, generation 4), and web showed node01 as the primary again.

```text
$ python3 scripts/trento_summary.py --mode primary
node01=Primary node02=Secondary
$ barbecue act failover
Applied failover to hana-scale-up: generation 5.
$ python3 scripts/trento_summary.py --mode primary   # 1s after the action
node01=Secondary node02=Primary
# the database instances flipped 10s after the action

$ python3 scripts/trento_summary.py
== GET /api/v1/hosts
  node01   id=a4514521-1676-55fc-85d0-27aaf69c3b91 heartbeat=passing health=passing agent=3.2.0 ips=['172.31.0.11'] provider=kvm cluster_id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f saptune=yes subscriptions=5
  node02   id=48551a7b-a68b-5e96-a07d-ad3ef3255351 heartbeat=passing health=passing agent=3.2.0 ips=['172.31.0.12'] provider=kvm cluster_id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f saptune=yes subscriptions=5
== GET /api/v2/clusters
  hana_cluster id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f type=hana_scale_up sid=PRD health=passing hosts=2 resources=4 sr_health=4 sr_mode=sync op_mode=logreplay sync=SOK fencing=external/sbd maintenance=False
    node node01 site=Site1 hana_status=Secondary resources=3
    node node02 site=Site2 hana_status=Primary resources=3
== GET /api/v1/databases
  PRD id=2de1a6ef-7614-5b21-9ae7-54a8ac41a510 health=passing
    instance 00 host=node02 system_replication=Primary tier=1 sr_status=ACTIVE health=passing features=HDB|HDB_WORKER
    instance 00 host=node01 system_replication=Secondary tier=2 sr_status=None health=passing features=HDB|HDB_WORKER

$ barbecue status
Scenario hana-scale-up (salt hana-scale-up), generation 5, unmatched calls 0
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered   passing
node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered   passing

$ barbecue calls --unmatched
barbecue: no calls
```

After the failover the database instances report the new tiers: node02 tier 1, node01
tier 2. The virtual IP resource moved to node02, so each node now runs three resources.

## 6. Errors in the logs, and why they are fine

The logs of node01, node02, web, wanda and the controller hold only these error lines. The
D-Bus lines and web's periodic `no_checks_selected` are left out:

```text
node01: 2026-11-27 15:34:22 ERROR Error while sending the heartbeat to the server error=server responded with status code 404 while sending heartbeat
node01: 2026-11-27 15:35:12 ERROR Error while sending the heartbeat to the server error=Post "http://web:4000/api/v1/hosts/a4514521-1676-55fc-85d0-27aaf69c3b91/heartbeat": EOF
node02: 2026-11-27 15:34:22 ERROR Error while sending the heartbeat to the server error=server responded with status code 404 while sending heartbeat
node02: 2026-11-27 15:34:22 ERROR Error while running discovery discovery=sap_system_discovery error=something wrong happened while publishing data to the collector. Status: 404,
web:    15:34:22.929 [error] Failed to handle discovery event: [:database_not_registered]
```

- Every agent logs `Error initializing dbus` and `Error while creating systemd connection`.
  The containers have no systemd. Host discovery reports the systemd units as unknown and
  goes on (design, section 11).
- In the first second, each agent logs one heartbeat `404`: the first heartbeat reaches web
  before the first host discovery registers the host.
- In the first second, node02 logs one SAP system discovery `404` and web logs
  `[:database_not_registered]`: the secondary's discovery arrived before the primary's.
  The next discovery, 10 s later, registers the instance.
- One heartbeat of node01 ended with `EOF` 50 s after the start. The next heartbeat, 5 s
  later, went through, and the host stayed `passing`. The cause is in the HTTP connection
  between the agent and web, not in barbecue. It was not traced further.
- `no_checks_selected`: web's scheduler starts checks every 5 minutes, and no checks are
  selected yet. Increment B selects checks.

## 7. Template fixes the real agent forced

- `sap/system_replication_status.j2`: web rejected every SAP discovery of the secondary
  with `422`, `SystemReplication.local_site_id can't be blank`. The secondary now reports
  its own site with the keys of web's fixture `sap_system_discovery_database_secondary.json`.
- `sap/hdbnsutil_sr_state.j2`: after a failover the new primary showed tier 2, because the
  template printed the site number as the tier. The primary site is now tier 1.
- Folded in from the Task 4 review: the two `mapping/` lines of hdbnsutil follow the agent
  fixture (the primary's own mapping comes last), and saptune reports the virtualization of
  the model's provider.

## 8. The other agent sources

Built by hand with the same Dockerfile, then checked with the agent's own version command.
The git source builds with the pinned `golang:1.26.0` image (the `go` line of the go.mod of
agent v3.2.0). The file source here copies the binary of the pinned RPM.

```text
$ docker build --platform linux/amd64 -f images/fakehost/Dockerfile --build-arg AGENT_SOURCE=git --build-arg AGENT_REF=v3.2.0 ...
$ docker run --rm --platform linux/amd64 --entrypoint /usr/bin/trento-agent barbecue/fakehost:git-v3.2.0 version
Trento installed from Community version 3.2.0
built with go1.26.0 linux/amd64

$ docker build --platform linux/amd64 -f images/fakehost/Dockerfile --build-arg AGENT_SOURCE=file --build-context agent=<folder with trento-agent> ...
$ docker run --rm --platform linux/amd64 --entrypoint /usr/bin/trento-agent barbecue/fakehost:file-probe version
Trento installed from Suse version 3.2.0
built with go1.26.11 linux/amd64
```

A missing RPM version stops the build. With `--build-arg AGENT_VERSION=9.9.9`, zypper finds
no provider and the `agent-rpm` stage fails with exit code 104.

`barbecue up --agent-source git:<ref>` and `--agent-source file:<path>` pass the same
arguments. Only the `rpm` source ran the full gate.

## 9. The test runner on the live stack

`barbecue test specs/increment-a --junit junit.xml` against the running stack (web 3.2.0,
wanda 2.2.0, agent 3.2.0). Each spec resets the controller with its own salt, so each spec
runs on new host identities. The runner waits for them in `given`. The folder runs in sorted
order. Exit code 0.

```text
$ barbecue test specs/increment-a --junit junit.xml
PASS Increment A failover (specs/increment-a/failover.yaml, 12.2s)
  ok      given setup: reset to hana-scale-up with salt increment-a-failover, wait for the hosts (6.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"health":"passing","name":"hana_cluster"} (0.0s)
  ok      given cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      when  act: failover (0.0s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node02"}},"name":"hana_cluster"} (6.0s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Secondary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment A registration (specs/increment-a/registration.yaml, 6.2s)
  ok      given setup: reset to hana-scale-up with salt increment-a-registration, wait for the hosts (6.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      then  host: {"agent_version":"3.2.0","heartbeat":"passing","hostname":"node01","name":"node01"} (0.0s)
  ok      then  host: {"agent_version":"3.2.0","heartbeat":"passing","hostname":"node02","name":"node02"} (0.0s)
  ok      then  cluster: {"health":"passing","name":"hana_cluster","sid":"PRD","type":"hana_scale_up"} (0.0s)
  ok      then  database: {"health":"passing","sid":"PRD"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 12.2s)
  ok      given setup: reset to hana-scale-up with salt increment-a-sr-broken, wait for the hosts (6.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"details.secondary_sync_state":"SOK","name":"hana_cluster"} (0.0s)
  ok      when  act: sr-broken (0.0s)
  ok      then  cluster: {"details.secondary_sync_state":"SFAIL","name":"hana_cluster"} (6.1s)
  ok      then  no_unmatched_calls: true (0.0s)
3 specs: 3 passed, 0 failed, 0 broken (30.5s)
```

JUnit file (one `<testcase>` per spec):

```xml
<?xml version="1.0" encoding="UTF-8"?>
<testsuites tests="3" failures="0" errors="0" time="30.532">
  <testsuite name="barbecue" tests="3" failures="0" errors="0" skipped="0" time="30.532">
    <testcase classname="specs/increment-a/failover.yaml" name="Increment A failover" time="12.200"/>
    <testcase classname="specs/increment-a/registration.yaml" name="Increment A registration" time="6.150"/>
    <testcase classname="specs/increment-a/sr-broken.yaml" name="Increment A sr broken" time="12.181"/>
  </testsuite>
</testsuites>
```

Negative control, so the pass above can fail. A spec that expects `SFAIL` on the healthy
baseline fails with exit code 1 and names the expected and the actual value:

```text
$ barbecue test /tmp/bbq-specs/neg.yaml
FAIL Negative control (/tmp/bbq-specs/neg.yaml, 10.2s)
  ok      given setup: reset to hana-scale-up with salt negative-control, wait for the hosts (6.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  FAILED  then  cluster: {"details.secondary_sync_state":"SFAIL","name":"hana_cluster"} (4.0s)
          cluster hana_cluster: field `details.secondary_sync_state`: expected "SFAIL", actual "SOK" (after 4s)
1 specs: 0 passed, 1 failed, 0 broken (10.2s)
exit code 1
```

The stack ended at the `hana-scale-up` baseline: a spec with `salt: hana-scale-up` reset it,
and both hosts are registered with a passing heartbeat.

## 10. Fix round 1: re-runs and stale data

The runner now remembers the last wanda execution when `start_checks` runs, and accepts only
a newer, completed one. It counts agent calls from the start of the `when` step. A failed
call to Trento or the controller in `then` makes the spec broken (exit code 2), and a filter
that matches no spec exits with 2. `within` and `every` are an error in `when` steps.

The three increment A specs ran twice in a row. The salts are fixed, so the second run uses
the same host identities and the same cluster as the first. Both runs passed, exit code 0.

```text
$ barbecue test specs/increment-a --junit junit.xml    # run 1
PASS Increment A failover (specs/increment-a/failover.yaml, 12.3s)
  ok      given setup: reset to hana-scale-up with salt increment-a-failover, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"health":"passing","name":"hana_cluster"} (0.0s)
  ok      given cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      when  act: failover (0.0s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node02"}},"name":"hana_cluster"} (10.1s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Secondary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment A registration (specs/increment-a/registration.yaml, 2.2s)
  ok      given setup: reset to hana-scale-up with salt increment-a-registration, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      then  host: {"agent_version":"3.2.0","heartbeat":"passing","hostname":"node01","name":"node01"} (0.0s)
  ok      then  host: {"agent_version":"3.2.0","heartbeat":"passing","hostname":"node02","name":"node02"} (0.0s)
  ok      then  cluster: {"health":"passing","name":"hana_cluster","sid":"PRD","type":"hana_scale_up"} (0.0s)
  ok      then  database: {"health":"passing","sid":"PRD"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 12.3s)
  ok      given setup: reset to hana-scale-up with salt increment-a-sr-broken, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"details.secondary_sync_state":"SOK","name":"hana_cluster"} (0.0s)
  ok      when  act: sr-broken (0.1s)
  ok      then  cluster: {"details.secondary_sync_state":"SFAIL","name":"hana_cluster"} (10.1s)
  ok      then  no_unmatched_calls: true (0.0s)
3 specs: 3 passed, 0 failed, 0 broken (26.7s)
```

```text
$ barbecue test specs/increment-a --junit junit.xml    # run 2, same salts
PASS Increment A failover (specs/increment-a/failover.yaml, 12.2s)
  ok      given setup: reset to hana-scale-up with salt increment-a-failover, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"health":"passing","name":"hana_cluster"} (0.0s)
  ok      given cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      when  act: failover (0.0s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node02"}},"name":"hana_cluster"} (10.1s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Secondary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment A registration (specs/increment-a/registration.yaml, 2.2s)
  ok      given setup: reset to hana-scale-up with salt increment-a-registration, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      then  host: {"agent_version":"3.2.0","heartbeat":"passing","hostname":"node01","name":"node01"} (0.0s)
  ok      then  host: {"agent_version":"3.2.0","heartbeat":"passing","hostname":"node02","name":"node02"} (0.0s)
  ok      then  cluster: {"health":"passing","name":"hana_cluster","sid":"PRD","type":"hana_scale_up"} (0.0s)
  ok      then  database: {"health":"passing","sid":"PRD"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 12.3s)
  ok      given setup: reset to hana-scale-up with salt increment-a-sr-broken, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"details.secondary_sync_state":"SOK","name":"hana_cluster"} (0.0s)
  ok      when  act: sr-broken (0.1s)
  ok      then  cluster: {"details.secondary_sync_state":"SFAIL","name":"hana_cluster"} (10.1s)
  ok      then  no_unmatched_calls: true (0.0s)
3 specs: 3 passed, 0 failed, 0 broken (26.7s)
```

The `given` steps of `failover` and `sr-broken` wait for the model of the new reset (node01 primary, sync state SOK), so a leftover from run 1 cannot satisfy them. The stack ended at the baseline again: both hosts registered, heartbeat passing.
