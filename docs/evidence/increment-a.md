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

- Date: 2026-11-27. Commit: `deea5e8` on branch `fake-agents`.
- Docker Desktop 29.9.3 on an arm64 Mac, Docker Compose 5.7.1. Every image runs as
  `linux/amd64` under emulation. Web and wanda get `ERL_FLAGS=+JMsingle true`.
- Agent: `trento-agent-3.2.0-160000.1.4.x86_64` from OBS `devel:sap:trento/SLES16.0`.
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
 Volume barbecue-default_postgres-data Removed
 Volume barbecue-default_rabbitmq-data Removed
 Network barbecue-default_barbecue Removed
Stack barbecue-default is down.
```

## 2. `barbecue up --with-server --build`

Progress (stderr, docker build lines left out) and the result (stdout). The images were in
the build cache, so the whole run took 38 s. The first build on this machine took about
4 minutes: 2 minutes for the Rust build under emulation, 12 s for the agent RPM.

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
node01       barbecue/fakehost:rpm                          running
node02       barbecue/fakehost:rpm                          running
postgres     registry.suse.com/suse/postgres:17.5           running   5432/tcp
rabbitmq     docker.io/rabbitmq:3.12.6-management-alpine    running   4369/tcp, 5671-5672/tcp, 15671-15672/tcp, 15691-15692/tcp, 25672/tcp
wanda        registry.suse.com/trento/trento-wanda:2.2.0    running   127.0.0.1:24001->4000/tcp
web          registry.suse.com/trento/trento-web:3.2.0      running   127.0.0.1:24000->4000/tcp
```

The `checks` service exits after it copies the catalog into the `checks` volume. Wanda reads
the volume: `GET /api/v3/checks/catalog` on wanda returns 148 checks.

## 3. Hosts, cluster and database in Trento

`trento_summary` is a short script. It logs in with the admin password file
(`POST /api/session`). Then it calls `GET /api/v1/hosts`, `GET /api/v2/clusters` and
`GET /api/v1/databases`, and prints the fields below. Task 6 replaces it with spec steps.

```text
$ barbecue status
Scenario hana-scale-up (salt hana-scale-up), generation 2, unmatched calls 0
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered   passing
node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered   passing

$ barbecue calls --unmatched
barbecue: no calls

$ trento_summary
== GET /api/v1/hosts
  node01   id=a4514521-1676-55fc-85d0-27aaf69c3b91 heartbeat=passing health=passing agent=3.2.0 ips=['172.31.0.11'] provider=kvm cluster_id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f saptune=yes subscriptions=5
  node02   id=48551a7b-a68b-5e96-a07d-ad3ef3255351 heartbeat=passing health=passing agent=3.2.0 ips=['172.31.0.12'] provider=kvm cluster_id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f saptune=yes subscriptions=5
== GET /api/v2/clusters
  hana_cluster id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f type=hana_scale_up sid=PRD health=passing hosts=2 resources=4 sr_health=4 sr_mode=sync op_mode=logreplay sync=SOK fencing=external/sbd maintenance=False
    node node01 site=Site1 hana_status=Primary resources=4
    node node02 site=Site2 hana_status=Secondary resources=2
== GET /api/v1/databases
  PRD id=2de1a6ef-7614-5b21-9ae7-54a8ac41a510 health=passing
    instance 00 host_id=48551a7b-a68b-5e96-a07d-ad3ef3255351 system_replication=Secondary sr_status=None health=passing features=HDB|HDB_WORKER
    instance 00 host_id=a4514521-1676-55fc-85d0-27aaf69c3b91 system_replication=Primary sr_status=ACTIVE health=passing features=HDB|HDB_WORKER
```

What matches the scenario:

- Two hosts, with the agent IDs that the controller derives from the salt. Each host has
  heartbeat `passing`, provider `kvm` and its model IP.
- Each host has saptune data (3.1.2, solution HANA, compliant) and the SLES_SAP 16.0
  subscription with its modules.
- One cluster `hana_cluster` of type `hana_scale_up` with SID PRD and SBD fencing on
  `/dev/vdb`. SR mode is `sync`, operation mode `logreplay`, sync state `SOK`.
- node01 (Site1) is the primary, node02 (Site2) the secondary.
- The HANA database PRD with one instance on each host: Primary on node01 (SR status
  `ACTIVE`, tier 1), Secondary on node02 (tier 2, source site Site1).
- The tenant list is not shown because web's `GET /api/v1/databases` view drops it.
- Without an application instance, web shows no SAP system. This is expected for
  increment A (design, section 11.3).

## 4. The call log

Every command and SOAP call of the agents had a rule. Counts after about one minute:

```text
306 calls, 0 unmatched
    12 exec cibadmin-query                 exit=0
    12 exec crm-mon-once                   exit=0
    12 exec crm-mon-xml                    exit=0
    12 exec crmadmin-dc                    exit=0
    12 exec crmadmin-state                 exit=0
    24 exec dmidecode-all                  exit=0
    96 exec dmidecode-string               exit=0
    12 exec hdbnsutil-sr-state             exit=0
    12 exec landscape-host-configuration   exit=0
     2 exec rpm-saptune-version            exit=0
     2 exec saptune-status                 exit=0
    12 exec sbd-dump                       exit=0
    12 exec sbd-list                       exit=0
     2 exec suseconnect-status             exit=0
    12 exec system-replication-status      exit=0
    24 exec systemd-detect-virt            exit=0
    12 soap get-instance-properties        exit=None
    12 soap get-process-list               exit=None
    12 soap get-system-instance-list       exit=None
```

## 5. Failover

```text
$ # web before: node01=Primary node02=Secondary
$ barbecue act failover
Applied failover to hana-scale-up: generation 3.
$ # web cluster view after 6s: node01=Secondary node02=Primary
$ # database instances flipped after 7s

$ trento_summary
== GET /api/v1/hosts
  node01   id=a4514521-1676-55fc-85d0-27aaf69c3b91 heartbeat=passing health=passing agent=3.2.0 ips=['172.31.0.11'] provider=kvm cluster_id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f saptune=yes subscriptions=5
  node02   id=48551a7b-a68b-5e96-a07d-ad3ef3255351 heartbeat=passing health=passing agent=3.2.0 ips=['172.31.0.12'] provider=kvm cluster_id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f saptune=yes subscriptions=5
== GET /api/v2/clusters
  hana_cluster id=17a7ffc5-758f-5e8b-a3ed-13f63b9cd15f type=hana_scale_up sid=PRD health=passing hosts=2 resources=4 sr_health=4 sr_mode=sync op_mode=logreplay sync=SOK fencing=external/sbd maintenance=False
    node node01 site=Site1 hana_status=Secondary resources=3
    node node02 site=Site2 hana_status=Primary resources=3
== GET /api/v1/databases
  PRD id=2de1a6ef-7614-5b21-9ae7-54a8ac41a510 health=passing
    instance 00 host_id=48551a7b-a68b-5e96-a07d-ad3ef3255351 system_replication=Primary sr_status=ACTIVE health=passing features=HDB|HDB_WORKER
    instance 00 host_id=a4514521-1676-55fc-85d0-27aaf69c3b91 system_replication=Secondary sr_status=None health=passing features=HDB|HDB_WORKER

$ barbecue status
Scenario hana-scale-up (salt hana-scale-up), generation 3, unmatched calls 0
HOST       IP              AGENT ID                              TRENTO       HEARTBEAT
node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered   passing
node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered   passing

$ barbecue calls --unmatched
barbecue: no calls
```

After the failover the database instances report the new tiers: node02 tier 1 (mode
`primary`), node01 tier 2 (mode `sync`, source site Site2). The virtual IP resource moved
to node02, so each node now runs three resources.

## 6. Errors in the logs, and why they are fine

- Every agent logs `Error initializing dbus` and `Error while creating systemd connection`.
  The containers have no systemd. Host discovery reports the systemd units as unknown and
  goes on (design, section 11).
- In the first second, each agent logs one heartbeat `404`: the first heartbeat reaches web
  before the first host discovery registers the host.
- In the first second, node02 logs one SAP system discovery `404` and web logs
  `[:database_not_registered]`: the secondary's discovery arrived before the primary's.
  The next discovery, 10 s later, registers the instance.

No other errors appear in the logs of node01, node02, web and wanda.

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

Built by hand with the same Dockerfile, then checked with the agent's own version command:

```text
$ docker build --platform linux/amd64 -f images/fakehost/Dockerfile --build-arg AGENT_SOURCE=git --build-arg AGENT_REF=v3.2.0 ...
$ docker run --rm --platform linux/amd64 --entrypoint /usr/bin/trento-agent barbecue/fakehost:git-v3.2.0 version
Trento installed from Community version 3.2.0
built with go1.26.11 linux/amd64

$ docker build --platform linux/amd64 -f images/fakehost/Dockerfile --build-arg AGENT_SOURCE=file --build-context agent=<folder with trento-agent> ...
$ docker run --rm --platform linux/amd64 --entrypoint /usr/bin/trento-agent barbecue/fakehost:file-probe version
Trento installed from Suse version 3.2.0
built with go1.26.11 linux/amd64
```

`barbecue up --agent-source git:<ref>` and `--agent-source file:<path>` pass the same
arguments. Only the `rpm` source ran the full gate.
