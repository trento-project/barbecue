<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: operations, phase 2 (lane `ops`)

This file records the live gate of the SAP start and stop operations. The real Trento agent
3.2.0 runs on the fake hosts. Web 3.2.0 and wanda 2.2.0 run in the same stack, `barbecue-ops`.
Each operation spec ran once, as the live loop cap asks:

- The six new specs on the imported scenario `single-hana-single-app`: SAP instance start
  and stop, SAP system start and stop, database start and stop. 6 of 6 passed.
- The nine phase 1 specs on `hana-scale-up`. This phase changed fakehost: the launch order of
  the agent, and SOAP answers that wait for their files. 9 of 9 passed.

The specs of increments A, B and C did not run live. The phase 1 specs run the same changed
fakehost code: SAP discovery over the SOAP socket on both hosts, and the agent stop and start
of the host reboot.

The output below is real. It holds no secrets: the passwords, the tokens and the API key stay
in `.barbecue/ops/`. This file quotes no agent log line.

## Setup

- Date: 2026-11-28. The times below are UTC.
- Code: branch `fake-agents-ops` at `3a46d40` (base `2512766`), plus the commit that adds this
  file.
- Docker 29.9.3, Docker Compose 5.7.1, on an arm64 Mac. The fake hosts run as `linux/amd64`
  under emulation.
- Stack: project `ops`, port base 28000, subnet 172.31.11.0/24. Other stacks were not touched.
- Images: `barbecue/fakehost:rpm-3.2.0-ops` and `barbecue/controller:local-ops`, built once for
  this run (`trento-agent-3.2.0-160000.1.4.x86_64` in the fake host). `trento-web:3.2.0`,
  `trento-wanda:2.2.0`, `trento-checks:1.4.0`, `postgres:17.5`,
  `rabbitmq:3.12.6-management-alpine`.

```text
$ barbecue up --project ops --with-server --port-base 28000 --subnet 172.31.11.0/24 --build
...
Stack barbecue-ops is up.
Controller:  http://127.0.0.1:28900
  node01     172.31.11.11    a4514521-1676-55fc-85d0-27aaf69c3b91  registered
  node02     172.31.11.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
```

The build and the start took 7 min 24 s. After the phase 1 specs, the stack went down with its
volumes and came up again on the imported scenario, without a build (30 s):

```text
$ barbecue down --project ops --volumes
$ barbecue up --project ops --with-server --port-base 28000 --subnet 172.31.11.0/24 \
    --scenario scenarios/photofinish/single-hana-single-app --templates templates
...
Stack barbecue-ops is up.
Controller:  http://127.0.0.1:28900
  trento-hana01 172.31.11.11    c4914bd4-efa3-553a-9a52-e9b562e210e5  registered
  trento-vmnetweaver01 172.31.11.12    e77ab524-c4e4-5381-bb59-5af8639d52a4  registered
```

## 1. The SAP start and stop operations

```text
$ barbecue test --project ops --json specs/operations/{database-start,database-stop,sap-instance-start,sap-instance-stop,sap-system-start,sap-system-stop}.yaml
total 6 passed 6 failed 0 broken 0 in 116.1 s
```

The time each operation took in web: from the POST of the operation to the result `updated`
in web. The runner polls the result, so each time is a little long.

| Spec | Operation | Target | Time to `updated` | Spec |
|---|---|---|---|---|
| database-start | `database_start` (StartSystem, ALL, on trento-hana01 00) | database PRD | 20.4 s | 22.7 s |
| database-stop | `database_stop` (StopSystem, ALL, on trento-hana01 00) | database PRD | 22.2 s | 22.4 s |
| sap-instance-start | `sap_instance_start` (Start on 01) | HA1, trento-vmnetweaver01, 01 | 12.1 s | 14.3 s |
| sap-instance-stop | `sap_instance_stop` (Stop on 01) | HA1, trento-vmnetweaver01, 01 | 12.1 s | 12.2 s |
| sap-system-start | `sap_system_start`, `instance_type: all` (StartSystem, ALL) | HA1 | 10.1 s | 22.3 s |
| sap-system-stop | `sap_system_stop`, `instance_type: abap` (StopSystem, ABAP) | HA1 | 22.2 s | 22.2 s |

What each spec checked in web after the result:

- database-start: PRD `health: passing`, instance 00 `status: green`, `health: passing`.
- database-stop: instance 00 `status: gray`, `health: unknown`.
- sap-instance-start: D01 (01) `status: green`, `health: passing`.
- sap-instance-stop: D01 `status: gray`, `health: unknown`. ASCS00 still `green`.
- sap-system-start: ASCS00 and D01 `green`, HA1 `health: passing`. Web showed ASCS00 green
  10.1 s after the result.
- sap-system-stop with ABAP: D01 `gray`, ASCS00 (MESSAGESERVER, no ABAP) still `green`.
- Every spec: `agent_called` found the SOAP operation on the host and instance, and
  `no_unmatched_calls` held.

### The steps of a stop, in the call log

The SOAP calls of trento-vmnetweaver01 around the StopSystem of the last spec (`barbecue
calls --project ops --host trento-vmnetweaver01 --json`, SOAP calls only):

```text
18:38:41.355 00 GetSystemInstanceList get-system-instance-list-imported   <- PLAN: D01 green
18:38:41.360 00 GetProcessList get-process-list-imported
18:38:41.365 00 StopSystem sap-stop-system-imported                       <- COMMIT
18:38:41.365 00 GetSystemInstanceList get-system-instance-list-imported   <- VERIFY: not yet
18:38:41.384 01 GetInstanceProperties get-instance-properties-imported    <- discovery round
18:38:41.385 00 GetSystemInstanceList get-system-instance-list-imported
18:38:41.388 01 GetProcessList get-process-list-imported                  <- 1st poll: D01 YELLOW after it
18:38:41.403 01 GetSystemInstanceList get-system-instance-list-imported
18:38:51.387 00 GetSystemInstanceList get-system-instance-list-imported   <- VERIFY: YELLOW
18:38:51.489 00 GetInstanceProperties get-instance-properties-imported    <- discovery round
18:38:51.491 00 GetProcessList get-process-list-imported                  <- 2nd poll: D01 GRAY after it
18:38:51.502 00 GetSystemInstanceList get-system-instance-list-imported
...
18:39:01.390 00 GetSystemInstanceList get-system-instance-list-imported   <- VERIFY: GRAY, done
```

The operator polls every 10 s, so it took two polls after the change. Web showed `updated` at
22.2 s.

### Files and answers

- No fakehost log line says that a SOAP answer waited 2 s for its files (`are not written
  after`): 0 on trento-hana01, 0 on trento-vmnetweaver01. Every answer had its files on disk.
- `barbecue calls --project ops --unmatched`: no calls.

## 2. The phase 1 specs

```text
$ barbecue test --project ops --json specs/operations/{cluster-maintenance-child-resource,cluster-maintenance-node,cluster-maintenance-resource,cluster-resource-refresh,crm-cluster-start,crm-cluster-stop,host-reboot,pacemaker-disable,pacemaker-enable}.yaml
total 9 passed 9 failed 0 broken 0 in 155.3 s
```

| Spec | Spec time |
|---|---|
| cluster maintenance of a child resource | 15.1 s |
| cluster maintenance of a node | 10.5 s |
| cluster maintenance of a resource | 10.3 s |
| cluster resource refresh | 8.2 s |
| crm cluster start | 22.4 s |
| crm cluster stop | 12.8 s |
| host reboot | 53.3 s |
| pacemaker disable | 8.4 s |
| pacemaker enable | 14.4 s |

The host reboot still bounces the agent with the new launch order (fakehost log of node02):

```text
2026-11-28T18:34:59.636Z [fakehost] agent.running is false, stopping the agent
2026-11-28T18:35:29.915Z [fakehost] agent.running is true, starting the agent
```

`barbecue calls --project ops --unmatched`: no calls.

## 3. Teardown

```text
$ barbecue down --project ops --volumes
Stack barbecue-ops is down.
$ docker rmi barbecue/fakehost:rpm-3.2.0-ops barbecue/controller:local-ops
```

No container, volume, network or image of the `ops` stack is left. The pulled upstream images
(web, wanda, checks, postgres, rabbitmq) stay for the other lanes.
