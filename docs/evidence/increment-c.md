<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: increment C (operations)

This file records the gate of increment C. The real Trento agent 3.2.0 runs on the two fake
hosts of the `hana-scale-up` scenario. Web 3.2.0 and wanda 2.2.0 run four operations on them:
cluster maintenance on, cluster maintenance off, saptune solution apply and saptune solution
change. Each operation ends with the result `updated`, and web then shows the new state.

The commands that the agent runs for an operation have rules with effects. When the command
runs, its effect changes the model before the answer goes back. So the operator's own
verification read sees the new state, and so does every later discovery.

The output below is real. It holds no secrets: passwords, tokens and the API key stay in
`.barbecue/default/`. This file quotes no agent log line.

## Setup

- Date: 2026-11-27. Code: branch `fake-agents`, commits `2dd52c8`, `6b9c126`, `a673a42` and
  the commit that adds this file (rules, templates, scenario and specs).
- Docker Desktop 29.9.3 on an arm64 Mac, Docker Compose 5.7.1. Every image runs as
  `linux/amd64` under emulation.
- Agent: `trento-agent-3.2.0-160000.1.4.x86_64`. Server: `trento-web:3.2.0`,
  `trento-wanda:2.2.0`, `trento-checks:1.4.0`.
- The controller code changed, so I rebuilt the images and restarted the stack. The volumes
  stayed, so web keeps the hosts, clusters and databases of the earlier increments.

```text
$ barbecue down
Stack barbecue-default is down.
$ barbecue up --with-server --build
barbecue: waiting for 2 hosts to register
Stack barbecue-default is up.
Controller:  http://127.0.0.1:24900
  node01     172.31.0.11     a4514521-1676-55fc-85d0-27aaf69c3b91  registered
  node02     172.31.0.12     48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
```

(The compose lines are left out. `up` took 51 s.)

## 1. What the agent runs

From agent v3.2.0 `internal/operations/operator/` and the clients in `internal/core/cluster`
and `internal/core/saptune`. The agent reads stdout and stderr together (`CombinedOutput`),
except for `saptune --format json ...` (stdout only).

`clustermaintenancechange@v1`, cluster scope (no `resource_id`, no `node_id`):

| Phase | Command | What the agent needs |
|---|---|---|
| plan | `/usr/sbin/crm_mon -1` | exit code 0 (`IsHostOnline`) |
| plan | `crm configure get_property -t maintenance-mode` | last line is a Go bool |
| plan | `/usr/sbin/crmadmin -qD`, then `/usr/sbin/crmadmin -qS <dc>` | `S_IDLE` (`IsIdle`) |
| commit (off only) | `/usr/sbin/crm resource refresh` | output contains `got reply (done)` |
| commit | `crm maintenance on` or `crm maintenance off` | exit code 0 |
| verify | `crm configure get_property -t maintenance-mode` | the requested value |
| rollback | `crmadmin -qD`, `crmadmin -qS <dc>`, `crm maintenance <initial>` | |

If the state is already the requested one, plan ends the operation (result `not_updated`).

`saptuneapplysolution@v1` and `saptunechangesolution@v1`:

| Phase | Command | What the agent needs |
|---|---|---|
| plan | `rpm -q --qf %{VERSION} saptune` | 3.1.0 or newer |
| plan | `saptune --format json solution applied` | `result."Solution applied".0."Solution ID"` |
| commit (apply) | `saptune solution apply <solution>` | exit code 0, and no solution applied before |
| commit (change) | `saptune solution change --force <solution>` | exit code 0, and a solution applied before |
| verify | `saptune --format json solution applied` | the requested solution |
| rollback (apply) | `saptune solution revert <solution>` | |
| rollback (change) | `saptune solution change --force <initial>` | |

Wanda 2.2.0 (`lib/wanda/operations/catalog/`) runs `clustermaintenancechange@v1` only on the
target with `is_dc == true`, and the saptune operators on every target. Wanda sets the result
from the agent's report:

- equal `before` and `after` in the diff: `not_updated`
- any other diff: `updated`
- an error in commit: `rolled_back`
- any other error: `failed`

## 2. What web needs

From web 3.2.0 `lib/trento_web/router.ex` and `lib/trento/operations/`:

- `POST /api/v1/clusters/:id/operations/cluster_maintenance_change` with
  `{"maintenance": true|false}`. `ClusterPolicy`: at least one host of the cluster has a
  passing heartbeat and is online in the cluster. Web sends the operation to every online
  host with a passing heartbeat, and marks the first one that its database query returns as
  `is_dc`. That query has no order.
- `POST /api/v1/hosts/:id/operations/saptune_solution_apply` and
  `.../saptune_solution_change` with `{"solution": "<id>"}`. `HostPolicy` needs three
  things. The heartbeat of the host passes. Every application and database instance of the
  host is stopped (status `gray`). For apply, no solution is applied. For change, one is.
- When an operation ends `updated`, web asks the agents for a new discovery: saptune for the
  saptune operations, cluster for the cluster operations
  (`Trento.Infrastructure.Operations.AMQP.Processor`).
- Web takes the status of a database instance from the `dispstatus` of
  `GetSystemInstanceList`, for the instance whose file in `/usr/sap/<SID>/SYS/global/sapcontrol/`
  matches. The file name holds the status code: 1 for GRAY, 2 for GREEN.

## 3. Three changes that the operations needed

1. Each spec gets its own HANA database (commit `2dd52c8`). The landscape id in
   `nameserver.ini` is the database identity, and the scenario pinned it. All specs shared
   one database, and web folds the status of every instance into the database health. A
   stopped instance in a saptune spec turns that health `unknown`, also for every later run
   of `specs/increment-a/registration.yaml`. The landscape id now derives from the salt.
2. The fake hosts run the saptune discovery every 10 s (commit `6b9c126`). The agent's
   default is 900 s. The saptune apply spec removes the solution in the model, and web must see
   that before it allows the operation.
3. `agent_called` takes no host (commit `a673a42`). Web picks the node that runs a cluster
   operation, in no fixed order.

The saptune discovery period shows in the call log, one status call every 10 s:

```text
$ barbecue calls --host node01 | grep 'saptune --format json status '
    20 2026-11-27T17:19:51.984611462Z node01   exec saptune --format json status  -> saptune-status (0)
    63 2026-11-27T17:20:02.178295591Z node01   exec saptune --format json status  -> saptune-status (0)
```

## 4. Offline: the library tests

The tests run the operators' command sequences through the rules and apply the effects, as
the controller does. They failed before the rules and templates existed:

```text
test a_stopped_hana_instance_is_gray_on_its_host_only ... FAILED
test every_command_of_increment_c_has_a_rule ... FAILED
test cluster_maintenance_on_and_off_pass_the_operator_checks ... FAILED
test saptune_apply_passes_the_operator_checks ... FAILED
test saptune_change_passes_the_operator_checks ... FAILED
no rule for ["crm", "configure", "get_property", "-t", "maintenance-mode"] as None
  left: Array [Object {"Solution ID": Null, "applied partially": Bool(false)}]
 right: Array []
```

After:

```text
$ cargo test -p barbecue-core --test library
test result: ok. 29 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

What the new rules answer at baseline:

```text
$ barbecue render --scenario scenarios/hana-scale-up --host node01 --command "crm configure get_property -t maintenance-mode"
false
$ barbecue render --scenario scenarios/hana-scale-up --host node01 --command "/usr/sbin/crm resource refresh"
Waiting for 1 reply from the controller
... got reply (done)
$ barbecue render --scenario scenarios/hana-scale-up --host node01 --command "saptune --format json solution applied"
{
  "$schema": "file:///usr/share/saptune/schemas/1.0/saptune_solution_applied.schema.json",
  "argv": "saptune --format json solution applied",
  "command": "solution applied",
  "exit code": 0,
  "messages": [],
  "pid": 6594,
  "publish time": "2026-11-27 09:12:41.000",
  "result": {
    "Solution applied": [
      {
        "Solution ID": "HANA",
        "applied partially": false
      }
    ]
  }
}
```

## 5. The specs on the live stack

The first run of each new spec passed. Then the whole suite ran three times. This shows
that increments A and B did not regress. It also shows that the specs pass again on the state
that their last run left. The last run, on the committed code:

```text
$ barbecue test specs/increment-a specs/increment-b specs/increment-c
PASS Increment A failover (specs/increment-a/failover.yaml, 12.4s)
PASS Increment A registration (specs/increment-a/registration.yaml, 2.2s)
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 12.3s)
PASS Increment B baseline checks (specs/increment-b/baseline.yaml, 4.3s)
PASS Increment B corosync token drift (specs/increment-b/drift.yaml, 6.5s)
PASS Increment C cluster maintenance (specs/increment-c/cluster-maintenance.yaml, 6.2s)
  ok      given setup: reset to hana-scale-up with salt increment-c-cluster-maintenance, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"details.maintenance_mode":false,"name":"hana_cluster"} (0.0s)
  ok      when  request_operation: {"operation":"cluster_maintenance_change","params":{"maintenance":true},"target":{"cluster":"hana_cluster"}} (0.0s)
  ok      then  operation: {"result":"updated","target":{"cluster":"hana_cluster"}} (2.0s)
  ok      then  cluster: {"details.maintenance_mode":true,"name":"hana_cluster"} (0.0s)
  ok      then  agent_called: {"args_contain":["maintenance on"],"command":"crm"} (0.0s)
  ok      then  request_operation: {"operation":"cluster_maintenance_change","params":{"maintenance":false},"target":{"cluster":"hana_cluster"}} (0.0s)
  ok      then  operation: {"result":"updated","target":{"cluster":"hana_cluster"}} (2.0s)
  ok      then  cluster: {"details.maintenance_mode":false,"name":"hana_cluster"} (0.0s)
  ok      then  agent_called: {"args_contain":["resource refresh"],"command":"crm"} (0.0s)
  ok      then  agent_called: {"args_contain":["maintenance off"],"command":"crm"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment C saptune apply (specs/increment-c/saptune-apply.yaml, 14.5s)
  ok      given setup: reset to hana-scale-up with salt increment-c-saptune-apply, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given database: {"database_instances":{"contains":{"instance_hostname":"node01","status":"green"}},"sid":"PRD"} (0.0s)
  ok      given host: {"name":"node01","saptune_status.applied_solution.id":"HANA"} (0.0s)
  ok      given patch: [{"set":{"path":"hana.stopped_on","value":["node01"]}},{"set":{"path":"saptune.solution","value":null}}] (0.1s)
  ok      given database: {"database_instances":{"contains":{"instance_hostname":"node01","status":"gray"}},"sid":"PRD"} (10.1s)
  ok      given host: {"name":"node01","saptune_status.applied_solution":null} (0.0s)
  ok      when  request_operation: {"operation":"saptune_solution_apply","params":{"solution":"HANA"},"target":{"host":"node01"}} (0.0s)
  ok      then  operation: {"result":"updated","target":{"host":"node01"}} (2.0s)
  ok      then  host: {"name":"node01","saptune_status.applied_solution.id":"HANA"} (0.0s)
  ok      then  agent_called: {"args_contain":["solution apply HANA"],"command":"saptune","host":"node01"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment C saptune change (specs/increment-c/saptune-change.yaml, 14.4s)
  ok      given setup: reset to hana-scale-up with salt increment-c-saptune-change, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given database: {"database_instances":{"contains":{"instance_hostname":"node01","status":"green"}},"sid":"PRD"} (0.0s)
  ok      given host: {"name":"node01","saptune_status.applied_solution.id":"HANA"} (0.0s)
  ok      given patch: [{"set":{"path":"hana.stopped_on","value":["node01"]}}] (0.1s)
  ok      given database: {"database_instances":{"contains":{"instance_hostname":"node01","status":"gray"}},"sid":"PRD"} (10.1s)
  ok      when  request_operation: {"operation":"saptune_solution_change","params":{"solution":"S4HANA-DBSERVER"},"target":{"host":"node01"}} (0.0s)
  ok      then  operation: {"result":"updated","target":{"host":"node01"}} (2.0s)
  ok      then  host: {"name":"node01","saptune_status.applied_solution.id":"S4HANA-DBSERVER"} (0.0s)
  ok      then  agent_called: {"args_contain":["solution change --force S4HANA-DBSERVER"],"command":"saptune","host":"node01"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
8 specs: 8 passed, 0 failed, 0 broken (72.8s)
```

(The step lines of increments A and B are left out.) The exit code was 0. The two earlier
full runs gave the same eight `PASS` lines, both with `8 specs: 8 passed, 0 failed, 0 broken
(72.5s)`. Between the second and the third run, the negative control of section 8 ran.

## 6. What the agents ran

The call log of the first runs, cut to the operators' calls. First cluster maintenance on,
then off. Web picked node01 here, and node02 in the second full run:

```text
$ barbecue calls --host node01
   167 2026-11-27T17:20:15.818066875Z node01   exec crm_mon -1  -> crm-mon-once (0)
   168 2026-11-27T17:20:15.879743209Z node01   exec crm configure get_property -t maintenance-mode  -> crm-maintenance-mode (0)
   169 2026-11-27T17:20:15.941115667Z node01   exec crmadmin -qD  -> crmadmin-dc (0)
   170 2026-11-27T17:20:16.001476042Z node01   exec crmadmin -qS node01  -> crmadmin-state (0)
   171 2026-11-27T17:20:16.062407584Z node01   exec crm maintenance on  -> crm-maintenance-on (0)
   172 2026-11-27T17:20:16.128692084Z node01   exec crm configure get_property -t maintenance-mode  -> crm-maintenance-mode (0)
...
   199 2026-11-27T17:20:17.900970876Z node01   exec crm_mon -1  -> crm-mon-once (0)
   200 2026-11-27T17:20:17.962096043Z node01   exec crm configure get_property -t maintenance-mode  -> crm-maintenance-mode (0)
   201 2026-11-27T17:20:18.022311335Z node01   exec crmadmin -qD  -> crmadmin-dc (0)
   202 2026-11-27T17:20:18.085800876Z node01   exec crmadmin -qS node01  -> crmadmin-state (0)
   203 2026-11-27T17:20:18.146872543Z node01   exec crm resource refresh  -> crm-resource-refresh (0)
   204 2026-11-27T17:20:18.206404876Z node01   exec crm maintenance off  -> crm-maintenance-off (0)
   205 2026-11-27T17:20:18.265917835Z node01   exec crm configure get_property -t maintenance-mode  -> crm-maintenance-mode (0)
```

The saptune apply on node01. The operation ended, and web asked for a saptune discovery.
Call 454 starts it:

```text
   450 2026-11-27T17:20:46.936204334Z node01   exec rpm -q --qf %{VERSION} saptune  -> rpm-saptune-version (0)
   451 2026-11-27T17:20:46.995557792Z node01   exec saptune --format json solution applied  -> saptune-solution-applied (0)
   452 2026-11-27T17:20:47.056958834Z node01   exec saptune solution apply HANA  -> saptune-solution-apply-hana (0)
   453 2026-11-27T17:20:47.118121543Z node01   exec saptune --format json solution applied  -> saptune-solution-applied (0)
   454 2026-11-27T17:20:47.224219626Z node01   exec rpm -q --qf %{VERSION} saptune  -> rpm-saptune-version (0)
```

The saptune change on node01:

```text
   620 2026-11-27T17:21:12.277538013Z node01   exec rpm -q --qf %{VERSION} saptune  -> rpm-saptune-version (0)
   621 2026-11-27T17:21:12.36040693Z node01   exec saptune --format json solution applied  -> saptune-solution-applied (0)
   622 2026-11-27T17:21:12.422742513Z node01   exec saptune solution change --force S4HANA-DBSERVER  -> saptune-solution-change-s4hana-dbserver (0)
   623 2026-11-27T17:21:12.486318638Z node01   exec saptune --format json solution applied  -> saptune-solution-applied (0)
```

## 7. One database per spec

Web after the first full run. Each spec has its own database `PRD`. The saptune specs stopped HANA
on node01, so only their two databases show `unknown`. The database that every spec shared
before commit `2dd52c8` keeps its 16 instances and its `passing` health. No instance reports
to it any more.

```text
$ python3 scripts/trento_summary.py --mode raw   (filtered: one line per database, then the present instances)
PRD id=2de1a6ef-7614-5b21-9ae7-54a8ac41a510 health=passing instances=16 present=16
PRD id=c520b022-7d2b-5ecd-bb14-6afbec4d091c health=passing instances=2 present=2
PRD id=d9e1eb1e-e05f-5d86-89a1-63136c0f53b1 health=passing instances=2 present=2
PRD id=6c9adf4a-c541-573e-b0e4-cd379d447892 health=passing instances=2 present=2
PRD id=1036e565-0e38-5be6-85ee-dfdb656bc362 health=passing instances=2 present=2
PRD id=fbc95d2e-d25c-5d20-ba3a-14c5ff8fc1ec health=passing instances=2 present=2
PRD id=f3b2aa3f-e359-5703-874c-c9bbdc37e739 health=passing instances=1 present=1
PRD id=4e9e7561-5c80-5401-90cc-3f416f943f70 health=passing instances=2 present=2
PRD id=5a36e067-c71b-5eac-886c-9a7207dbc649 health=unknown instances=2 present=2
   node02 status=green host_id=4517dc7b
   node01 status=gray host_id=e1934e3b
PRD id=d18e6d33-986b-5d19-921f-a5603010b5f0 health=unknown instances=2 present=2
   node01 status=gray host_id=93b44be5
   node02 status=green host_id=f4246739
```

(The instance lines of the `passing` databases are left out: every one is green.) This listing
is from after the first full run. Their hosts moved to their own databases, but web did not mark
the old instances absent. One database has one instance: its spec
ended before the SAP system discovery of node02 reached web.

## 8. Negative control

For this run I removed the effect of the rule `crm-maintenance-on` from
`templates/rules.yaml`, then put the file back. Without the effect, the operator's
verification read still answers `false`. The operator rolls back, and wanda records `failed`.
Then the request for maintenance off finds `false` already: `not_updated`, and no
`crm resource refresh`.

```text
$ barbecue test specs/increment-c/cluster-maintenance.yaml
FAIL Increment C cluster maintenance (specs/increment-c/cluster-maintenance.yaml, 422.2s)
  ok      given setup: reset to hana-scale-up with salt increment-c-cluster-maintenance, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"details.maintenance_mode":false,"name":"hana_cluster"} (0.0s)
  ok      when  request_operation: {"operation":"cluster_maintenance_change","params":{"maintenance":true},"target":{"cluster":"hana_cluster"}} (0.0s)
  FAILED  then  operation: {"result":"updated","target":{"cluster":"hana_cluster"}} (120.0s)
          operation on cluster:hana_cluster: expected result "updated", actual "failed" (status "completed") (after 120s)
  FAILED  then  cluster: {"details.maintenance_mode":true,"name":"hana_cluster"} (120.0s)
          cluster hana_cluster: field `details.maintenance_mode`: expected true, actual false (after 120s)
  ok      then  agent_called: {"args_contain":["maintenance on"],"command":"crm"} (0.0s)
  ok      then  request_operation: {"operation":"cluster_maintenance_change","params":{"maintenance":false},"target":{"cluster":"hana_cluster"}} (0.0s)
  FAILED  then  operation: {"result":"updated","target":{"cluster":"hana_cluster"}} (120.0s)
          operation on cluster:hana_cluster: expected result "updated", actual "not_updated" (status "completed") (after 120s)
  ok      then  cluster: {"details.maintenance_mode":false,"name":"hana_cluster"} (0.0s)
  FAILED  then  agent_called: {"args_contain":["resource refresh"],"command":"crm"} (60.0s)
          no call of crm with resource refresh on any host since the reset (2271 calls on all hosts) (after 60s)
  ok      then  agent_called: {"args_contain":["maintenance off"],"command":"crm"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
1 specs: 0 passed, 1 failed, 0 broken (422.2s)
```

The exit code was 1. The calls of that run on node02 show two things. The rollback runs
`crm maintenance off` right after the second read. The second plan stops at the first read:

```text
  2723 2026-11-27T17:25:14.864038166Z node02   exec crm configure get_property -t maintenance-mode  -> crm-maintenance-mode (0)
  2726 2026-11-27T17:25:15.048169417Z node02   exec crm maintenance on  -> crm-maintenance-on (0)
  2727 2026-11-27T17:25:15.111950375Z node02   exec crm configure get_property -t maintenance-mode  -> crm-maintenance-mode (0)
  2730 2026-11-27T17:25:15.296087708Z node02   exec crm maintenance off  -> crm-maintenance-off (0)
  4024 2026-11-27T17:29:14.886694291Z node02   exec crm configure get_property -t maintenance-mode  -> crm-maintenance-mode (0)
```

## 9. Notes and limits

- Only the cluster scope of `clustermaintenancechange@v1` has rules. A request with
  `resource_id` or `node_id` makes the agent run `crm resource meta ...` or
  `crm node attribute ...`, which have no rule: they show as unmatched calls.
- An effect is a fixed patch, so each saptune solution has its own rule: apply and revert
  `HANA`, change to `S4HANA-DBSERVER` and back to `HANA`. Another solution has no rule.
- The model has one saptune solution for all hosts. An operation on node01 changes what
  node02 reports too. The specs assert node01 only.
- A stopped HANA instance (`hana.stopped_on`) changes `GetProcessList`,
  `GetSystemInstanceList` and the sapcontrol file name. That is all that web needs, and it is
  how the agent itself tests a stopped instance (every process GRAY). A real stopped HANA also
  changes the answers of `systemReplicationStatus.py`, `landscapeHostConfiguration.py` and
  `hdbnsutil -sr_state` (web fixture
  `test/fixtures/discovery/sap_system_discovery_database_stopped_instance.json`). The fakes keep
  the running answers there, and crm_mon still shows the SAPHana resource running.
- fakehost does not delete a file that the controller stops sending. After a stop and a reset,
  the sapcontrol folder holds both the `_1_` and the `_2_` file. The agent matches the file by
  the status code, so the extra file does not change the result.
- The saptune `given` steps first wait for the baseline (a green instance, the solution
  `HANA`), then stop HANA. The last run of the same spec left a gray instance, so the green
  instance shows that web has a discovery from after the reset.
