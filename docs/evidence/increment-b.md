<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: increment B (checks)

This file records the gate of increment B. The real Trento agent 3.2.0 runs on the two fake
hosts of the `hana-scale-up` scenario. Wanda 2.2.0 runs ten checks of `trento-checks` 1.4.0
on the cluster. Every execution completes with no gathering errors, and the results follow
the scenario model. The action `corosync-token-drift` turns one check critical.

The checks, their facts and the expected results are in `docs/checks-coverage.md`.

The output below is real. It holds no secrets: passwords, tokens and the API key stay in
`.barbecue/default/`. The agent log prints the RabbitMQ URL with its password, so this file
quotes no agent log line that holds a URL.

## Setup

- Date: 2026-11-27. Code: commit `d560fc2` on branch `fake-agents`. The specs are in the
  commit that adds this file.
- Docker Desktop 29.9.3 on an arm64 Mac, Docker Compose 5.7.1. Every image runs as
  `linux/amd64` under emulation.
- Agent: `trento-agent-3.2.0-160000.1.4.x86_64`. Server: `trento-web:3.2.0`,
  `trento-wanda:2.2.0`, `trento-checks:1.4.0`.
- The stack ran from Task 5 and Task 6 (`barbecue up --with-server`). Increment B changes no
  image and no Rust code: only templates, rules, the scenario and specs. The controller reads
  them again at each reset.

## 1. The first execution: the to-do list

The first execution ran the candidate checks on the stack before any change. Wanda completed
it in 0.3 s. Two kinds of failures showed:

- Gathering errors: `corosync-cmapctl -b` and the saptune gatherer had no rule.
- Critical results that the model caused: `156F64` (token 30000, kvm expects 5000), `A1244C`
  (consensus 36000, kvm expects 6000) and `B089BE` (SBD watchdog 5, kvm expects 15).

The call log listed the commands with no rule:

```text
$ barbecue calls --unmatched
 11983 2026-11-27T16:12:21.363723295Z node01   exec corosync-cmapctl -b  -> NO RULE (127)
 11990 2026-11-27T16:12:21.39116092Z node02   exec corosync-cmapctl -b  -> NO RULE (127)
 11992 2026-11-27T16:12:21.444571337Z node01   exec saptune --format json status --non-compliance-check  -> NO RULE (127)
 11993 2026-11-27T16:12:21.448702253Z node02   exec saptune --format json status --non-compliance-check  -> NO RULE (127)
```

Wanda reported the gathering errors per agent, for example:

```text
7E0221 agent1 {"type": "corosync-cmapctl-command-error", "message": "error while executing corosynccmap-ctl: exit status 127"}
3A59DC agent1 {"type": "saptune-cmd-error", "message": "error executing saptune command: unexpected end of JSON input"}
```

Commit `ecd4260` adds the two rules. Commit `d560fc2` gives the model the `kvm` values and
makes the drift real.

## 2. Offline: the library tests

The library tests render the answers and evaluate the expectations of the ten checks without
a stack. On the old model, the baseline test failed on the same three checks as wanda did:

```text
failing at baseline: [("156F64", false), ("A1244C", false), ("B089BE", false)]
```

On the new model:

```text
$ cargo test -p barbecue-core --test library
test corosync_cmapctl_follows_the_model ... ok
test corosync_cmapctl_parses_like_the_agent ... ok
test corosync_token_drift_fails_only_156f64 ... ok
test every_command_of_increment_b_has_a_rule ... ok
test golden_node01_corosync_cmapctl ... ok
test the_baseline_passes_every_chosen_check ... ok
test the_saptune_gatherer_reads_the_status_json ... ok
test result: ok. 23 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.05s
```

The full workspace: `cargo test --workspace` passed 165 tests. These two commands passed too:

- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo fmt --check`

What node02 answers to `corosync-cmapctl -b` (extract):

```text
$ barbecue render --scenario scenarios/hana-scale-up --host node02 --command "corosync-cmapctl -b"
nodelist.local_node_pos (u32) = 1
runtime.config.totem.consensus (u32) = 6000
runtime.config.totem.join (u32) = 60
runtime.config.totem.token (u32) = 5000
runtime.votequorum.this_node_id (u32) = 2
totem.transport (str) = udpu
```

With the old model, the template derives `token_retransmit` 2941 and `hold` 2342 from token
30000. These are the values in the agent's own fixture `corosynccmap-ctl.output`.

## 3. The specs on the live stack

The run covers increment A and increment B, to show that nothing regressed:

```text
$ barbecue test specs/increment-a specs/increment-b
PASS Increment A failover (specs/increment-a/failover.yaml, 14.3s)
  ok      given setup: reset to hana-scale-up with salt increment-a-failover, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"health":"passing","name":"hana_cluster"} (0.0s)
  ok      given cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node01"}},"name":"hana_cluster"} (0.0s)
  ok      when  act: failover (0.0s)
  ok      then  cluster: {"details.nodes":{"contains":{"hana_status":"Primary","name":"node02"}},"name":"hana_cluster"} (12.1s)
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
PASS Increment B baseline checks (specs/increment-b/baseline.yaml, 4.5s)
  ok      given setup: reset to hana-scale-up with salt increment-b-baseline-checks, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"name":"hana_cluster","provider":"kvm","type":"hana_scale_up"} (0.0s)
  ok      when  select_checks: {"checks":["156F64","A1244C","6E9B82","822E47","0B6DB2","68626E","B089BE","205AF7","3A59DC","3AD734"],"cluster":"hana_cluster"} (0.1s)
  ok      when  start_checks: {"cluster":"hana_cluster"} (0.1s)
  ok      then  execution: {"cluster":"hana_cluster","status":"completed"} (2.0s)
  ok      then  check_result: {"check":"156F64","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"A1244C","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"6E9B82","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"822E47","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"0B6DB2","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"68626E","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"B089BE","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"205AF7","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"3A59DC","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"3AD734","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  agent_called: {"args_contain":["-b"],"command":"corosync-cmapctl","host":"node01"} (0.0s)
  ok      then  agent_called: {"args_contain":["--non-compliance-check"],"command":"saptune","host":"node02"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Increment B corosync token drift (specs/increment-b/drift.yaml, 6.4s)
  ok      given setup: reset to hana-scale-up with salt increment-b-corosync-token-drift, wait for the hosts (2.1s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"name":"hana_cluster","provider":"kvm"} (0.0s)
  ok      given select_checks: {"checks":["156F64","A1244C","6E9B82","822E47","0B6DB2","68626E","B089BE","205AF7","3A59DC","3AD734"],"cluster":"hana_cluster"} (0.0s)
  ok      given start_checks: {"cluster":"hana_cluster"} (0.0s)
  ok      given check_result: {"check":"156F64","cluster":"hana_cluster","result":"passing"} (2.0s)
  ok      given check_result: {"check":"A1244C","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      given check_result: {"check":"6E9B82","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      given check_result: {"check":"822E47","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      given check_result: {"check":"0B6DB2","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      given check_result: {"check":"68626E","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      given check_result: {"check":"B089BE","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      given check_result: {"check":"205AF7","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      given check_result: {"check":"3A59DC","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      given check_result: {"check":"3AD734","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      when  act: corosync-token-drift (0.0s)
  ok      when  start_checks: {"cluster":"hana_cluster"} (0.1s)
  ok      then  check_result: {"check":"156F64","cluster":"hana_cluster","result":"critical"} (2.0s)
  ok      then  check_result: {"check":"A1244C","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"6E9B82","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"822E47","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"0B6DB2","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"68626E","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"B089BE","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"205AF7","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"3A59DC","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  check_result: {"check":"3AD734","cluster":"hana_cluster","result":"passing"} (0.0s)
  ok      then  no_unmatched_calls: true (0.0s)
5 specs: 5 passed, 0 failed, 0 broken (39.6s)
```

The exit code was 0.

## 4. What wanda recorded

These are the facts in the wanda executions of the run in section 3
(`GET /api/v2/checks/executions?group_id=<cluster>`). `agent1` is node01 and `agent2` is
node02. Long facts are cut to the values that the check reads.

The baseline spec:

```text
execution f92ef500-67cf-408f-bff6-939daa3509b8 status=completed result=passing started=2026-11-27T16:27:32.532089Z completed=2026-11-27T16:27:32.721185Z
0B6DB2 passing  agent1 sbd_pacemaker="yes"; agent2 sbd_pacemaker="yes"
156F64 passing  agent1 corosync_token_timeout=5000; agent2 corosync_token_timeout=5000
205AF7 passing  agent1 crm_config_properties={stonith-enabled=True}; agent2 crm_config_properties={stonith-enabled=True}
3A59DC passing  agent1 saptune_status={solution_enabled=['HANA'], notes_enabled=['941735', '1771258', '2684254', '1680803']}; agent2 saptune_status={solution_enabled=['HANA'], notes_enabled=['941735', '1771258', '2684254', '1680803']}
3AD734 passing  agent1 saptune_status={solution_enabled=['HANA'], notes_enabled=['941735', '1771258', '2684254', '1680803']}; agent2 saptune_status={solution_enabled=['HANA'], notes_enabled=['941735', '1771258', '2684254', '1680803']}
68626E passing  agent1 dump_sbd_devices={/dev/vdb: watchdog=15, msgwait=30}; agent2 dump_sbd_devices={/dev/vdb: watchdog=15, msgwait=30}
6E9B82 passing  agent1 cib_num_nodes=[2 items]; agent1 corosync_num_nodes=[2 items]; agent1 corosync_twonode=1; agent2 cib_num_nodes=[2 items]; agent2 corosync_num_nodes=[2 items]; agent2 corosync_twonode=1
822E47 passing  agent1 runtime_join=60; agent2 runtime_join=60
A1244C passing  agent1 corosync_consensus_timeout=6000; agent2 corosync_consensus_timeout=6000
B089BE passing  agent1 dump_sbd_devices={/dev/vdb: watchdog=15, msgwait=30}; agent2 dump_sbd_devices={/dev/vdb: watchdog=15, msgwait=30}
gathering errors: 0, timeouts: []
```

The drift spec, after the action:

```text
execution c6f325e7-21d5-442a-96cb-592a89c0663b status=completed result=critical started=2026-11-27T16:27:39.004904Z completed=2026-11-27T16:27:39.177447Z
0B6DB2 passing  agent1 sbd_pacemaker="yes"; agent2 sbd_pacemaker="yes"
156F64 critical agent1 corosync_token_timeout=30000; agent2 corosync_token_timeout=30000
205AF7 passing  agent1 crm_config_properties={stonith-enabled=True}; agent2 crm_config_properties={stonith-enabled=True}
3A59DC passing  agent1 saptune_status={solution_enabled=['HANA'], notes_enabled=['941735', '1771258', '2684254', '1680803']}; agent2 saptune_status={solution_enabled=['HANA'], notes_enabled=['941735', '1771258', '2684254', '1680803']}
3AD734 passing  agent1 saptune_status={solution_enabled=['HANA'], notes_enabled=['941735', '1771258', '2684254', '1680803']}; agent2 saptune_status={solution_enabled=['HANA'], notes_enabled=['941735', '1771258', '2684254', '1680803']}
68626E passing  agent1 dump_sbd_devices={/dev/vdb: watchdog=15, msgwait=30}; agent2 dump_sbd_devices={/dev/vdb: watchdog=15, msgwait=30}
6E9B82 passing  agent1 cib_num_nodes=[2 items]; agent1 corosync_num_nodes=[2 items]; agent1 corosync_twonode=1; agent2 cib_num_nodes=[2 items]; agent2 corosync_num_nodes=[2 items]; agent2 corosync_twonode=1
822E47 passing  agent1 runtime_join=60; agent2 runtime_join=60
A1244C passing  agent1 corosync_consensus_timeout=6000; agent2 corosync_consensus_timeout=6000
B089BE passing  agent1 dump_sbd_devices={/dev/vdb: watchdog=15, msgwait=30}; agent2 dump_sbd_devices={/dev/vdb: watchdog=15, msgwait=30}
gathering errors: 0, timeouts: []
```

The `given` execution of the drift spec (`ec8f0616`) has the same facts as the baseline. The
wanda message of `156F64` after the drift:

```text
Corosync 'token' timeout value was expected to be '5000' but configured value is '30000'
```

## 5. Negative control

A copy of `drift.yaml` replaced the action with a patch that keeps the token at 5000. The spec
must then fail, because the token does not change:

```text
$ barbecue test /tmp/bbq-tools/neg/drift-noop.yaml
FAIL Negative control token unchanged (/tmp/bbq-tools/neg/drift-noop.yaml, 32.5s)
  FAILED  then  check_result: {"check":"156F64","cluster":"hana_cluster","result":"critical"} (30.0s)
          check 156F64: expected result "critical", actual "passing" (after 30s)
1 specs: 0 passed, 1 failed, 0 broken (32.5s)
```

The exit code was 1.

## 6. Re-runs and the cluster health

The first version of `drift.yaml` asserted `health: passing` on the cluster in `given`. A spec
keeps its salt from run to run, so a re-run gets the same cluster. Web folds the last check
results into the cluster health. After one drift run, that health stays critical. The second
run of five came out broken:

```text
BROKEN  given cluster: {"health":"passing","name":"hana_cluster"} (120.0s)
        cluster hana_cluster: field `health`: expected "passing", actual "critical" (after 120s)
```

Two other runs passed only because a scheduled execution had set the health back to passing.
Web starts these executions every 5 minutes, at minute :00, :05 and so on. The spec now pins the ten check
results in `given` and does not assert the health. Five runs in a row after this change:

```text
run 1 exit=0 1 specs: 1 passed, 0 failed, 0 broken (4.5s)
run 2 exit=0 1 specs: 1 passed, 0 failed, 0 broken (4.4s)
run 3 exit=0 1 specs: 1 passed, 0 failed, 0 broken (4.4s)
run 4 exit=0 1 specs: 1 passed, 0 failed, 0 broken (4.4s)
run 5 exit=0 1 specs: 1 passed, 0 failed, 0 broken (4.4s)
```

## 7. Notes

- Web 3.2.0 starts a checks execution every 5 minutes for every cluster with selected checks.
  When the stack runs another salt, the request for the old agents waits in RabbitMQ. When a
  spec brings their identity back, the agents answer it with the model of that moment. Wanda
  picks the last execution by its start time, and this execution started before the spec
  started its own. As a result, the runner does not take it for the execution it started.
- After the action, the fake host gets the new corosync.conf through a long poll, within
  milliseconds. The spec starts the next execution after the action returns. No run showed
  the old token after the action, but the runner has no step that waits for the file sync.

## Determinism hardening

Three fixes make specs repeatable and keep the stack password out of the logs. The output
below is real and holds no secrets.

Date: 2026-11-27. I rebuilt the images and restarted the stack with `barbecue down` and
`barbecue up --with-server --build` (51 s). The project is still `barbecue-default`.

### The specs still pass

```text
$ barbecue test specs/increment-a specs/increment-b
PASS Increment A failover (specs/increment-a/failover.yaml, 12.4s)
PASS Increment A registration (specs/increment-a/registration.yaml, 2.1s)
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 12.3s)
PASS Increment B baseline checks (specs/increment-b/baseline.yaml, 4.6s)
PASS Increment B corosync token drift (specs/increment-b/drift.yaml, 6.4s)
5 specs: 5 passed, 0 failed, 0 broken (37.9s)
```

(The step lines are left out. The exit code was 0.)

### Wait for the file sync after `act` (Part A)

The runner waits until both hosts report the generation that the step returned. The `act`
step now takes 0.1 s, not 0.0 s: that is the wait. After the spec, the controller and both
hosts agree. A small throwaway program printed the numbers through the same client code that
the CLI uses:

```text
$ barbecue test --filter "Increment A failover" specs/increment-a
PASS Increment A failover (specs/increment-a/failover.yaml, 12.3s)
  ok      when  act: failover (0.1s)
1 specs: 1 passed, 0 failed, 0 broken (12.3s)
$ <GET /v1/state and GET /v1/hosts>
controller generation 12
node01 synced_generation Some(12)
node02 synced_generation Some(12)
```

### Deselect the checks at the end (Part B)

The baseline spec selects 10 checks on its cluster. After the run, web shows no selected
checks on any cluster, so web starts no execution in the background. The same program read
`GET /api/v1/clusters` with the admin login that the stack stores:

```text
$ barbecue test --filter baseline specs/increment-b
PASS Increment B baseline checks (specs/increment-b/baseline.yaml, 4.3s)
  ok      when  select_checks: {"checks":["156F64","A1244C", ... ,"3AD734"],"cluster":"hana_cluster"} (0.0s)
$ <GET /api/v1/clusters, field selected_checks>
cluster id="17a7ffc5-..." name="hana_cluster" selected_checks=[]
cluster id="20e09af6-..." name="hana_cluster" selected_checks=[]
cluster id="387be79a-..." name="hana_cluster" selected_checks=[]
cluster id="3b0f9ae5-..." name="hana_cluster" selected_checks=[]
cluster id="56e41828-..." name="hana_cluster" selected_checks=[]
cluster id="7e791833-..." name="hana_cluster" selected_checks=[]
cluster id="7efc0992-..." name="hana_cluster" selected_checks=[]
cluster id="99b1454b-..." name="hana_cluster" selected_checks=[]
```

### Mask the URL password in the agent log (Part C)

```text
$ docker compose -p barbecue-default logs node01 | grep -E 'amqp://' | head -3
node01-1  | [agent] ... INFO Subscribing agent to the facts gathering reception service agentID=a4514521-... factsEngineService=amqp://trento:***@rabbitmq:5672
node01-1  | [agent] ... INFO Subscription to the facts engine by agent done agentID=a4514521-... factsEngineService=amqp://trento:***@rabbitmq:5672
node01-1  | [agent] ... INFO Subscribing agent to the operations reception service agent_id=a4514521-... amqp_service_url=amqp://trento:***@rabbitmq:5672
$ docker compose -p barbecue-default logs node01 node02 | grep -cE 'amqp://[^ ]*:[^*/ ][^@ ]*@'
0
```
