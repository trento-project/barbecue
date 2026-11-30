<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Check coverage

This document describes how barbecue answers the checks of `trento-checks` 1.4.0. It covers
the hand-made `hana-scale-up` scenario and the imported landscapes in `scenarios/photofinish/`.
For each check, it names the facts that the agent gathers and where barbecue gets the answer.
The section "Coverage across the landscapes" has the matrix of all checks.

The specs in `specs/increment-b/` and `specs/checks/` prove results on a live stack. The
library tests in `crates/barbecue-core/tests/library.rs` evaluate expectations offline, without
a stack.

## How a check gets its result

Wanda (the Trento checks engine) asks each agent for facts. The agent runs a gatherer for each
fact. A gatherer reads a file or runs a command. On a fake host, barbecue renders that file or
that command output from the scenario model. Wanda then compares the facts with the expected
values of the check. Many expected values depend on the cloud provider. Web tells wanda that
the provider of this cluster is `kvm`.

As a result, the model sets the result. Change a value in the model, and the next execution
reads the new value.

## The baseline model

The best-practice values come from baselines. A baseline is a model fragment in
`templates/baselines/`. There are three kinds:

- One per provider: `azure`, `aws`, `gcp`, `kvm`, `vmware` and `nutanix`.
- One per cluster type and architecture. `hana-scale-up` and `hana-scale-out` are for the
  classic SAPHanaSR. `hana-scale-up-angi` and `hana-scale-out-angi` are for SAPHanaSR-angi.
  `ascs-ers` is for ASCS/ERS clusters.
- `saptune-hana`: saptune applies the HANA solution.

The values follow the expectations of the checks catalog 1.4.0. A hand-made scenario lists the
baselines it uses:

```yaml
baselines: [kvm, hana-scale-up, saptune-hana]
```

`Scenario::load` merges the baselines under the values of the scenario, so the scenario wins.
The `host` fragment goes to every node of a cluster. The `cluster` fragment goes to every
cluster. Maps merge deeply. Other values replace. Text values are templates.

The `per_sid` fragment is a host fragment for each SAP system of the host. The loader renders
it once for each SID, with the SID as `sid`. The SIDs come from `sap.hana.sid`,
`sap.instances[].sid` and `sap.systems[].sid`. The renders merge, and their lists join. So
`sapsys` lists the `<sid>adm` user of each system. A spec patches the merged model.

### Imported landscapes

An imported scenario in `scenarios/photofinish/` lists no baselines. The loader finds the
environment of each imported cluster in its CIB tree, like web 3.2.0 does
(`cluster_discovery_payload.ex`). The cluster and its nodes get two baselines:

- The baseline of the provider. The provider is the `cloud.provider` of the nodes. Bare metal
  and xen have no baseline.
- The baseline of the type. The rules are in this order:
  1. The cluster property `hana_<sid>_glob_topology` gives `hana-scale-up-angi` (`ScaleUp`)
     or `hana-scale-out-angi` (`ScaleOut`).
  2. `SAPHanaTopology` with `SAPHana` gives `hana-scale-up`.
  3. `SAPHanaTopology` with `SAPHanaController` gives `hana-scale-out`.
  4. An even number of `SAPInstance` resources (not HDB) gives `ascs-ers`.

Imported values always win. A baseline only adds the keys that the fixture does not have. The
test `no_baseline_hides_a_value_of_an_imported_scenario` in `gatherers.rs` proves it for each
imported landscape. An imported landscape never gets `saptune-hana`, because its hosts keep the
saptune state of their fixture. The generated files in `scenarios/photofinish/` do not change.

`hana-scale-up` uses `kvm`, `hana-scale-up` and `saptune-hana`, so every check in the list
passes at baseline:

- Corosync `token` is 5000 and `consensus` is 6000 (Azure and AWS use 30000 and 36000).
- SBD `watchdog_timeout` is 15, `msgwait_timeout` is 30 and `SBD_STARTMODE` is `clean`.
- saptune applies the `HANA` solution with the same notes on both nodes.
- The classic SAPHanaSR hooks are in `global.ini`, `prdadm` has their sudoers entries, the
  `hacluster` password is not `linux`, and the SAP host agent answers Ping.

Known gaps of the kvm scale-up baseline, outside the gatherers of this list: `DA114A` and
`32CFC6` want two corosync rings, and `61451E` wants three SBD devices. The templates write one
ring, and the scenario has one device.

## The checks

All ten checks have `target_type: cluster` and apply to `hana_scale_up` clusters. None of
them has a `when` condition.

The model column names each value as the templates read it: `cluster` is the cluster of the
host, and `host` is the host.

| Check | Name | Gatherer and argument | barbecue answer | Model value | Expected on kvm | Baseline |
|---|---|---|---|---|---|---|
| `156F64` | Corosync token timeout | `corosync.conf` `totem.token` | file `/etc/corosync/corosync.conf` (`files/corosync.conf.j2`) | `cluster.corosync.token` 5000 | 5000 | passing |
| `A1244C` | Corosync consensus timeout | `corosync.conf` `totem.consensus` | the same file | `cluster.corosync.consensus` 6000 | 6000 | passing |
| `6E9B82` | Corosync two_node value | `corosync.conf` `quorum.two_node` and `nodelist.node`, `cibadmin` `cib.configuration.nodes.node` | the same file, and `cibadmin --query --local` (`cluster/cib.xml.j2`) | 2 nodes in `cluster.nodes`, `two_node: 1` | 2 nodes in both, `two_node` 1 | passing |
| `822E47` | Corosync join timeout during runtime | `corosync-cmapctl` `runtime.config.totem.join` | `corosync-cmapctl -b` (`cluster/corosync_cmapctl.j2`) | `cluster.corosync.join` 60 | 60 | passing |
| `0B6DB2` | SBD_PACEMAKER | `sbd_config` `SBD_PACEMAKER` | file `/etc/sysconfig/sbd` (`files/sysconfig_sbd.j2`) | fixed `yes` in the template | `yes` | passing |
| `68626E` | SBD msgwait timeout | `sbd_dump` | `sbd -d /dev/vdb dump` (`cluster/sbd_dump.j2`) | `cluster.sbd.msgwait_timeout` 30, `watchdog_timeout` 15 | msgwait at least 2 × watchdog | passing |
| `B089BE` | SBD watchdog timeout | `sbd_dump` | the same command | `cluster.sbd.watchdog_timeout` 15 | 15 | passing |
| `205AF7` | Fencing enabled | `cibadmin` `cib.configuration.crm_config.cluster_property_set` | `cibadmin --query --local` | fixed `stonith-enabled=true` in the template | `true` | passing |
| `3A59DC` | The recommended Solution is enabled | `saptune` `status` | `saptune --format json status --non-compliance-check` (`host/saptune_status.json.j2`) | `host.saptune.solution` `HANA` | `HANA` (or a combined HANA solution) | passing |
| `3AD734` | All nodes have the same Solution and Notes enabled | `saptune` `status` | the same command | `host.saptune.solution` and `host.saptune.notes` | the same on both nodes | passing |

### Why the baseline results are what they are

- `156F64` and `A1244C` pass because the model has the `kvm` values. With the old model values
  (30000 and 36000), both checks were critical in the first live run.
- `6E9B82` passes because corosync.conf and the CIB both list the two nodes of
  `cluster.nodes`, and corosync.conf sets `two_node: 1`.
- `822E47` passes because the runtime `join` that `corosync-cmapctl` prints comes from the
  same model value as the file.
- `0B6DB2` and `205AF7` pass because the templates write the values that a Pacemaker cluster
  with SBD fencing has. The model has no key for them yet.
- `68626E` and `B089BE` pass because `sbd dump` prints the SBD timeouts of the model. With the
  old watchdog timeout of 5, `B089BE` was critical in the first live run.
- `3A59DC` and `3AD734` pass because both nodes have the same saptune section in the model,
  so they render the same saptune status.

## The drift

The action `corosync-token-drift` in `scenarios/hana-scale-up/actions.yaml` sets
`clusters[name=hana_cluster].corosync.token` to 30000. This is the value for Azure and AWS clusters, copied by
mistake to a `kvm` cluster.

After the action, both nodes render `token: 30000` in corosync.conf. The next execution reads
it:

- `156F64` turns critical with the message "Corosync 'token' timeout value was expected to be
  '5000' but configured value is '30000'".
- The nine other checks stay passing, because none of them reads the token.

The spec `specs/increment-b/drift.yaml` proves this on the live stack. `corosync-cmapctl`
also prints the new runtime token, but no check in the list reads it (`53D035` does, see the
next section).

## Facts that barbecue renders for the checks

| Gatherer | What the agent does (agent 3.2.0) | Source in barbecue |
|---|---|---|
| `corosync.conf` | Reads `/etc/corosync/corosync.conf` | File rule `corosync-conf` |
| `corosync-cmapctl` | Runs `corosync-cmapctl -b` by name and splits each line at ` (` and `= ` | Command rule `corosync-cmapctl` |
| `sbd_config` | Reads `/etc/sysconfig/sbd` | File rule `sysconfig-sbd` |
| `sbd_dump` | Reads `SBD_DEVICE` from `/etc/sysconfig/sbd`, then runs `/usr/sbin/sbd -d <device> dump` | Command rule `sbd-dump` |
| `cibadmin` | Runs `/usr/sbin/cibadmin --query --local` | Command rule `cibadmin-query` |
| `saptune` | Runs `rpm -q --qf %{VERSION} saptune`, then `saptune --format json status --non-compliance-check`, or `note verify` for the argument `note-verify` | Command rules `rpm-saptune-version`, `saptune-status` and `saptune-note-verify` (`host.saptune.verifications`) |
| `package_version` | Runs `/usr/bin/rpm -q --qf ... <name>` | Command rule `rpm-query-package-version`, `host.packages` |
| `systemd@v2` | Reads unit properties over D-Bus | fakehost D-Bus service, command rule `systemd-unit-properties`, `host.units` |
| `hosts` | Reads `/etc/hosts` | File rule `etc-hosts`: `host.network.hosts` first, then every model host and the GCP metadata name |
| `passwd` | Reads `/etc/passwd`, 7 fields per line | File rule `etc-passwd`, `host.os.users`. fakehost writes the model's accounts over the image's own (`/usr/lib/barbecue/accounts/`), for `/etc/group` and `/etc/shadow` too |
| `groups` | Reads `/etc/group`, 4 fields per line | File rule `etc-group`, `host.os.groups` |
| `verify_password` | Runs the real `getent shadow hacluster` and checks the hash against `linux` | File rule `etc-shadow`: SHA-512 crypt of `host.os.users.<name>.password` with the salt `barbecue` |
| `sudoers` | Runs `/usr/bin/sudo -l -U <sid>adm` for each SAP system folder | fakehost shim, command rule `sudo-list`, `host.os.sudoers` |
| `sysctl` | Runs `/sbin/sysctl -a` | fakehost shim, command rule `sysctl-all`, `host.os.sysctl` |
| `fs_usage` | Runs `/usr/bin/df -k -P -- [path]` | fakehost shim, command rule `df-usage`, `host.os.filesystems` |
| `fstab` | Reads `/etc/fstab` | File rule `etc-fstab`, `host.os.fstab` |
| `os-release` | Reads `/etc/os-release` | File rule `etc-os-release`, `host.os.release` |
| `products` | Reads every file of `/etc/products.d/` as XML | File rule `etc-products`, `host.os.products` (file name to XML tree) |
| `dir_scan` | Globs a path, reads the owner and the group of each match | File rule `host-files`, `host.files` (path to content, owner, group, mode). fakehost gives each file its owner and group |
| `ini_files` | Reads `global.ini` of each SAP system | File rules `hana-global-ini` and `sap-imported-global-ini`, extra sections in `host.sap.global_ini` |
| `sap_profiles` | Reads `/sapmnt/<SID>/profile/*` of each SAP system | File rule `sap-profiles`, `host.sap.profiles` |
| `sapservices` | Reads `/usr/sap/sapservices` | File rule `sapservices`, `host.sap.sapservices` or the derived HANA line |
| `saphostctrl` | Runs `saphostctrl -function Ping` or `ListInstances` | Command rules `saphostctrl-ping` and `saphostctrl-list-instances`, `host.sap.hostctrl` and the `kernel` of each instance |
| `disp+work` | Runs `su - <sid>adm -c "disp+work"` for each SAP system | Command rules `disp-work` (`host.sap.disp_work`) and `disp-work-missing` |
| `sapcontrol` | Calls five SAPControl web methods on each instance | SOAP rules `get-process-list`, `get-system-instance-list`, `get-version-info` (`kernel`), `ha-check-config` and `ha-get-failover-config` of the instance |
| `ascsers_cluster` | Reads the CIB, then calls GetProcessList | Command rule `cibadmin-query` and SOAP rule `get-process-list` |

Each rule needs its model section. A host without the section answers like a host without
the file or the tool: the container keeps its own file, a command gets "no rule", a web
method gets the SOAP fault.

### Limits

- `mount_info`: agent 3.2.0 reads `/proc/thread-self/mountinfo` through
  `moby/sys/mountinfo` 0.7.2, not through `HOST_PROC`. barbecue cannot fake that file, so the
  gatherer reports the real mounts of the container. Compose mounts derived from the model
  would need a new container for each change, so a spec could not patch them. No check of the
  1.4.0 catalog uses this gatherer.
- `dir_scan`: `host.files` writes files, not empty folders. A folder that a file rule creates
  belongs to root. So `B3BD54` (ASCS and ERS folders owned by `<sid>adm`) gathers its facts,
  but fails at evaluation.
- `products`: the sync removes only the files that it wrote, so the product files of the image
  stay next to the model files.

## Checks and gatherers left out

- saptune checks with `target_type: host` (for example `3A361F`, `3AF270`): a cluster execution
  does not run them.
- `3ADBCB` and `3ADE17` (`target_type: host`): a cluster execution does not run them. Their
  `saptune note verify` answers from `host.saptune.verifications` (rule
  `saptune-note-verify`), like `3A9890` on the cluster.
- `53D035`, `FB0E0D` and the other runtime corosync checks: they work with the same template.
  They are left out to keep the drift to one check. `53D035` reads the runtime token and turns
  critical with the drift too.
- `sysctl`, `os-release`, `products`, `mount_info` and `fs_usage`: no check in the 1.4.0
  catalog uses these gatherers.

## Coverage across the landscapes

`barbecue coverage` runs the fact gathering of the agent (`trento-agent facts gather`) for each
fact of the catalog on each host of the stack. On a stack with a Trento server, it also finds
where each check applies:

- Web 3.2.0 gives wanda an environment for each cluster: cluster type, provider, and the
  architecture and the HANA scenario (HANA scale-up), or the ENSA version and the file system
  type (ASCS/ERS). barbecue reads the same values from the web API, with `target_type`.
- Each host also has a host environment, for the checks with `target_type: host`.
- A check applies when its metadata matches the environment, like wanda 2.2.0 matches it.

A check is covered when one host where it applies gathers all its facts with no error and no
fact without value. `barbecue coverage --merge` joins the saved `--json` reports of several
landscapes. Three rules keep the gate from passing by default:

- A check that applies to no host (one run) or to no landscape (`--merge`) fails the run,
  unless `scenarios/coverage-not-applicable.yaml` names it with its reason. In `--merge`, an
  entry of that list that applies after all fails too. The list is empty now.
- A run reads the clusters of the model. It waits until web knows every host, has attached
  each node to its cluster, and lists every application instance that the model puts on a
  node of a cluster (`--web-wait`, 300 seconds). Web reads the ENSA version of an ASCS/ERS
  cluster from those SAP systems, which register after the cluster. Anything still missing
  fails the run, and `--merge` refuses its report. The report keeps the envs it used
  (`envs`).
- A run records its catalog. `--merge` takes the catalog (`--checks` or `--checks-image`) and
  refuses a report whose catalog or checks differ from it.

One landscape rarely reaches the whole catalog, so a run of one landscape exits 1 unless it
does. The `coverage-gate` job of `.github/workflows/e2e.yml` merges the reports of every
landscape and fails on any exit but 0.

The gate is about gathering. A covered check can still fail at evaluation, because the values
of an imported fixture win over the baselines.

### The landscapes that ran live

The metadata of the catalog asks for these environments:

- HANA scale-up, classic and angi, `performance_optimized`. No check needs scale-out or
  `cost_optimized` only.
- ASCS/ERS with ENSA1 or ENSA2, and with file systems that the cluster manages
  (`resource_managed`) or simple mounts.
- The provider `azure`, `kvm`, `vmware` or `nutanix` for the SBD checks, and `azure` for
  `610C10`, `6E0DEC` and `DE74B2`.
- Any host for the five saptune checks with `target_type: host`.

Four landscapes cover each of these environments:

| Landscape | Clusters, as web 3.2.0 sees them | Why it ran |
|---|---|---|
| `hana-scale-up` (hand-made) | `hana_cluster`: kvm, HANA scale-up, classic, performance optimized | `B3DA7E` reads `rsc_defaults` of the CIB. No imported CIB has it |
| `aws-landscape` | `hana_cluster_1`: aws, HANA scale-up, classic, performance optimized. `netweaver_cluster`: aws, ASCS/ERS, ENSA1, resource managed | the ASCS/ERS checks and the flip specs |
| `hana-scale-up-angi` | `hana_angi`: azure, HANA scale-up, angi, performance optimized | angi, the azure checks, SBD, saptune on imported hosts |
| `aws-ensa2-simple-mount` (variant) | `netweaver_cluster`: aws, ASCS/ERS, ENSA2, simple mount | the 4 ENSA2 checks and the 8 simple-mount checks |

The variant `scenarios/variants/aws-ensa2-simple-mount` is a hand-made copy of
`aws-landscape`. Every imported ASCS/ERS cluster runs ENSA1 with two `Filesystem` resources per
SID, so no imported landscape reaches those 12 checks. In the variant, the ASCS instance runs
`enq_server` and the ERS instance `enq_replicator`, which web reads as ENSA2. The groups of NWD
have a `SAPStartSrv` resource in place of the `Filesystem` resource, which web reads as a
simple mount. One cluster covers both, because the ENSA2 checks accept any file system type.

The other imported landscapes add no environment. `healthy-27-node-SAP-cluster` has azure
classic HANA scale-up clusters, azure ENSA1 ASCS/ERS clusters with managed file systems, and
DRBD clusters. `gcp-landscape` has the same cluster types as `aws-landscape`.
`hana-diskless-sbd` and `hana-scale-up-cost-opt` are classic HANA scale-up.
`hana-scale-up-multi-tier` is angi. `hana-scale-out` is scale-out. `multi-tenant`,
`sap-system-java` and `single-hana-single-app` have no cluster. Offline tests cover them (see
"Offline tests").

### Results

| Landscape | Hosts | Checks that apply | Covered | Not covered |
|---|---|---|---|---|
| `hana-scale-up` | 2 | 84 | 84 | none |
| `aws-landscape` | 6 | 117 | 107 | the 9 saptune checks (the fixture has no saptune, and imported values win), `B3DA7E` |
| `hana-scale-up-angi` | 2 | 76 | 75 | `B3DA7E` |
| `aws-ensa2-simple-mount` | 6 | 122 | 112 | the 9 saptune checks, `B3DA7E` |
| All four | | 148 | 148 | none |

The catalog of the image has 148 checks. Each applies to a landscape and has a clean host
there, so the allowlist is empty. The 4 ENSA2 checks (`0D636F`, `AFDA1E`, `F0337F`, `F55857`)
and the 8 simple-mount checks (`1E91FF`, `3AA324`, `3EB4C0`, `62A0E0`, `801E6A`, `805CA4`,
`83952D`, `DAD58C`) apply only to the variant.

`B3DA7E` is covered only on `hana-scale-up`. Agent 3.2.0 sends no `rsc_defaults` in its
cluster payload, so no photofinish fixture has them. A baseline cannot add them: the CIB tree
is a value of the fixture.

The known limits of phase 2a gather their facts without errors. They fail at evaluation:

- `DA114A` and `32CFC6` want two corosync rings. The templates write one ring.
- `61451E` wants three SBD devices. The landscapes that ran have one.
- `B3BD54` wants the ASCS and ERS folders owned by `<sid>adm`. The folders belong to root.
- `mount_info` is a limit (see "Limits"). No check uses it.

### Calls without a rule

`hana-scale-up` and `hana-scale-up-angi` have no call without a rule after the coverage run.
`aws-landscape` and the variant have some, because coverage gathers every fact on every host,
also where no check applies:

- On `vmnwdev03` and `vmnwdev04`, which are in no cluster: `cibadmin`, `corosync-cmapctl`,
  `saphostctrl -function Ping` and `sudo -l -U nwdadm`. A check execution never asks these
  hosts. barbecue does not invent answers for them.
- `sudo -l -U nwdadm` on the ASCS/ERS nodes and the HA web methods of the application servers
  D01 and D02 had no rule. Now the `ascs-ers` baseline has empty sudoers, and the rules
  `ha-check-config-no-ha` and `ha-get-failover-config-no-ha` answer with a SOAP fault.

### Offline tests

These tests run without a stack and cover every imported landscape:

- `crates/barbecue-core/tests/gatherers.rs`: the baselines of each imported cluster
  (`every_imported_cluster_gets_the_baselines_of_its_environment`), no baseline hides a value
  of a fixture (`no_baseline_hides_a_value_of_an_imported_scenario`), and the gatherer inputs
  of imported HANA and ASCS/ERS hosts.
- `crates/barbecue/tests/import_photofinish.rs`: every rule renders for every host of every
  imported landscape, with its baselines, and each base folder still sends the payloads of its
  fixture.
- `crates/barbecue-core/tests/gatherers.rs`
  `the_ascs_ers_variant_runs_ensa2_with_simple_mounts`: the variant has ENSA2 processes,
  `SAPStartSrv` in place of `Filesystem`, its own host IDs, and every file renders.
- `crates/barbecue/tests/coverage.rs`: where a check applies, the environments from web, the
  matrix, the allowlist, the hosts without envs, and the union against the catalog.
- `crates/barbecue/tests/checks_specs.rs`: each flip patch changes what the agent reads.

### The matrix

`barbecue coverage --merge` of the four reports. `CLEAN ON` names the first clean host where
the check applies, and the number of the other clean hosts.

```text
CHECK   APPLIES ON                                                                CLEAN ON
00081D  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
0AA227  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
0B0F87  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
0B2F82  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
0B6DB2  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
0D636F  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
156F64  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
15F7A8  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
1E91FF  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
1F877F  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
205AF7  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
21FCA6  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
222A57  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
24ABCB  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
2A4BEE  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
2A4BEF  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
2A4BF0  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
2B37D1  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
31ADCA  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
31BDCB  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
32CFC6  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
33403D  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
33B87B  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
373DB8  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
3A361F  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3A59DC  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3A8663  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3A9890  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3AA324  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
3AA381  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3AD734  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3ADBCB  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3ADE17  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3AF270  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+3)
3D8598  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
3D8599  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
3EB4C0  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
438525  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
442182  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
481552  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
48EEDC  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
49591F  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
4DD3B5  aws-landscape                                                             aws-landscape/vmnwdev01 (+1)
53D035  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
53D33E  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
553B84  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
553B85  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
553B86  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
553B87  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
553B88  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
553B89  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
553B8A  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
57C663  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
58002B  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
5B7C59  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
610C10  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
61451E  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
62A0E0  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
68626E  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
6B1B58  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
6E0DEC  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
6E6395  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
6E9B82  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
733ED3  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
73BB51  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
790926  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
7E0221  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
7E7F18  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
801E6A  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
802D5D  aws-landscape                                                             aws-landscape/vmnwdev01 (+1)
805CA4  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
810D2E  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
816815  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
822E47  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
82A031  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
83952D  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
845CC9  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
87EE50  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
8D5080  aws-landscape                                                             aws-landscape/vmnwdev01 (+1)
8E6110  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
8F6362  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
8F6363  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
95B405  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
972BE0  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
979BF8  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
9C304A  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
9C7296  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
9CFD28  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
9CFD29  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
9CFD2A  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
9FAAD0  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
9FEFB0  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
A1244C  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
A8196A  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
ABA3CA  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
AC9724  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
AE0C5F  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C60  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C61  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C62  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C63  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C64  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C65  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C67  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C68  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
AE0C69  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
AE0C6A  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C6B  hana-scale-up, aws-landscape, aws-ensa2-simple-mount                      hana-scale-up/node01 (+5)
AE0C6C  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+7)
AF7D5C  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
AFDA1E  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
B089BE  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
B3BD54  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
B3DA7E  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+1)
BA215C  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
BC9DF9  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
BE3C0E  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
C15B2C  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
C3166E  hana-scale-up, hana-scale-up-angi                                         hana-scale-up/node01 (+3)
C620DC  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
C74B02  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
C835E0  aws-landscape                                                             aws-landscape/vmnwdev01 (+1)
CAEFF1  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
CCEF3B  aws-landscape                                                             aws-landscape/vmnwdev01 (+1)
D028B9  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
D78671  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
DA114A  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
DAD58C  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
DC5429  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
DE74B2  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
DF8328  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
DFDB82  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
E090D8  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
E1F2C3  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
E215A6  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
E4D1B4  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
EA12BC  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
EB24D1  hana-scale-up-angi                                                        hana-scale-up-angi/vmangi02 (+1)
EE4EF9  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
F0337F  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
F306C2  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
F50AF5  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
F55857  aws-ensa2-simple-mount                                                    aws-ensa2-simple-mount/vmnwdev01 (+1)
F6CFDB  aws-landscape                                                             aws-landscape/vmnwdev01 (+1)
F98557  aws-landscape                                                             aws-landscape/vmnwdev01 (+1)
FA37C7  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
FB0E0D  hana-scale-up, aws-landscape, hana-scale-up-angi, aws-ensa2-simple-mount  hana-scale-up/node01 (+11)
FB95CD  aws-landscape, aws-ensa2-simple-mount                                     aws-landscape/vmnwdev01 (+3)
148 of 148 checks that apply to a landscape have a clean host there
```

## Flip specs

Each gatherer has one flip spec. A flip spec starts from the baselines, patches the value that
the gatherer reads, and expects the result of one check to change. Each folder holds the specs
of one landscape, because a stack runs one landscape and `barbecue test` does not read
subfolders.

In `specs/checks/`, on `hana-scale-up` (kvm, classic HANA scale-up), the check passes first and
fails after the patch:

| Spec | Check | Patch | Result |
|---|---|---|---|
| `hosts.yaml` | `438525` | node02 gets a wrong address for node01 in `network.hosts` | warning |
| `verify_password.yaml` | `790926` | the hacluster password of node01 becomes `linux` | warning |
| `saphostctrl.yaml` | `ABA3CA` | the host agent of node01 answers `FAILED` | critical |
| `ini_files.yaml` | `2A4BEE` | the SAPHanaSR hook of node01 moves to execution order 2 | critical |
| `sudoers.yaml` | `8F6362` | prdadm loses its sudoers entries on node01 | critical |

In `specs/checks/aws-landscape/`, on the imported `aws-landscape`, the specs use the ASCS/ERS
cluster `netweaver_cluster`: SID
NWD, ENSA1, file systems that the cluster manages, ASCS00 on vmnwdev01 and ERS10 on vmnwdev02.
The loader gives it the `aws` and `ascs-ers` baselines.

| Spec | Check | Patch on vmnwdev01 | Result |
|---|---|---|---|
| `ascsers_cluster.yaml` | `0AA227` | the CIB gets `priority-fencing-delay=30` | warning, then passing |
| `sap_profiles.yaml` | `810D2E` | the ASCS profile loses `service/halib` | critical |
| `sapcontrol.yaml` | `A8196A` | an item of HACheckConfig turns `SAPControl-HA-ERROR` | critical |
| `sapservices.yaml` | `979BF8` | a systemd line joins the sapstartsrv line | warning |
| `groups.yaml` | `73BB51` | nwdadm leaves the group `sapsys` | critical |
| `dir_scan.yaml` | `972BE0` | the unit `SAPNWD_00.service` is enabled in `multi-user.target.wants` | critical |
| `fstab.yaml` | `E090D8` | `/usr/sap` moves to NFS | warning |
| `passwd.yaml` | `1F877F` | the user `sapadm` goes away | critical |
| `disp-work.yaml` | `9C7296` | the kernel release becomes 720 | warning |

Two specs differ from the others:

- `0AA227` starts as a warning. The CIB of the fixture has no `priority-fencing-delay`, and
  imported values win. So the patch adds the property, and the check passes.
- `9C7296` reads the kernel only for an instance that systemd starts. The sapservices line of
  the fixture starts sapstartsrv. So the given part first changes the line of ASCS00 to
  systemd.

The gatherers `sysctl`, `os-release`, `products`, `mount_info` and `fs_usage` have a pending
spec in `specs/checks/pending/`: no check of the catalog 1.4.0 uses them.
`crates/barbecue/tests/checks_specs.rs` checks offline that every spec parses, and that each
flip patch changes what the agent reads: a file, a command (sudo, saphostctrl, cibadmin,
disp+work) or an HA web method.

## Run the checks

A stack runs one landscape. Start it, then run the specs of that landscape:

```text
barbecue up --with-server
barbecue test specs/increment-b specs/checks
```

The ASCS/ERS specs need a stack of the imported `aws-landscape`:

```text
barbecue up --with-server --scenario scenarios/photofinish/aws-landscape --templates templates
barbecue test specs/checks/aws-landscape
```

To see one answer without a stack, render it:

```text
barbecue render --scenario scenarios/hana-scale-up --host node01 --command "corosync-cmapctl -b"
barbecue render --scenario scenarios/hana-scale-up --host node01 --files --action corosync-token-drift
```
