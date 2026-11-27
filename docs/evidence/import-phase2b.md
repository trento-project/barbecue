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
