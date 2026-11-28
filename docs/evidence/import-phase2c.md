<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: import lane, phase 2c

This file records the live checks of phase 2c of the import lane: the photofinish entries as
scenarios and named actions, their specs, `barbecue photofinish` and `barbecue agent`.

The output below is real. It holds no secrets. The CLI read the stack credentials itself,
and this file quotes no agent log line.

Setup: Docker Desktop on an arm64 Mac, every image `linux/amd64` under emulation. Own stack:
project `import` (compose project `barbecue-import`), port base 25000, subnet
172.31.8.0/24. The CLI is the host build of the worktree
(`/Volumes/workspace/barbecue-target/import/debug/barbecue`). The live loop cap applies:
each base folder once on one stack, at most five transition specs, and one short server
sequence. Every other spec of `specs/photofinish/` is offline-tested and listed for CI.

## The 11 base folders on a collector stack

One stack, rebuilt once at the start (the first `up` took 229 s with the image build). Each
other landscape got `barbecue down` and `barbecue up` without `--build` (9 s to 16 s), then
the spec of its folder entry. Each spec compares all six discovery types of every host with
the fixture folder and the expected differences of its `ids.yaml`. Cluster and SAP system
Ids compare through the ID map.

```text
$ barbecue up --project import --collector --port-base 25000 --subnet 172.31.8.0/24 \
    --templates templates --scenario scenarios/photofinish/<folder> [--build]
$ barbecue test --project import specs/photofinish/<folder>/<entry>.yaml
```

| Folder | Spec | Result | Unmatched calls |
|---|---|---|---|
| sap-system-java | java-system.yaml | PASS 2.2 s | 0 |
| hana-scale-up-angi | hana-scale-up-angi.yaml | PASS 2.2 s | 0 |
| hana-diskless-sbd | hana-diskless-sbd.yaml | PASS 2.3 s | 0 |
| hana-scale-up-multi-tier | hana-scale-up-multi-tier.yaml | PASS 2.2 s | 0 |
| hana-scale-up-cost-opt | hana-scale-up-cost-opt.yaml | PASS 2.2 s | 0 |
| single-hana-single-app | single-hana-single-app.yaml | PASS 2.2 s | 0 |
| multi-tenant | multi-tenant.yaml | PASS 2.1 s | 0 |
| hana-scale-out | hana-scale-out.yaml | PASS 2.2 s | 0 |
| aws-landscape | aws-landscape.yaml | PASS 2.2 s | 0 |
| gcp-landscape | gcp-landscape.yaml | PASS 2.1 s | 0 |
| healthy-27-node-SAP-cluster | healthy-27-node-SAP-cluster.yaml | PASS 6.6 s | 0 |

One spec, as printed:

```text
PASS photofinish hana-scale-out (specs/photofinish/hana-scale-out/hana-scale-out.yaml, 2.2s)
  ok      given setup: reset to hana-scale-out with salt photofinish-hana-scale-out, wait for the host payloads (2.1s)
  ok      when  act: hana-scale-out (0.1s)
  ok      then  payloads_match: {"fixture":"../../../crates/barbecue/tests/fixtures/photofinish/hana-scale-out","ids":"../../../scenarios/photofinish/hana-scale-out/ids.yaml"} (0.0s)
1 specs: 1 passed, 0 failed, 0 broken (2.2s)
```

The specs pass fast because the agents send every discovery when they start after the reset
of the setup. The round-trip of healthy-27-node-SAP-cluster shows what the comparison does
(taken after `barbecue photofinish healthy-27-node-SAP-cluster`, which reset the stack):

```text
$ barbecue roundtrip --project import \
    --fixture crates/barbecue/tests/fixtures/photofinish/healthy-27-node-SAP-cluster --wait 180s
barbecue: expecting the differences of .../scenarios/photofinish/healthy-27-node-SAP-cluster/ids.yaml
barbecue: waiting for 151 payloads of 27 hosts
vmhdbprd01 ha_cluster_discovery: equal, 1 expected difference (9cd46919-5f19-59aa-993e-cf3736c71053_ha_cluster_discovery.json)
vmiscsi01-2 host_discovery: equal, 1 expected difference (9a26b6d0-6e72-597c-9fe5-152a6875f214_host_discovery.json)
vmiscsi01-3 host_discovery: equal, 1 expected difference (f0c808b3-d869-5192-a944-20f66a6a8449_host_discovery.json)
151 payloads, no differences
exit 0
```

The other 148 lines say `equal`. The three expected differences are those of phase 2b:
the SBD device outside `SBD_DEVICE`, and the host names of the second and third `vmiscsi01`.

## Five transitions on healthy-27-node-SAP-cluster

Each transition spec loads the first entry, checks its payloads, applies the revert of the
first entry and the second entry, and checks the payloads of the second entry.

| Transition | Kind | Result |
|---|---|---|
| sap-systems-overview-NWD-00-absent to -present | instance absent and present | PASS 24.7 s |
| sap-systems-overview-moved to -revert-moved | instance moved and reverted | PASS 26.4 s (see below) |
| cluster-1-SOK to cluster-1-SFAIL | system replication SOK and SFAIL | PASS 30.3 s |
| host-vmhdbprd01-saptune-compliant to -not-compliant | saptune state | PASS 24.7 s |
| cluster-state-idle to cluster-state-transition-engine | cluster state | PASS 18.8 s |

The payload checks of these specs waited 6 s to 12 s for the agents' next discovery, so
they compared new payloads.

### The moved transition: two findings

The first run of the moved transition passed in 9 s, with both payload checks done at once.
An offline test that I added after the run showed why (`the_first_entry_of_every_transition_fails_the_second`):

- The moved file lists NWD twice. The expected differences covered the whole instance list
  of NWD, so the check was not able to fail on it. An expected difference can now carry the value
  that the agent sends, and the merged instance list compares exactly.
- revert-moved compared only vmnwdev01, which moved did not change. A `-revert-` entry now
  also compares the base files of the payloads that it gives back (`checks`).
- cluster-sbd-unhealthy to -healthy had the same flaw: the unhealthy device is not in
  `SBD_DEVICE`, so agent 3.2.0 never reports it. That transition spec is gone, and the
  catalog note says why.

With the exact check, the live rerun failed:

```text
BROKEN  given payloads_match: {"entry":"sap-systems-overview-moved", ...} (120.2s)
        vmnwdev02 sap_system_discovery: 41 differences, 2 expected differences (fb2c6b8a-9915-5969-a6b7-8b5a42de1971_sap_system_discovery_MOVED.json)
          $[0].Instances[0].Name: fixture "ASCS00", collected "ERS10"
          ...
          $[0].Instances[1]: fixture {"HdbnsutilSRstate":null,"Host":"vmnwdev02","HostConfiguration":null,"Name":"ERS10", ..., collected missing
```

The agent on vmnwdev02 sent only ERS10. fakehost opens the SAPControl sockets of
`sap_instances` when the container starts, so the moved ASCS00 had no socket. Now every
landscape opens the sockets of every SAP instance that its entries can add, and no action
changes `sap_instances` (a test checks both). A socket without an instance answers a SOAP
fault through a rule, as a host without sapstartsrv does. After `barbecue down` and `up`
of healthy-27 (no rebuild: only scenarios and templates changed):

```text
PASS photofinish transition sap-systems-overview-moved to sap-systems-overview-revert-moved (..., 26.4s)
  ok      given setup: reset to healthy-27-node-SAP-cluster ... (5.5s)
  ok      given act: sap-systems-overview-moved (0.7s)
  ok      given payloads_match: {"entry":"sap-systems-overview-moved", ...}
  ok      when  act: revert-sap-systems-overview-moved (0.7s)
  ok      when  act: sap-systems-overview-revert-moved (0.7s)
  ok      then  payloads_match: {"entry":"sap-systems-overview-revert-moved","files":[".../7269ee51-..._sap_system_discovery.json",".../fb2c6b8a-..._sap_system_discovery.json"], ...}
1 specs: 1 passed, 0 failed, 0 broken (26.4s)
```

The cluster-state transition got exact DC values in the same change, so it ran once more
and passed (18.8 s).

## `barbecue photofinish` on the collector stack

```text
$ barbecue photofinish --project import healthy-27-node-SAP-cluster
barbecue: healthy-27-node-SAP-cluster is a whole fleet of healthy-27-node-SAP-cluster: resetting the stack
Applied photofinish entry healthy-27-node-SAP-cluster to healthy-27-node-SAP-cluster: after a reset, action healthy-27-node-SAP-cluster, generation 12.
$ barbecue photofinish --project import sap-systems-overview-moved
Applied photofinish entry sap-systems-overview-moved to healthy-27-node-SAP-cluster: 0 values restored, action sap-systems-overview-moved, generation 13.
$ barbecue photofinish --project import run --url http://localhost/api/v1/collect sap-systems-overview-revert-moved
barbecue: giving 2 values of sap-systems-overview-revert-moved their base values
Applied photofinish entry sap-systems-overview-revert-moved to healthy-27-node-SAP-cluster: 2 values restored, action sap-systems-overview-revert-moved, generation 15.
```

The SAPControl calls of vmnwdev02 on socket 00 show the instance arrive and go:
`get-instance-properties-imported` while moved applied, then
`get-instance-properties-no-instance` (the fault rule) after the revert. No call was
unmatched after the reset.

## The web e2e glue on a stack with a Trento server

One short sequence on demo, as the web e2e suite uses it: load a fleet, load a single-host
entry on top, stop an agent and see web mark it critical, start it again, and load a fleet
whose hosts appear later. The hosts come from web: `barbecue trento get /api/v1/hosts`,
counted by a small script (hosts, hosts with a passing heartbeat, and vmhdbprd01).

```text
$ barbecue up --project import --with-server --port-base 25000 --subnet 172.31.8.0/24 \
    --templates templates --scenario scenarios/photofinish/demo
up exit 0 in 21s
paused hosts in the up report: 49
hosts 0 passing 0

$ barbecue photofinish --project import healthy-27-node-SAP-cluster
Applied photofinish entry healthy-27-node-SAP-cluster to demo: 0 values restored, action healthy-27-node-SAP-cluster, generation 3.
after 12s: hosts 27 passing 27

$ barbecue photofinish --project import run --url "http://localhost:25000/api/v1/collect" host-vmhdbprd01-saptune-not-compliant
Applied photofinish entry host-vmhdbprd01-saptune-not-compliant to demo: 0 values restored, action host-vmhdbprd01-saptune-not-compliant, generation 4.
after 7s: hosts 27 passing 27 | vmhdbprd01 heartbeat passing saptune not compliant

$ barbecue agent stop --project import vmhdbprd01
Stopped the agents of vmhdbprd01: generation 6.
after 10s: hosts 29 passing 28 | vmhdbprd01 heartbeat critical saptune not compliant

$ barbecue agent start --project import 9cd46919-5f19-59aa-993e-cf3736c71053
Started the agents of vmhdbprd01: generation 7.
after 4s: hosts 29 passing 29 | vmhdbprd01 heartbeat passing saptune not compliant

$ barbecue photofinish --project import hana-scale-up-cost-opt
Applied photofinish entry hana-scale-up-cost-opt to demo: 0 values restored, action hana-scale-up-cost-opt, generation 5.
after 10s: hosts 29 passing 29

$ barbecue status --project import
Scenario demo (salt demo), generation 7, unmatched calls 0
```

The two cost-opt hosts appeared after their entry ran. The agent check ran after the cost-opt
step (29 hosts): my first script put `--project` before `stop`, which clap rejects, so I ran
that part again with the right argument order. The stack, its volumes and its two images are
gone.

## Not run live: the list for CI

Collector stack per landscape (`barbecue up --collector --scenario
scenarios/photofinish/<landscape> --templates templates`, then `barbecue test
specs/photofinish/<landscape>`):

- healthy-27-node-SAP-cluster: 68 entry specs of files and 18 transition specs (every spec of
  the folder except the 6 that ran live).
- demo: `demo.yaml` (49 hosts).
- hana-scale-up-angi: `cluster-hana-scale-up-angi-failover.yaml`.

Server stack (`barbecue up --with-server --scenario
scenarios/photofinish/healthy-27-node-SAP-cluster --templates templates`, then `barbecue test
specs/photofinish/healthy-27-node-SAP-cluster/server`): the 8 restore specs.

Every one of them loads and runs offline with the agent stand-in in
`crates/barbecue/tests/photofinish_entries.rs`.

## Merge job and fix round 1: one server stack of single-hana-single-app

After the merge of fake-agents and fix round 1, one server stack (images rebuilt once,
236 s). `barbecue photofinish` with photofinish's command line waits by default, an agent
stopped on purpose stays stopped through the fleet reset, and two SAP operation specs run
back to back with salted identities.

```text
$ barbecue photofinish --project import run --url "http://localhost:25000/api/v1/collect" single-hana-single-app
barbecue: single-hana-single-app is a whole fleet of single-hana-single-app: resetting the stack
barbecue: web shows single-hana-single-app after 10.6s
Applied photofinish entry single-hana-single-app to single-hana-single-app: after a reset, action single-hana-single-app, generation 4.
web hosts: trento-hana01 passing, trento-vmnetweaver01 passing

$ barbecue agent stop --project import trento-vmnetweaver01
$ barbecue photofinish --project import --wait single-hana-single-app
barbecue: web shows single-hana-single-app after 10.6s
web hosts (20 s later): trento-hana01 passing, trento-vmnetweaver01 critical
$ barbecue agent start --project import trento-vmnetweaver01

$ barbecue test --project import specs/operations/database-stop.yaml specs/operations/sap-instance-stop.yaml
PASS Operations database stop (specs/operations/database-stop.yaml, 43.0s)
  ok      given setup: reset to single-hana-single-app with salt operations-database-stop, wait for the hosts (16.3s)
  ...
  ok      then  operation: {"result":"updated","target":{"database":"PRD"}} (20.5s)
  ok      then  no_unmatched_calls: true (0.0s)
PASS Operations SAP instance stop (specs/operations/sap-instance-stop.yaml, 24.4s)
  ok      given setup: reset to single-hana-single-app with salt operations-sap-instance-stop, wait for the hosts (12.2s)
  ok      given sap_system: {"application_instances":{"contains":{"instance_number":"01","status":"green"}},"sid":"HA1"} (0.0s)
  ...
  ok      then  no_unmatched_calls: true (0.0s)
2 specs: 2 passed, 0 failed, 0 broken (67.3s)
```

The stack held three identities of the landscape in turn: the fixture one (up and
photofinish), then one per spec salt. After the second spec web listed two hosts, those of the
last salt: the setups deregistered the hosts of the earlier identities. The second spec found
its application instance at once, so web associated it with one database. Unmatched calls 0.
The stack, its volumes and its two images are gone.
