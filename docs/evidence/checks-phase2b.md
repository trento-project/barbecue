<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: checks lane, phase 2b (live round)

Phase 2b gives imported landscapes the baselines of their environment, counts a check only
where it applies, joins the coverage of several landscapes, and runs the ASCS/ERS flip specs
on an imported landscape. This file records the live round on the stack of the checks lane
(project `checks`, port base 27000, subnet 172.31.10.0/24), on 2026-11-28.

The output below is real. It holds no secrets: agent lines with the AMQP URL are left out, and
the admin password stays in its file.

## Summary

| What | Result |
|---|---|
| `aws-landscape` coverage | 107 of 117 checks that apply. Not covered: 9 saptune checks (no saptune in the fixture), `B3DA7E` |
| `hana-scale-up-angi` coverage | 75 of 76. Not covered: `B3DA7E` |
| `hana-scale-up` coverage | 84 of 84, no call without a rule |
| Union of the three | 136 of 136 checks that apply to a landscape. 12 apply to no landscape |
| ASCS/ERS flip specs on `aws-landscape` | 9 specs: 9 passed |
| `hana-scale-up` flip specs | 5 specs: 5 passed |
| Calls without a rule, live fixes | sudo on the ASCS nodes and the HA methods of D01/D02 now have rules |

## The stack

The images were built once, at the first start. The other landscapes reused the stack and the
server: `barbecue up` without `--build` and with another `--scenario`.

```text
barbecue up --project checks --port-base 27000 --subnet 172.31.10.0/24 --with-server \
  --scenario scenarios/photofinish/aws-landscape --templates templates --build
barbecue up --project checks --port-base 27000 --subnet 172.31.10.0/24 --with-server \
  --scenario scenarios/photofinish/hana-scale-up-angi --templates templates
barbecue up --project checks --port-base 27000 --subnet 172.31.10.0/24 --with-server \
  --scenario scenarios/hana-scale-up --templates templates
```

## What web 3.2.0 sees

`barbecue trento get /api/v2/clusters` and `/api/v1/sap_systems`, after each landscape
registered. The clusters stay in web after a landscape changes, so the last answer lists all:

```text
hana_angi          hana_scale_up  azure  angi     performance_optimized
hana_cluster       hana_scale_up  kvm    classic  performance_optimized
hana_cluster_1     hana_scale_up  aws    classic  performance_optimized
hana_cost_opt      hana_scale_up  azure  classic  cost_optimized
netweaver_cluster  ascs_ers       aws    (sap_systems: NWD, filesystem_resource_based true)
NWD  ensa1  application instances 00 (vmnwdev01), 01 (vmnwdev03), 02 (vmnwdev04), 10 (vmnwdev02)
```

`hana_cost_opt` comes from an earlier run of the stopped implementer on the same database
volume. Its environment matches the detection of the loader too (azure, `hana-scale-up`).

## Coverage

```text
barbecue coverage --project checks --checks-image registry.suse.com/trento/trento-checks:1.4.0 --json
```

### aws-landscape

```text
barbecue: 148 checks, hosts vmhdbdev02 vmhdbdev01 vmnwdev04 vmnwdev01 vmnwdev03 vmnwdev02, compose project barbecue-checks
107 of 117 checks that apply here have a host where they apply with zero gathering errors and zero facts without value. 31 checks apply to no host
```

The checks not covered, on the hosts where they apply (one line per check shown):

```text
3A361F  vmhdbdev02  errors=1  saptune_status: fact gathering error: saptune-not-installed - saptune is not installed: could not get the installed saptune version: exit status 1
3A9890  vmhdbdev02  errors=1  saptune_note_verify: fact gathering error: saptune-not-installed - saptune is not installed: ...
B3DA7E  vmhdbdev02  errors=1  resource_options: fact gathering error: value-not-found - error getting value: requested field value not found: cib.configuration.rsc_defaults.meta_attributes
```

The fixture of `aws-landscape` has no saptune payload, so the importer writes no saptune, and
no baseline adds it. The 31 checks that apply to no host: angi only (7), ENSA2 (4), simple
mounts (8), and the SBD and azure checks (12), because the provider is aws.

Calls without a rule after the run:

```text
   1   vmnwdev01 exec sudo -l -U nwdadm -> NO RULE (127)
   1   vmnwdev02 exec sudo -l -U nwdadm -> NO RULE (127)
   9   vmnwdev03 exec cibadmin --query --local -> NO RULE (127)
   8   vmnwdev03 exec corosync-cmapctl -b -> NO RULE (127)
   1   vmnwdev03 exec saphostctrl -function Ping -> NO RULE (127)
   1   vmnwdev03 exec sudo -l -U nwdadm -> NO RULE (127)
   1   vmnwdev03 soap 01 HACheckConfig -> NO RULE
   1   vmnwdev03 soap 01 HAGetFailoverConfig -> NO RULE
   9   vmnwdev04 exec cibadmin --query --local -> NO RULE (127)
   8   vmnwdev04 exec corosync-cmapctl -b -> NO RULE (127)
   1   vmnwdev04 exec saphostctrl -function Ping -> NO RULE (127)
   1   vmnwdev04 exec sudo -l -U nwdadm -> NO RULE (127)
   1   vmnwdev04 soap 02 HACheckConfig -> NO RULE
   1   vmnwdev04 soap 02 HAGetFailoverConfig -> NO RULE
```

`vmnwdev03` and `vmnwdev04` are in no cluster: a check execution never asks them. Commit
391cd22 answers the two other kinds: sudo on the ASCS/ERS nodes (empty sudoers in the
`ascs-ers` baseline) and the HA web methods of an instance without HA data (a SOAP fault).
After a reset, the same gatherers on the same hosts:

```text
$ docker compose -p barbecue-checks exec -T vmnwdev01 trento-agent facts gather --gatherer sudoers@v1
Value:
[]
$ docker compose -p barbecue-checks exec -T vmnwdev03 trento-agent facts gather --gatherer sapcontrol@v1 --argument HACheckConfig
... ERROR fact gathering error: sapcontrol-webmethod-error - error executing sapcontrol webmethod: argument HACheckConfig for NWD/D01: HTTP Status 500: ...<faultstring>barbecue: the instance 01 has no HA interface (no service/halib)</faultstring>...
Value:
#{}
$ barbecue calls --project checks
  3238 ... vmnwdev01 exec sudo -l -U nwdadm  -> sudo-list (0)
  3268 ... vmnwdev03 soap 01 HACheckConfig  -> ha-check-config-no-ha
```

The agent logs the fault and leaves the instance out, as for a HANA instance.

### hana-scale-up-angi

```text
barbecue: 148 checks, hosts vmangi02 vmangi01, compose project barbecue-checks
75 of 76 checks that apply here have a host where they apply with zero gathering errors and zero facts without value. 72 checks apply to no host
```

```text
B3DA7E  vmangi02  errors=1  resource_options: fact gathering error: value-not-found - error getting value: requested field value not found: cib.configuration.rsc_defaults.meta_at
B3DA7E  vmangi01  errors=1  resource_options: fact gathering error: value-not-found - error getting value: requested field value not found: cib.configuration.rsc_defaults.meta_at
```

No call without a rule after the run.

### hana-scale-up

```text
barbecue: 148 checks, hosts node01 node02, compose project barbecue-checks
84 of 84 checks that apply here have a host where they apply with zero gathering errors and zero facts without value. 64 checks apply to no host
```

No call without a rule after the run. In phase 2a, the HA web methods of the HANA instance left
8 calls without a rule. The fault rules of commit 8078719 answer them now.

### The union

```text
$ barbecue coverage --merge cov-hsu.json cov-aws.json cov-angi.json
...
136 of 136 checks that apply to a landscape have a clean host there. 12 apply to no landscape: 0D636F 1E91FF 3AA324 3EB4C0 62A0E0 801E6A 805CA4 83952D AFDA1E DAD58C F0337F F55857
```

The exit code is 0. The full matrix is in `docs/checks-coverage.md`.

## Flip specs

### ASCS/ERS on aws-landscape

The specs were in `specs/checks/` for this run. They moved to `specs/checks/aws-landscape/`
afterwards, so that `barbecue test specs/checks` runs on one stack.

```text
barbecue test --project checks specs/checks/{ascsers_cluster,sap_profiles,sapcontrol,sapservices}.yaml \
  specs/checks/{groups,dir_scan,fstab,passwd,disp-work}.yaml
```

```text
PASS Checks flip ascsers_cluster (specs/checks/ascsers_cluster.yaml, 6.8s)
  ok      given check_result: {"check":"0AA227","cluster":"netweaver_cluster","result":"warning"} (2.1s)
  ok      when  patch: [{"append":{"path":"clusters[name=netweaver_cluster].cib.configuration.crm_config.cluster_property_set[id=cib-bootstrap-options]","value":{"attrs":{"id":"cib-bootstrap-options-priority-fencing-delay","name":"priority-fencing-delay","value":"30"},"tag":"nvpair"}}}] (0.1s)
  ok      then  check_result: {"check":"0AA227","cluster":"netweaver_cluster","result":"passing"} (2.0s)
PASS Checks flip sap_profiles (specs/checks/sap_profiles.yaml, 6.6s)
  ok      given check_result: {"check":"810D2E","cluster":"netweaver_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"unset":{"path":"hosts[name=vmnwdev01].sap.ha_profiles.ascs[\"service/halib\"]"}}] (0.1s)
  ok      then  check_result: {"check":"810D2E","cluster":"netweaver_cluster","result":"critical"} (2.0s)
PASS Checks flip sapcontrol (specs/checks/sapcontrol.yaml, 6.6s)
  ok      given check_result: {"check":"A8196A","cluster":"netweaver_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"set":{"path":"hosts[name=vmnwdev01].sap.ha_check_config[0].state","value":"SAPControl-HA-ERROR"}}] (0.1s)
  ok      then  check_result: {"check":"A8196A","cluster":"netweaver_cluster","result":"critical"} (2.0s)
PASS Checks flip sapservices (specs/checks/sapservices.yaml, 6.7s)
  ok      given check_result: {"check":"979BF8","cluster":"netweaver_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"append":{"path":"hosts[name=vmnwdev01].sap.sapservices","value":"systemctl --no-ask-password start SAPNWD_00 # sapstartsrv pf=/usr/sap/NWD/SYS/profile/NWD_ASCS00_sapnwdas"}}] (0.1s)
  ok      then  check_result: {"check":"979BF8","cluster":"netweaver_cluster","result":"warning"} (2.0s)
PASS Checks flip groups (specs/checks/groups.yaml, 6.6s)
  ok      given check_result: {"check":"73BB51","cluster":"netweaver_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"set":{"path":"hosts[name=vmnwdev01].os.groups.sapsys.users","value":[]}}] (0.2s)
  ok      then  check_result: {"check":"73BB51","cluster":"netweaver_cluster","result":"critical"} (2.0s)
PASS Checks flip dir_scan (specs/checks/dir_scan.yaml, 6.6s)
  ok      given check_result: {"check":"972BE0","cluster":"netweaver_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"merge":{"path":"hosts[name=vmnwdev01]","value":{"files":{"/etc/systemd/system/multi-user.target.wants/SAPNWD_00.service":{"content":"[Unit]\nDescription=SAP Instance SAPNWD_00\n"}}}}}] (0.1s)
  ok      then  check_result: {"check":"972BE0","cluster":"netweaver_cluster","result":"critical"} (2.0s)
PASS Checks flip fstab (specs/checks/fstab.yaml, 6.6s)
  ok      given check_result: {"check":"E090D8","cluster":"netweaver_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"set":{"path":"hosts[name=vmnwdev01].os.fstab[1].fs_type","value":"nfs4"}}] (0.1s)
  ok      then  check_result: {"check":"E090D8","cluster":"netweaver_cluster","result":"warning"} (2.0s)
PASS Checks flip passwd (specs/checks/passwd.yaml, 6.6s)
  ok      given check_result: {"check":"1F877F","cluster":"netweaver_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"unset":{"path":"hosts[name=vmnwdev01].os.users.sapadm"}}] (0.1s)
  ok      then  check_result: {"check":"1F877F","cluster":"netweaver_cluster","result":"critical"} (2.0s)
PASS Checks flip disp+work (specs/checks/disp-work.yaml, 6.7s)
  ok      given check_result: {"check":"9C7296","cluster":"netweaver_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"set":{"path":"hosts[name=vmnwdev01].sap.disp_work.NWD.kernel_release","value":"720"}}] (0.2s)
  ok      then  check_result: {"check":"9C7296","cluster":"netweaver_cluster","result":"warning"} (2.0s)
9 specs: 9 passed, 0 failed, 0 broken (59.8s)
```

Each spec also passes `no_unmatched_calls`.

### hana-scale-up

The baselines of `hana-scale-up` changed shape (the `saptune-hana` baseline, `sap.global_ini`,
`per_sid`), and `ini_files.yaml` patches a new path. So the five specs ran again:

```text
barbecue test --project checks specs/checks/{hosts,verify_password,saphostctrl,ini_files,sudoers}.yaml
PASS Checks flip hosts (specs/checks/hosts.yaml, 10.6s)
PASS Checks flip verify_password (specs/checks/verify_password.yaml, 10.6s)
PASS Checks flip saphostctrl (specs/checks/saphostctrl.yaml, 10.6s)
PASS Checks flip ini_files (specs/checks/ini_files.yaml, 10.7s)
PASS Checks flip sudoers (specs/checks/sudoers.yaml, 10.7s)
5 specs: 5 passed, 0 failed, 0 broken (53.2s)
```

## Cleanup

```text
$ barbecue down --project checks --volumes
 Volume barbecue-checks_postgres-data Removed
 Network barbecue-checks_barbecue Removed
Stack barbecue-checks is down.
$ docker rmi barbecue/fakehost:rpm-3.2.0-checks barbecue/controller:local-checks
```

No container, volume or network of `barbecue-checks` is left. The shared image
`registry.suse.com/trento/trento-checks:1.4.0` stays.

## Fix round 1: the variant aws-ensa2-simple-mount

A fresh stack (images built again, new database volume) on the hand-made variant:

```text
barbecue up --project checks --port-base 27000 --subnet 172.31.10.0/24 --with-server \
  --scenario scenarios/variants/aws-ensa2-simple-mount --templates templates --build
barbecue coverage --project checks --checks-image registry.suse.com/trento/trento-checks:1.4.0 --json
```

What web 3.2.0 sees:

```text
netweaver_cluster  ascs_ers       aws  sap_systems: NWD filesystem_resource_based false
hana_cluster_1     hana_scale_up  aws
NWD  ensa2
```

The run (exit 1: one landscape does not reach the whole catalog):

```text
barbecue: 148 checks, hosts vmhdbdev02 vmhdbdev01 vmnwdev04 vmnwdev01 vmnwdev03 vmnwdev02, compose project barbecue-checks
112 of 122 checks that apply here have a host where they apply with zero gathering errors and zero facts without value. 26 checks apply to no host
```

`missing_envs` is empty: web knew every host and had attached both nodes to their clusters.
The 12 checks that no imported landscape reaches:

```text
0D636F  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
AFDA1E  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
F0337F  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
F55857  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
1E91FF  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
3AA324  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
3EB4C0  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
62A0E0  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
801E6A  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
805CA4  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
83952D  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
DAD58C  applies on vmnwdev01, vmnwdev02  clean on vmnwdev01, vmnwdev02
```

Not covered on the variant, as on `aws-landscape`: the 9 saptune checks (no saptune in the
copied fixture) and `B3DA7E`. Calls without a rule: only `vmnwdev03` and `vmnwdev04`, which are
in no cluster (`cibadmin`, `corosync-cmapctl`, `saphostctrl -function Ping`, `sudo`).

The union of the four reports, with the empty allowlist:

```text
$ barbecue coverage --checks-image registry.suse.com/trento/trento-checks:1.4.0 \
    --merge cov-hsu.json cov-aws.json cov-angi.json cov-variant.json
...
148 of 148 checks that apply to a landscape have a clean host there
```

The exit code is 0. With the allowlist of 12 entries before the variant, the same merge of the
three earlier reports exits 0. With an empty allowlist it exits 1 and names the 12 checks:
`Not in the allowlist: 0D636F 1E91FF 3AA324 ...`.

Cleanup: `barbecue down --project checks --volumes`, both lane images removed.
