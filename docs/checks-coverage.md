<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Check coverage of the hana-scale-up cluster

This document lists the checks of `trento-checks` 1.4.0 that barbecue can run on the cluster
of the `hana-scale-up` scenario. For each check, it names the facts the agent gathers, where
barbecue gets the answer, and the result that the scenario model gives.

The specs in `specs/increment-b/` prove these results on a live stack. The library tests in
`crates/barbecue-core/tests/library.rs` evaluate the same expectations offline, without a
stack.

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
  belongs to root. The ASCS/ERS checks that scan folders (`B3BD54`) need folder entries,
  phase 2b.
- `products`: the file sync never deletes a file, so the product files of the image stay
  next to the model files.
- The file sync never deletes a file. A spec that removes a model value changes the file
  content instead.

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

## Flip specs

Each gatherer has one spec in `specs/checks/`. A flip spec starts from the baselines, where
one check passes, patches the value that the gatherer reads, and expects the same check to
fail:

| Spec | Check | Patch | Result |
|---|---|---|---|
| `hosts.yaml` | `438525` | node02 gets a wrong address for node01 in `network.hosts` | warning |
| `verify_password.yaml` | `790926` | the hacluster password of node01 becomes `linux` | warning |
| `saphostctrl.yaml` | `ABA3CA` | the host agent of node01 answers `FAILED` | critical |
| `ini_files.yaml` | `2A4BEE` | the SAPHanaSR hook of node01 moves to execution order 2 | critical |
| `sudoers.yaml` | `8F6362` | prdadm loses its sudoers entries on node01 | critical |

The other gatherers have a pending spec in `specs/checks/pending/`, with the reason: their
checks are for ASCS/ERS clusters (phase 2b brings an ASCS/ERS scenario), or no check uses
them. `crates/barbecue/tests/checks_specs.rs` checks offline that every spec parses and that
each flip patch sets a model value that changes what the agent reads.

## Run the checks

Start the stack, then run the specs:

```text
barbecue up --with-server
barbecue test specs/increment-b
barbecue test specs/checks
```

To see one answer without a stack, render it:

```text
barbecue render --scenario scenarios/hana-scale-up --host node01 --command "corosync-cmapctl -b"
barbecue render --scenario scenarios/hana-scale-up --host node01 --files --action corosync-token-drift
```
