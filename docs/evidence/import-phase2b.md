<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: import lane, phase 2b

This file records the live checks of phase 2b of the import lane: the live round of the
phase 2a import, the cluster and SAP system import, and the round-trip of the imported
photofinish folders.

The output below is real. It holds no secrets. The CLI read the stack credentials itself,
and this file quotes no agent log line.

Setup: Docker Desktop on an arm64 Mac, every image `linux/amd64` under emulation. Own stack:
project `import` (compose project `barbecue-import`), port base 25000, subnet
172.31.8.0/24, collector mode. The CLI is the host build of the worktree
(`/Volumes/workspace/barbecue-target/import/debug/barbecue`).

## Part 0: live round of phase 2a (`scenarios/sap-system-java`)

The stack came up in 4 min 0 s, with a full image build:

```text
$ barbecue up --project import --collector --port-base 25000 --subnet 172.31.8.0/24 \
    --scenario scenarios/sap-system-java --build
...
Controller:  http://127.0.0.1:25900
Payloads:    barbecue roundtrip, or GET /v1/collected on the controller
  vmnwjava01 172.31.8.11     a18a203d-4f2f-4d21-b9a5-e300a9c5eeee  collected
[exit 0, 4:00 total]
```

The round-trip of the four host-level types shows exactly the two differences that the
brief allows until the checks lane's `/etc/hosts` and `/etc/os-release` rules are merged.
They are still there:

```text
$ barbecue roundtrip --project import \
    --fixture crates/barbecue/tests/fixtures/photofinish/sap-system-java \
    --types host_discovery,cloud_discovery,subscription_discovery,saptune_discovery --wait 180s
barbecue: waiting for 4 payloads of 1 hosts
vmnwjava01 cloud_discovery: equal (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_cloud_discovery.json)
vmnwjava01 host_discovery: 2 differences (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_host_discovery.json)
  $.fully_qualified_domain_name: fixture "vmnwjava01.ax.internal.cloudapp.net", collected "vmnwjava01"
  $.os_version: fixture "15-SP5", collected "16.0"
vmnwjava01 saptune_discovery: equal (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_saptune_discovery.json)
vmnwjava01 subscription_discovery: equal (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_subscription_discovery.json)
2 differences in 1 of 4 payloads
exit 1

$ barbecue status --project import
Scenario sap-system-java (salt sap-system-java), generation 2, unmatched calls 0
```

### `last_boot_timestamp` with `HOST_PROC`

The fixture has no `last_boot_timestamp`, so I compared against a copy of the host fixture
with the key added, with a build that does not ignore the key. The model has no
`hardware.boot_time`, so the fake /proc/stat holds the default `btime 1767225600`
(2026-01-01T00:00:00Z):

```text
# fixture copy with "last_boot_timestamp": "2026-01-01T00:00:00Z"
vmnwjava01 host_discovery: 2 differences (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_host_discovery.json)
  $.fully_qualified_domain_name: fixture "vmnwjava01.ax.internal.cloudapp.net", collected "vmnwjava01"
  $.os_version: fixture "15-SP5", collected "16.0"

# the same copy with "2026-01-02T00:00:00Z"
  $.last_boot_timestamp: fixture "2026-01-02T00:00:00Z", collected "2026-01-01T00:00:00Z"
```

gopsutil reads `btime` from the fake /proc/stat: the fake folder has no `1/cgroup`, so its
container probe does not switch to /proc/uptime. The ignore entry is gone, and the test
`the_last_boot_timestamp_counts` keeps it out.

### Kernel address order and the `/etc/hosts` order

Inside the fake host:

```text
$ docker exec barbecue-import-vmnwjava01-1 ip -o addr
1: lo    inet 127.0.0.1/8 scope host lo
1: lo    inet6 ::1/128 scope host proto kernel_lo
11: eth0    inet 172.31.8.11/24 brd 172.31.8.255 scope global eth0
11: eth0    inet 10.23.0.6/24 scope global eth0

$ docker exec barbecue-import-vmnwjava01-1 cat /etc/hosts
127.0.0.1	localhost
::1	localhost ip6-localhost ip6-loopback
fe00::	ip6-localnet
ff00::	ip6-mcastprefix
ff02::1	ip6-allnodes
ff02::2	ip6-allrouters
172.31.8.11	vmnwjava01
169.254.169.254	metadata.google.internal
172.31.8.11	vmnwjava01
```

- The kernel order is `lo` (127.0.0.1, ::1), then `eth0` with the compose address, then the
  model address. That is the order that the offline agent stand-in assumes
  (`crates/barbecue/tests/common_agent/mod.rs`).
- Docker writes the `extra_hosts` lines first and its own `<ip> <hostname>` line last. Both
  give the short name, so go-fqdn reports `vmnwjava01`. The checks lane's `etc-hosts` rule
  replaces the whole file and writes `network.hosts` first, so the FQDN line of the import
  wins there. Until that rule is merged, the FQDN stays the short name.

## Parts A to C: the imported photofinish folders, live

The stack ran the code of commit `fc80a3f`. The images of Part 0 stayed: the controller and
fakehost code did not change, and the controller reads the rules and templates from the
mounted `templates/`. Each landscape got its own `barbecue up`, with `--templates templates`
because the scenarios sit one folder deeper:

```text
$ barbecue down --project import
$ barbecue up --project import --collector --port-base 25000 --subnet 172.31.8.0/24 \
    --scenario scenarios/photofinish/<folder> --templates templates
$ barbecue roundtrip --project import \
    --fixture crates/barbecue/tests/fixtures/photofinish/<folder> --wait 180s
```

The round-trip compares all six discovery types. Three kinds of differences are expected on
this branch, until the checks lane's `/etc/hosts` and `/etc/os-release` rules are merged:

- `$.fully_qualified_domain_name` (Docker's own `/etc/hosts` line gives the short name),
- `$.os_version` (the BCI image says `16.0`),
- `$[*].DBAddress` of an application system whose SAPDBHOST is a name: the import writes
  the name with the fixture address into `network.hosts`, which only the checks lane's
  `/etc/hosts` rule writes into the file.

Every other difference is a note of the scenario header ("Not reproducible").

### Summary

| Folder | Hosts | Payloads | Up | Differences besides FQDN, os_version and DBAddress | Unmatched calls (before the fix below) |
|---|---|---|---|---|---|
| hana-scale-up-angi | 2 | 12 | 14 s | none | 0 |
| hana-scale-out | 6 | 35 | 9 s | `vms4prdmm $.DC` (header note) | 0 |
| single-hana-single-app | 2 | 8 | 9 s | `trento-vmnetweaver01 $.ip_addresses[2..4]` (header note since `fc80a3f`) | 2 |
| multi-tenant | 5 | 25 | 15 s | none (2 DBAddress) | 0 |
| sap-system-java | 1 | 5 | 9 s | none (1 DBAddress) | 0 |
| healthy-27-node-SAP-cluster | 27 | 151 | 16 s | `vmiscsi01-2/-3 $.hostname`, `vmhdbprd01 $.SBD.Devices[1]` (header notes), 4 DBAddress | 24 |
| aws-landscape | 6 | 28 | 15 s | none | 6 |
| hana-diskless-sbd | 3 | 18 | 10 s | none | 0 |
| hana-scale-up-cost-opt | 2 | 12 | 14 s | `vmhdbcost01 $.Name`, `$.arch` of both hosts (header notes) | 0 |
| hana-scale-up-multi-tier | 3 | 18 | 9 s | none | 0 |
| gcp-landscape | 6 | 28 | 14 s | 2 cloud payloads never sent (`Metadata: null`, header notes) | 114 (0 after the fix) |

Every cluster and SAP system payload is equal, apart from the header notes and the
DBAddress lines above.

The unmatched calls came from hosts whose folder has no payload of a type: without a
saptune file the host had no `packages`, so `rpm -q --qf %{VERSION} saptune` had no rule
(single-hana-single-app, aws-landscape, gcp-landscape); without a cloud file (vmnwqas03 and
vmnwqas04 of healthy-27) the cloud probes `dmidecode` and `systemd-detect-virt` had none. The
fixtures have no such file to compare, so no difference showed, but the noise grew with
every discovery period (114 calls on gcp-landscape after 4 minutes). Since then such a host
gets `packages: {}` (saptune not installed) and `cloud.provider: xen` (no provider), and the
offline test asserts no unmatched call for every base folder.

### gcp-landscape

Two hosts have `Metadata: null` in their cloud fixture, which agent 3.2.0 never sends: a gcp
metadata error drops the whole cloud payload. The header lists both, and the round-trip
waits for them in vain:

```text
barbecue: waiting for 28 payloads of 6 hosts
barbecue: no payload within 180s for: vmhdbdev02 cloud_discovery, vmnwdev03 cloud_discovery
exit 2
```

The other types, after the fix for the unmatched calls (FQDN and os_version only):

```text
$ barbecue roundtrip --project import --fixture crates/barbecue/tests/fixtures/photofinish/gcp-landscape \
    --types host_discovery,subscription_discovery,ha_cluster_discovery,sap_system_discovery --wait 120s
barbecue: waiting for 22 payloads of 6 hosts
...
12 differences in 6 of 22 payloads
$ barbecue status --project import
Scenario gcp-landscape (salt gcp-landscape), generation 2, unmatched calls 0
```

### hana-scale-up-angi: cluster and SAP systems equal

```text
barbecue: waiting for 12 payloads of 2 hosts
vmangi01 cloud_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_cloud_discovery.json)
vmangi01 ha_cluster_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_ha_cluster_discovery.json)
vmangi01 host_discovery: 1 difference (851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json)
  $.os_version: fixture "15-SP5", collected "16.0"
vmangi01 sap_system_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_sap_system_discovery.json)
vmangi01 saptune_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_saptune_discovery.json)
vmangi01 subscription_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_subscription_discovery.json)
vmangi02 cloud_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_cloud_discovery.json)
vmangi02 ha_cluster_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_ha_cluster_discovery.json)
vmangi02 host_discovery: 1 difference (4b67842f-ccf7-46a4-a344-9e918648b117_host_discovery.json)
  $.os_version: fixture "15-SP5", collected "16.0"
vmangi02 sap_system_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_sap_system_discovery.json)
vmangi02 saptune_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_saptune_discovery.json)
vmangi02 subscription_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_subscription_discovery.json)
2 differences in 2 of 12 payloads
exit 1
```

### hana-scale-out (differences other than FQDN and os_version)

```text
barbecue: waiting for 35 payloads of 6 hosts
vms4prdmm ha_cluster_discovery: 1 difference (28edd956-2155-487e-a4eb-f3d4cf7c9543_ha_cluster_discovery.json)
  $.DC: fixture true, collected false
13 differences in 7 of 35 payloads
```

The fixture of vms4prdmm says DC while its own crm_mon names vms4prdhdb01. The agent derives
DC from crm_mon, so the header lists it. vms4prdhdb01 saw one cluster property with another
value, and its own CIB in `per_node` gives it back: its cluster payload is equal.

### single-hana-single-app: the kernel order of addresses

```text
trento-vmnetweaver01 host_discovery: 5 differences (e77ab524-c4e4-5381-bb59-5af8639d52a4_host_discovery.json)
  $.fully_qualified_domain_name: fixture "trento-vmnetweaver01.l15cqsinwnpu5gfyrf1r5l51fe.ax.internal.cloudapp.net", collected "trento-vmnetweaver01"
  $.ip_addresses[2]: fixture "192.168.1.31", collected "172.17.0.1"
  $.ip_addresses[3]: fixture "172.17.0.1", collected "172.18.0.1"
  $.ip_addresses[4]: fixture "172.18.0.1", collected "192.168.1.31"
  $.os_version: fixture "15-SP4", collected "16.0"
```

This settles the open point of phase 2a about the kernel order. fakehost adds the model
addresses to eth0 in model order, and the kernel lists them in that order, except that an
address whose subnet and prefix length an earlier one has (192.168.1.31 after
192.168.1.30/24) becomes a secondary address and comes after the others. The fixture host had
it on another interface, before docker0 and the bridge. Commit `fc80a3f` lists such an order
in the header and makes the offline stand-in follow the kernel rule.

### multi-tenant and sap-system-java: DBAddress

```text
vmnwhso01 sap_system_discovery: 1 difference (c0ecf7d1-bdd3-4c29-b768-cfb97efcc585_sap_system_discovery.json)
  $[0].DBAddress: fixture "10.17.0.4", collected "172.31.8.15"
vmnwhso02 sap_system_discovery: 1 difference (edf755fd-abc7-4883-af81-8b06d836db37_sap_system_discovery.json)
  $[0].DBAddress: fixture "10.17.0.4", collected "172.31.8.15"
vmnwjava01 sap_system_discovery: 1 difference (a18a203d-4f2f-4d21-b9a5-e300a9c5eeee_sap_system_discovery.json)
  $[0].DBAddress: fixture "10.17.0.4", collected ""
```

SAPDBHOST is `hanadb1` (a host of the stack, so Docker's `extra_hosts` gives its stack
address) and `hana-db` (no address at all). `network.hosts` of these hosts holds
`{ip: 10.17.0.4, names: [hanadb1]}` and `[hana-db]`, which the checks lane's `/etc/hosts` rule
writes first. The offline stand-in resolves through `network.hosts` and finds the fixture
address. Where SAPDBHOST is an address (HA1, NWD, NWP), DBAddress is equal live.

### healthy-27-node-SAP-cluster: 27 hosts

The Mac carried the 27 fake hosts: they started in 16 s, all 27 sent a host payload within
the start, and the containers of all stacks on the Docker VM used about 4.9 GB together (one
fake host about 75 MB). The disk stayed at 21 GB free.

```text
barbecue: waiting for 151 payloads of 27 hosts
vmhdbprd01 ha_cluster_discovery: 1 difference (9cd46919-5f19-59aa-993e-cf3736c71053_ha_cluster_discovery.json)
  $.SBD.Devices[1]: fixture {"Device":"/dev/disk/by-id/scsi-SLIO-ORG_IBLOCK_8d286026-c3a6-4404-90ac-f2549b912345","Dump":{"Header":"2.1","SectorS..., collected missing
vmiscsi01-2 host_discovery: 3 differences (9a26b6d0-6e72-597c-9fe5-152a6875f214_host_discovery.json)
  $.hostname: fixture "vmiscsi01", collected "vmiscsi01-2"
vmiscsi01-3 host_discovery: 3 differences (f0c808b3-d869-5192-a944-20f66a6a8449_host_discovery.json)
  $.hostname: fixture "vmiscsi01", collected "vmiscsi01-3"
vmnwqas01 sap_system_discovery: 1 difference (25677e37-fd33-5005-896c-9275b1284534_sap_system_discovery.json)
  $[0].DBAddress: fixture "10.90.1.13", collected ""
(the same DBAddress line for vmnwqas02, vmnwqas03 and vmnwqas04)
60 differences in 32 of 151 payloads
```

119 payloads are equal. The other 53 differences are 26 FQDN and 27 os_version lines.

## Cleanup

```text
$ barbecue down --project import --volumes
Stack barbecue-import is down.
$ docker rmi barbecue/fakehost:rpm-3.2.0-import barbecue/controller:local-import
```

No container, network, volume or image of the project `import` is left. The disk had 21 GB
free at the end.

## After the merge of fake-agents 38d25ec: the expected differences

The tree of commit `d68f593` holds the merge of `fake-agents` (the checks lane with the
`/etc/hosts` and `/etc/os-release` rules that read `network.hosts` and `os.release`, and the
ops lane) and the fixes of review round 1. The images were built again (`up --build`, 66 s).
The round-trip compares all six types, as above.

The FQDN, os_version and DBAddress differences are gone: the checks lane's rules write the
entries of the import. Six folders give exit 0. What is left is exactly the list of
"Not reproducible" notes in each scenario header, and no host makes a call without a rule:

| Folder | Exit | Remaining differences (the expected differences of phase 2c) |
|---|---|---|
| aws-landscape | 0 | none |
| gcp-landscape | 2 | no cloud payload of `vmhdbdev02`, `vmnwdev03` (`Metadata: null`) |
| hana-diskless-sbd | 0 | none |
| hana-scale-out | 1 | `vms4prdmm ha_cluster_discovery $.DC` |
| hana-scale-up-angi | 0 | none |
| hana-scale-up-cost-opt | 1 | `vmhdbcost01 ha_cluster_discovery $.Name`, `vmhdbcost01 host_discovery $.arch`, `vmhdbcost02 host_discovery $.arch` |
| hana-scale-up-multi-tier | 0 | none |
| healthy-27-node-SAP-cluster | 1 | `vmhdbprd01 ha_cluster_discovery $.SBD.Devices[1]`, `vmiscsi01-2 host_discovery $.hostname`, `vmiscsi01-3 host_discovery $.hostname` |
| multi-tenant | 0 | none |
| sap-system-java | 0 | none |
| single-hana-single-app | 1 | `trento-vmnetweaver01 host_discovery $.ip_addresses[2]`, `[3]`, `[4]` |

```text
== hana-scale-up-angi: up exit 0 in 15s
roundtrip exit 0
barbecue: waiting for 12 payloads of 2 hosts
12 payloads, no differences
Scenario hana-scale-up-angi (salt hana-scale-up-angi), generation 2, unmatched calls 0

== multi-tenant: up exit 0 in 10s
roundtrip exit 0
barbecue: waiting for 25 payloads of 5 hosts
25 payloads, no differences

== sap-system-java: up exit 0 in 9s
roundtrip exit 0
barbecue: waiting for 5 payloads of 1 hosts
5 payloads, no differences

== healthy-27-node-SAP-cluster: up exit 0 in 16s
roundtrip exit 1
barbecue: waiting for 151 payloads of 27 hosts
vmhdbprd01 ha_cluster_discovery: 1 difference (9cd46919-5f19-59aa-993e-cf3736c71053_ha_cluster_discovery.json)
  $.SBD.Devices[1]: fixture {"Device":"/dev/disk/by-id/scsi-SLIO-ORG_IBLOCK_8d286026-c3a6-4404-90ac-f2549b912345","Dump":{"Header":"2.1","SectorS..., collected missing
vmiscsi01-2 host_discovery: 1 difference (9a26b6d0-6e72-597c-9fe5-152a6875f214_host_discovery.json)
  $.hostname: fixture "vmiscsi01", collected "vmiscsi01-2"
vmiscsi01-3 host_discovery: 1 difference (f0c808b3-d869-5192-a944-20f66a6a8449_host_discovery.json)
  $.hostname: fixture "vmiscsi01", collected "vmiscsi01-3"
3 differences in 3 of 151 payloads
Scenario healthy-27-node-SAP-cluster (salt healthy-27-node-SAP-cluster), generation 2, unmatched calls 0
```

The other folders printed only the differences of the table, and `unmatched calls 0`.

### Bare metal: no cloud payload from vmnwqas03 and vmnwqas04

Their folder has no cloud payload, and they now answer like bare metal (systemd-detect-virt
prints `none` and exits 1). To see that the agent sends nothing, a fixture copy held their
host files and a dummy cloud file each; the round-trip waited for those cloud payloads in
vain:

```text
$ barbecue roundtrip --project import --fixture /tmp/i2b/fx-metal --types cloud_discovery --wait 60s
barbecue: waiting for 2 payloads of 2 hosts
barbecue: no payload within 60s for: vmnwqas03 cloud_discovery, vmnwqas04 cloud_discovery
exit 2
```

### Cleanup

```text
$ barbecue down --project import --volumes
Stack barbecue-import is down.
$ docker rmi barbecue/fakehost:rpm-3.2.0-import barbecue/controller:local-import
```

No container, network, volume or image of the project `import` is left. 18 GB free.
