<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Operations

Trento 3.2 can run 15 operations on hosts, clusters, SAP systems and databases. Web asks wanda,
wanda sends the operation to an agent, and the agent runs commands or SAPControl calls on its
host. On a fake host, the rules of those commands carry effects: changes of the model. So the
check that the agent does after the change, and every later discovery, see the new state.

Each operation has a spec in `specs/operations/` or `specs/increment-c/`. Each spec ran live
through web 3.2.0 and wanda 2.2.0 (For developers: `docs/evidence/ops-phase1.md` and
`docs/evidence/ops-phase2.md`).

## The 15 operations

| Operation | Target | Parameters | Change |
|---|---|---|---|
| `cluster_maintenance_change` | `{ cluster }` | `maintenance` | The whole cluster goes in or out of maintenance mode. |
| `cluster_maintenance_change` | `{ cluster }` | `maintenance`, `resource_id` | One resource goes in or out of maintenance. |
| `cluster_maintenance_change` | `{ cluster }` | `maintenance`, `node_id` | One node goes in or out of maintenance. |
| `cluster_resource_refresh` | `{ cluster }` | `resource_id`, `node_id` (both optional) | Nothing: `crm resource refresh` answers success. |
| `cluster_host_stop` | `{ cluster, host }` | none | The cluster stack of the host stops. The DC (designated coordinator, the node that makes the cluster decisions) moves to another online node. |
| `cluster_host_start` | `{ cluster, host }` | none | The cluster stack of the host starts, after one more `crm_mon -1` call. |
| `pacemaker_enable` | `{ cluster, host }` | none | `pacemaker.service` becomes `enabled`. |
| `pacemaker_disable` | `{ cluster, host }` | none | `pacemaker.service` becomes `disabled`. |
| `saptune_solution_apply` | `{ host }` | `solution` | The applied saptune solution. |
| `saptune_solution_change` | `{ host }` | `solution` | The applied saptune solution. |
| `reboot` | `{ host }` | none | A reboot is scheduled. 10 s later the agent stops, 40 s later it runs again. |
| `sap_instance_start` | `{ sap_system, host, instance_number }` | none | The instance turns YELLOW, then GREEN. |
| `sap_instance_stop` | `{ sap_system, host, instance_number }` | none | The instance turns YELLOW, then GRAY. |
| `sap_system_start` | `{ sap_system }` | `instance_type` | The instances of that type turn YELLOW, then GREEN. |
| `sap_system_stop` | `{ sap_system }` | `instance_type` | The instances of that type turn YELLOW, then GRAY. |
| `database_start` | `{ database }` | none | The HANA instances of one site turn YELLOW, then GREEN. |
| `database_stop` | `{ database }` | none | The HANA instances of one site turn YELLOW, then GRAY. |

Cluster maintenance counts as one operation with three scopes. `instance_type` is `all`,
`abap`, `j2ee` or `scs`. The other operations each count once, so the table has 17 rows for 15
operations.

A spec requests an operation like this (`specs/increment-c/cluster-maintenance.yaml`):

```yaml
when:
  - request_operation:
      operation: cluster_maintenance_change
      target: { cluster: hana_cluster }
      params: { maintenance: true }
then:
  - operation: { target: { cluster: hana_cluster }, result: updated, within: 120s }
  - cluster: { name: hana_cluster, details.maintenance_mode: true, within: 120s }
  - agent_called: { command: crm, args_contain: ["maintenance on"] }
```

`updated` is the result of a successful operation in wanda. The run of this spec:

```text
$ barbecue test --project docs specs/increment-c/cluster-maintenance.yaml
PASS Increment C cluster maintenance (specs/increment-c/cluster-maintenance.yaml, 10.4s)
  ok      given setup: reset to hana-scale-up with salt increment-c-cluster-maintenance, wait for the hosts (6.2s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"details.maintenance_mode":false,"name":"hana_cluster"} (0.0s)
  ok      when  request_operation: {"operation":"cluster_maintenance_change","params":{"maintenance":true},"target":{"cluster":"hana_cluster"}} (0.0s)
  ok      then  operation: {"result":"updated","target":{"cluster":"hana_cluster"}} (2.1s)
  ok      then  cluster: {"details.maintenance_mode":true,"name":"hana_cluster"} (0.0s)
  ok      then  agent_called: {"args_contain":["maintenance on"],"command":"crm"} (0.0s)
  ok      then  request_operation: {"operation":"cluster_maintenance_change","params":{"maintenance":false},"target":{"cluster":"hana_cluster"}} (0.0s)
  ok      then  operation: {"result":"updated","target":{"cluster":"hana_cluster"}} (2.0s)
  ok      then  cluster: {"details.maintenance_mode":false,"name":"hana_cluster"} (0.0s)
  ok      then  agent_called: {"args_contain":["resource refresh"],"command":"crm"} (0.0s)
  ok      then  agent_called: {"args_contain":["maintenance off"],"command":"crm"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
1 specs: 1 passed, 0 failed, 0 broken (10.4s)
```

The agent turned maintenance on, web showed it, and the agent turned it off again after a
resource refresh.

## Which scenario runs which operation

The cluster, saptune, pacemaker and reboot operations run on `hana-scale-up`. The SAP and
database operations need an imported scenario, because their rules answer the SAPControl calls
of imported instances (`host.sap.systems`). Their specs use `single-hana-single-app`:

```text
barbecue up --with-server --scenario scenarios/photofinish/single-hana-single-app --templates templates
barbecue test specs/operations/database-start.yaml specs/operations/database-stop.yaml
```

## What web requires first

Web refuses an operation on hosts that are not in the right state. The `given` part of each
spec puts the model in that state and waits until web shows it:

| Operation | What web 3.2.0 requires |
|---|---|
| `saptune_solution_apply`, `saptune_solution_change` | The HANA instance of the host is stopped. The specs apply `hana-stop-node01`. |
| `reboot` | The instances of the host are stopped, its cluster stack is offline, and `pacemaker.service` is not enabled. |
| `cluster_host_start` | The cluster stack of the host is offline. The spec applies `cluster-stop-node02`. |
| `database_stop` | The ABAP and J2EE instances of its SAP systems are stopped. |
| SAP and database operations on a clustered instance | The cluster or the resource is in maintenance. |

## Changes that take time

Some changes do not happen at once. The rules defer them with `after`: an effect waits for a
number of calls of a rule, or for a number of seconds. Deferred effects never depend on the
speed of the machine for their order, so the tests stay deterministic.

- **SAP start and stop.** The command adds a step to `sap_control.commands` in the model. After
  the next `GetProcessList` call on the host, the instances turn YELLOW. After the second call,
  they reach GREEN or GRAY. The agent polls `GetProcessList` while it waits, so it sees the real
  sequence.
- **Cluster start.** The start applies after the next `crm_mon -1` call on the host. The first
  check of the agent still finds the stack down, as on a real node that takes a moment to join.
- **Reboot.** `shutdown -r +1 <message>` schedules the reboot at once, and the file
  `/run/systemd/shutdown/scheduled` appears. After 10 seconds, the agent stops, unless
  `shutdown -c` cancelled the reboot. After 40 seconds, the agent runs again.

`GET /v1/state` on the controller lists the deferred effects under `pending`. This run used a
controller without Docker and without a token, started in the root of the checkout:

```text
barbecue controller --scenario scenarios/hana-scale-up --templates templates --listen 127.0.0.1:30900 &
```

It sent `shutdown -r +1` through a `shutdown` shim as node02. A shim is a link to the `fakehost`
binary. Follow [For developers: Set up a scratch copy](../dev/extending.md#set-up-a-scratch-copy)
first: it builds the binaries and creates the link `/tmp/barbecue-scratch/shims/shutdown` that the
command below uses.

```text
$ BARBECUE_CONTROLLER=http://127.0.0.1:30900 BARBECUE_HOST=node02 /tmp/barbecue-scratch/shims/shutdown -r +1 "Trento host reboot"
Reboot scheduled, use 'shutdown -c' to cancel.
$ curl -s http://127.0.0.1:30900/v1/state | python3 -c 'import json, sys; print(json.dumps(json.load(sys.stdin)["pending"], indent=2))'
[
  {
    "source": "rule shutdown-reboot: library action host-reboot",
    "host": "node02",
    "after": {
      "seconds": 10
    },
    "calls_left": null,
    "due_in_ms": 9981,
    "expires_in_ms": null,
    "effect": {
      "action": "host-reboot",
      "index": 1,
      "with": {
        "host": "node02",
        "message": "Trento host reboot"
      }
    }
  },
  ...
]
```

The output is shortened to the first effect. The list has three, and each counts from the
command: `agent.running` becomes `false` after 10 seconds, the shutdown mark goes after 10 seconds
too, and `agent.running` becomes `true` again after 40 seconds. Twelve seconds later, only the
last effect was left (due in about 28 seconds), and the model said that the agent of node02 was
stopped:

```text
$ curl -s http://127.0.0.1:30900/v1/state | python3 -c 'import json, sys; s = json.load(sys.stdin); print(len(s["pending"]), next(h for h in s["model"]["hosts"] if h["name"] == "node02")["agent"])'
1 {'running': False}
```

The controller of a stack from `barbecue up` requires its token. These `curl` commands work only
on a controller that you start yourself without `--token`.

## The agent bounce of a reboot

A container does not reboot. barbecue stops and starts the agent instead:

1. The library action `host-reboot` sets `hosts[name=<host>].agent.running` to `false` after
   10 seconds.
2. fakehost reads the value at its next file sync and stops the agent. A stopped agent sends no
   heartbeat, and web marks the host as critical.
3. After 40 seconds, the value is `true` again, and fakehost starts the agent.

The agent must not stop at once: it reports the result of the operation to wanda first. Web
marks a heartbeat critical after 6 seconds without one and checks every 10 seconds. So the 30
seconds without the agent are enough for web to see it. In the live runs, web showed the host
as critical 14 to 17 seconds after the operation. It showed the host as passing again after 41
to 42 seconds.

## Limits

- The SAP and database operations do not change the cluster trees. Web allows them on a
  clustered instance only in maintenance, and in maintenance Pacemaker does not watch the
  resources.
- The maintenance of a resource or a node changes crm_mon, which web reads. On a real cluster, crmsh
  also writes CIB attributes (the CIB is the cluster information base, the Pacemaker configuration). barbecue leaves them as they are.
- A cluster stop leaves the resources as they are, and checks still get answers on the stopped
  node.
- The reboot is faster than on a real host: 10 seconds instead of the minute that
  `shutdown -r +1` asks for.
