<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: checks lane, phase 2a (live round)

Phase 2a makes every gatherer of agent 3.2.0 answer from the model, adds the baselines and
the flip specs. This file records the live round on the stack of the checks lane:

```text
barbecue up --project checks --with-server --port-base 27000 --subnet 172.31.10.0/24 --build
```

The output below is real. It holds no secrets: agent lines with the AMQP URL are left out.
The run was on 2026-11-28 (the container clocks show 2026-11-27, UTC).

## Summary

| What | Result |
|---|---|
| dbus-daemon with the rendered accounts | runs as uid 499, the image's real `messagebus` |
| dbus-daemon killed in a fake host | started again after 1 s, the systemd gatherer works again |
| The running agent after a bus restart | broken before the fix (816815 critical), passing after it |
| `barbecue coverage`, checks that apply to kvm hana scale-up (classic) | 79 of 79 with zero errors and zero facts without value |
| `barbecue coverage`, whole catalog | 140 of 148 checks have a clean host |
| Unmatched calls after coverage | only the HA web methods on the HANA instance (explained below) |
| `barbecue test specs/checks` and increments A, B, C | 13 specs: 13 passed |
| sudo for a user without privileges | real sudo exits 0, like the rule |
| saphostctrl Ping FAILED | the agent wants exit 0 with `FAILED` on stdout, like the rule |

## Accounts and the system bus

The image build keeps a copy of its account files. fakehost writes the model's accounts over
them, so the image's own accounts keep their real ids:

```console
$ docker exec barbecue-checks-node01-1 ls -l /usr/lib/barbecue/accounts/
-rw-r--r-- 1 root root   101 Nov 27 23:11 group
-rw-r--r-- 1 root root   158 Nov 27 23:11 passwd
-rw-r----- 1 root shadow  55 Nov 27 23:11 shadow
$ docker exec barbecue-checks-node01-1 cat /etc/passwd
root:x:0:0:root:/root:/bin/bash
nobody:x:65534:65534:nobody:/var/lib/nobody:/usr/sbin/nologin
messagebus:x:499:499:User for D-Bus:/run/dbus:/usr/sbin/nologin
hacluster:x:90:90:heartbeat processes:/var/lib/heartbeat/cores/hacluster:/bin/bash
prdadm:x:1001:79:SAP System Administrator:/home/prdadm:/bin/sh
$ docker exec barbecue-checks-node01-1 cat /etc/group
root:x:0:
shadow:x:15:
trusted:x:42:
users:x:100:
nogroup:x:65533:
nobody:x:65534:
messagebus:!:499:
haclient:x:90:hacluster
sapinst:x:1001:prdadm
sapsys:x:79:
```

The image has no `ps`, `awk` or `pkill`, so a small script reads `/proc`:

```console
$ docker exec barbecue-checks-node01-1 sh /tmp/procs.sh
22 uid=499 /run/rosetta/rosetta /usr/bin/dbus-daemon dbus-daemon --system --nofork --nopidfile
23 uid=0 /usr/bin/trento-agent start
```

### dbus-daemon stops

```console
$ docker exec barbecue-checks-node01-1 trento-agent facts gather --gatherer systemd@v2 --argument sbd.service
Value:
#{
  "active_state": "active",
  "description": "Shared-storage based fencing daemon",
  "id": "sbd.service",
  "load_state": "loaded",
  "need_daemon_reload": false,
  "unit_file_preset": "disabled",
  "unit_file_state": "enabled"
}
$ docker exec barbecue-checks-node01-1 kill 22
after 1s: 412 uid=499 /run/rosetta/rosetta /usr/bin/dbus-daemon dbus-daemon --system --nofork --nopidfile
fakehost: dbus-daemon exited (Ok(ExitStatus(unix_wait_status(0))))
fakehost: starting dbus-daemon again in 1s
$ docker exec barbecue-checks-node01-1 trento-agent facts gather --gatherer systemd@v2 --argument sbd.service
Value:
#{
  "active_state": "active",
  ...
  "unit_file_state": "enabled"
}
```

### The running agent keeps its old connection (found and fixed)

A new `facts gather` process connects again, but the running agent does not. Its
`systemd@v2` gatherer opens the bus connection once, at the agent start, and agent 3.2.0 has
no reconnect (`internal/core/dbus/dbus.go`). A probe spec selects check 816815 (sbd.service
state, through wanda and the running agent). A script waits until fakehost restarts the agent
for the spec's identity, then kills dbus-daemon on both nodes before the check runs.

Before the fix:

```console
killed dbus-daemon 412
killed dbus-daemon 22
  FAILED  then  check_result: {"check":"816815","cluster":"hana_cluster","result":"passing"} (120.0s)
          check 816815: expected result "passing", actual "critical" (after 120s)
[agent] 2026-11-27 23:14:09 ERROR fact gathering error: systemd-unit-error - error getting systemd unit properties: argument sbd.service: dbus: connection closed by user
```

The same spec without the kill passes in 2.5 s. Commit ed7ce86 restarts the agent each time
the bus comes up after the first start. With a fresh salt, the same schedule (hosts register
in 6.1 s, the bus dies 3 s after the agent start):

```console
killed dbus-daemon 228
killed dbus-daemon 227
barbecue:   passed given setup: reset to hana-scale-up with salt bus-probe-1795821559, wait for the hosts (6088ms)
barbecue:   passed then check_result: {"check":"816815","cluster":"hana_cluster","result":"passing"} (2019ms)
fakehost: dbus-daemon exited (Ok(ExitStatus(unix_wait_status(0))))
[fakehost] the system bus is up again, restarting the agent
[agent] 2026-11-27 23:19:24 INFO Starting the Console Agent...
```

## Coverage

```console
$ barbecue coverage --project checks --checks-image registry.suse.com/trento/trento-checks:1.4.0
barbecue: 148 checks, hosts node01 node02, compose project barbecue-checks
barbecue: node02: gathering 78 facts
barbecue: node01: gathering 78 facts
CHECK   HOST    GATHERERS                 OK  ERRORS  NO VALUE  FIRST ERROR
2A4BEE  node01  ini_files@v1              1   0       0
3A9890  node01  saptune@v1                1   0       0
438525  node01  hosts@v1,cibadmin@v1      2   0       0
790926  node01  verify_password@v1        1   0       0
816815  node01  systemd@v2                1   0       0
8F6362  node01  sudoers@v1,ini_files@v1   2   0       0
8F6363  node01  sudoers@v1,ini_files@v1   2   0       0
ABA3CA  node01  saphostctrl@v1            1   0       0
...
140 of 148 checks have a host with zero gathering errors and zero facts without value
```

The rows of node02 and of the other checks are left out. The exit code is 1, because 8
checks have no clean host.

### The checks that apply to kvm hana scale-up

79 checks of the 1.4.0 catalog apply to a kvm cluster of type `hana_scale_up` with the
classic architecture and `performance_optimized`. The filter reads the metadata keys
`target_type`, `cluster_type`, `provider`, `architecture_type` and `hana_scenario`. None of
these checks has a check-level `when`. Filtered from the JSON matrix:

```text
applies=79 rows=158 clean_checks=79 checks_with_problems=0
```

The first coverage run had one problem among them, fixed in commit aae3a28:

```text
3A9890 node01 errors=1 no_value=0 gatherers=saptune@v1 first_error=saptune_note_verify: fact gathering error: saptune-cmd-error - error executing saptune command: unexpected end of JSON input
```

`saptune --format json note verify` had no rule. It answers from `saptune.verifications` now.

The known exceptions do not show as gathering errors. DA114A and 32CFC6 (two corosync rings)
and 61451E (three SBD devices) gather their facts cleanly and fail at evaluation. mount_info
has no check, and B3BD54 is an ASCS/ERS check.

### The 8 uncovered checks

None of them applies to classic kvm hana scale-up. The package is not installed, and rpm
answers like the real rpm:

| Check | Cluster type | Fact |
|---|---|---|
| 0B2F82, 31ADCA | scale-up and scale-out, angi only | `SAPHanaSR-angi is not installed` |
| 33B87B, 442182, 48EEDC, 801E6A, 87EE50, C74B02 | ascs_ers | NetWeaver packages, `systemd`, `resource-agents` not installed |

The `ascs-ers` baseline carries these packages for the ASCS/ERS scenario of phase 2b.

### Unmatched calls

The call log before the coverage runs ends at sequence 4367. After two coverage runs:

```text
calls during the two coverage runs 478 unmatched 8
  2 x node01 Soap 00 HACheckConfig
  2 x node01 Soap 00 HAGetFailoverConfig
  2 x node02 Soap 00 HACheckConfig
  2 x node02 Soap 00 HAGetFailoverConfig
```

These are on purpose. The HANA instance has no `ha_check_config` or `ha_failover_config` in
the model, so the SOAP rules do not match and fakehost returns the SOAP fault. The agent logs
the fault and leaves the instance out (`sapcontrol.go`), and the fact is an empty map. A rule
for them claims an answer of sapstartsrv without the SAP HA interface, and we have no real
answer to compare with. An ASCS/ERS instance gets these keys from its scenario.

The first run also had `saptune --format json note verify` (exit 127), fixed in aae3a28.

## Specs

```console
$ barbecue test --project checks specs/checks specs/increment-a specs/increment-b specs/increment-c
PASS Checks flip hosts (specs/checks/hosts.yaml, 10.8s)
PASS Checks flip ini_files (specs/checks/ini_files.yaml, 10.7s)
PASS Checks flip saphostctrl (specs/checks/saphostctrl.yaml, 10.7s)
PASS Checks flip sudoers (specs/checks/sudoers.yaml, 10.6s)
PASS Checks flip verify_password (specs/checks/verify_password.yaml, 10.7s)
PASS Increment A failover (specs/increment-a/failover.yaml, 14.5s)
PASS Increment A registration (specs/increment-a/registration.yaml, 6.2s)
PASS Increment A sr broken (specs/increment-a/sr-broken.yaml, 12.4s)
PASS Increment B baseline checks (specs/increment-b/baseline.yaml, 8.7s)
PASS Increment B corosync token drift (specs/increment-b/drift.yaml, 10.9s)
PASS Increment C cluster maintenance (specs/increment-c/cluster-maintenance.yaml, 10.4s)
PASS Increment C saptune apply (specs/increment-c/saptune-apply.yaml, 14.6s)
PASS Increment C saptune change (specs/increment-c/saptune-change.yaml, 14.5s)
13 specs: 13 passed, 0 failed, 0 broken (145.7s)
```

Each flip spec ends with `no_unmatched_calls: true`. One of them in full:

```text
PASS Checks flip saphostctrl (specs/checks/saphostctrl.yaml, 10.7s)
  ok      given setup: reset to hana-scale-up with salt checks-flip-saphostctrl, wait for the hosts (6.2s)
  ok      given hosts_registered: {"count":2,"heartbeat":"passing"} (0.0s)
  ok      given cluster: {"name":"hana_cluster","provider":"kvm","type":"hana_scale_up"} (0.0s)
  ok      given select_checks: {"checks":["ABA3CA"],"cluster":"hana_cluster"} (0.3s)
  ok      given start_checks: {"cluster":"hana_cluster"} (0.0s)
  ok      given check_result: {"check":"ABA3CA","cluster":"hana_cluster","result":"passing"} (2.0s)
  ok      when  patch: [{"set":{"path":"hosts[name=node01].sap.hostctrl.ping","value":"FAILED"}}] (0.1s)
  ok      when  start_checks: {"cluster":"hana_cluster"} (0.0s)
  ok      then  check_result: {"check":"ABA3CA","cluster":"hana_cluster","result":"critical"} (2.0s)
  ok      then  no_unmatched_calls: true (0.0s)
```

## Two open points from the review

### saphostctrl Ping FAILED

A real host agent is not available here, so the agent source decides. The gatherer runs
`saphostctrl -function Ping` with `OutputContext`: a non-zero exit is a
`saphostctrl-command-error`, a gathering error, and the check errors instead of failing. The
agent's own test for a failed Ping (`TestSapHostCtrlGatherPingFailed`) returns
`FAILED (     497 usec)` with no error, and gets the fact `{status: FAILED, elapsed: 497}`.
Check ABA3CA's failure message prints that status. The rule answers exit 0 with
`FAILED ( <usec> usec)`, and the live flip spec above turns ABA3CA critical, not errored.

### sudo for a user without privileges

Real sudo 1.9.17p1 of SLE 16, in a throwaway `bci-base:16.0` container (removed after the
run). The SUSE sudoers lets every user run `(ALL) ALL` with `targetpw`, so that line goes first:

```console
$ sudo -l -U probeuser          # with the default sudoers
User probeuser may run the following commands on d05b7e267e6b:
    (ALL) ALL
exit=0
$ sudo -l -U nosuchuser
sudo: unknown user nosuchuser
exit=1
$ sudo -l -U probeuser          # with probe entries in /etc/sudoers.d
    (ALL) ALL
    (ALL) NOPASSWD: /usr/sbin/crm_attribute -n hana_prd_site_srHook_*, /usr/sbin/SAPHanaSR-hookHelper --sid\=PRD --case\=checkTakeover
exit=0
$ sudo -l -U probeuser          # with the `ALL ALL=(ALL) ALL` line of /usr/etc/sudoers commented out
User probeuser is not allowed to run sudo on 8625f5c82543.
exit=0
```

The rule `sudo-list` answers the same text with exit 0. Real sudo also prints the `\=` escape
and joins the commands of one sudoers line with `, `, like the template.

## More gatherers, live

```console
$ trento-agent facts gather --gatherer verify_password@v1 --argument hacluster
Value:
false
$ trento-agent facts gather --gatherer saphostctrl@v1 --argument Ping
Value:
#{
  "elapsed": 543,
  "status": "SUCCESS"
}
$ trento-agent facts gather --gatherer sudoers@v1
Value:
[
  #{
    "command": "/usr/sbin/crm_attribute -n hana_prd_site_srHook_*",
    "no_password": true,
    "run_as_group": "",
    "run_as_user": "ALL",
    "user": "prdadm"
  },
  #{
    "command": "/usr/sbin/SAPHanaSR-hookHelper --sid\\=PRD --case\\=checkTakeover",
    "no_password": true,
    "run_as_group": "",
    "run_as_user": "ALL",
    "user": "prdadm"
  }
]
$ trento-agent facts gather --gatherer sysctl@v1 --argument kernel.numa_balancing
2026-11-27 23:27:40 ERROR Invalid sysctl output line line=
Value:
0
$ trento-agent facts gather --gatherer fs_usage@v1 --argument /hana/data/PRD
Value:
[
  #{
    "available": 214643508,
    "blocks": 268304384,
    "capacity": 21,
    "filesystem": "/dev/mapper/vg_hana-lv_data",
    "mountpoint": "/hana/data",
    "used": 53660876
  }
]
$ trento-agent facts gather --gatherer os-release@v1
Value:
#{
  "ANSI_COLOR": "0;32",
  "CPE_NAME": "cpe:/o:suse:sles:16:16.0",
  "ID": "sles",
  "ID_LIKE": "suse",
  "NAME": "SLES",
  "PRETTY_NAME": "SUSE Linux Enterprise Server 16.0",
  "VERSION": "16.0",
  "VERSION_ID": "16.0"
}
```

The sysctl gatherer logs `Invalid sysctl output line` for the empty piece after the last
newline (`sysctl.go:96`). Real `sysctl -a` output ends with a newline too, so a real host logs
the same line.

## Cleanup

The stack, its volumes and the images of the project `checks` are removed (see the report).
