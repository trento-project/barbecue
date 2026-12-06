<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: checks lane, phase 1

Phase 1 of the checks lane adds four things:

- BCI build stages for the images.
- The rpm shim at `/usr/bin/rpm`.
- `org.freedesktop.systemd1` on D-Bus, answered by the controller.
- The `barbecue coverage` matrix.

The output below is real. It holds no secrets.

## What is not verified yet

The container part of the live check did not run. During this task, the disk of the Mac
filled up, and the file system in the Docker Desktop VM became read-only. Since then,
Docker cannot build, create a container or create a network:

```console
$ docker network create c1checks-probe
Error response from daemon: failed to update bridge store for object type *bridge.networkConfiguration: write /var/lib/docker/network/files/local-kv.db: read-only file system
$ docker build --platform linux/amd64 -f images/fakehost/Dockerfile -t barbecue-c1/fakehost:part-a .
ERROR: failed to build: failed to solve: write /var/lib/desktop-containerd/daemon/io.containerd.metadata.v1.bolt/meta.db: read-only file system
```

A restart of Docker Desktop fixes this, but it also restarts the stack `barbecue-default`.
That restart is for Nelson to do. These steps still need the container:

- The image build with the BCI rust stage, `dbus-1-daemon` and the rpm move.
- `rpm -q` inside the container.
- `trento-agent facts gather` for `package_version` and `systemd@v2`.
- `dbus-daemon --system` with the policy that fakehost writes.
- `barbecue coverage` against a real container.

The sections below run every part that works without a container. They use the real
controller, the real shim binary, go-systemd v22.7.0 (the library of agent v3.2.0), and the
real 1.4.0 catalog.

## Setup

A copy of `scenarios/hana-scale-up` in `/tmp/c1/scenarios`. Its node01 has `packages` and
`units`:

```yaml
    packages:
      pacemaker: { version: "2.1.10+20250718.fdf796ebc8", installtime: 1767225600 }
      sbd: { version: "1.5.2+20240621.0b5c8d6", installtime: 1767225600 }
    units:
      pacemaker.service:
        description: Pacemaker High Availability Cluster Manager
        load_state: loaded
        active_state: active
        unit_file_state: enabled
        unit_file_preset: disabled
        need_daemon_reload: false
```

The copy also has a scenario `rules.yaml` with three `@systemd` rules. The ops lane adds rules
like these for real. `EnableUnitFiles` and `DisableUnitFiles` each have an effect that sets
`hosts.0.units`. `Reload` answers nothing.

The controller is my own process on a free port:

```console
$ barbecue controller --scenario /tmp/c1/scenarios/hana-scale-up \
    --templates templates --scenarios-root /tmp/c1/scenarios --salt c1 \
    --listen 127.0.0.1:59455
```

## Part A: BCI only

```console
$ grep -n '^FROM' images/*/Dockerfile
images/controller/Dockerfile:9:FROM registry.suse.com/bci/rust:1.97 AS build
images/controller/Dockerfile:21:FROM registry.suse.com/bci/bci-base:16.0
images/fakehost/Dockerfile:24:FROM registry.suse.com/bci/rust:1.97 AS fakehost-build
images/fakehost/Dockerfile:35:FROM registry.suse.com/bci/bci-base:16.0 AS agent-rpm
images/fakehost/Dockerfile:44:FROM --platform=$BUILDPLATFORM registry.suse.com/bci/golang:${GO_VERSION} AS agent-git-build
images/fakehost/Dockerfile:54:FROM registry.suse.com/bci/bci-base:16.0 AS agent-git
images/fakehost/Dockerfile:57:FROM registry.suse.com/bci/bci-base:16.0 AS agent-file
images/fakehost/Dockerfile:60:FROM agent-${AGENT_SOURCE}
```

The tags exist in the registry. I checked them through the registry API, without a pull:

- `bci/rust` has `1.97` and `1.97.1`. The image is SLE 15 SP7, with Rust 1.97.1 and
  `CC=/usr/bin/gcc-15`. It sets no `CARGO_HOME`, so the stages set it.
- `bci/golang` has `1.26.0` for `amd64`, `arm64`, `ppc64le` and `s390x`. The image is SLE 15 SP7,
  with `GOPATH=/go`.

The BCI 16.0 repository has the D-Bus daemon in `dbus-1-daemon`. In SLE 16, `dbus-1`
requires `dbus-broker`. The bus config and the `messagebus` user come from `dbus-1-common`.

## Part B: rpm through the shim

The shim is the fakehost binary, run under the name `rpm`, against the controller. The
`--qf` value is the one of the agent's `package_version` gatherer, with real newlines.

```console
$ export BARBECUE_CONTROLLER=http://127.0.0.1:59455 BARBECUE_HOST=node01
$ rpm -q --qf $'VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n' pacemaker
VERSION=2.1.10+20250718.fdf796ebc8
INSTALLTIME=1767225600
---
exit 0
$ rpm -q --qf $'VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n' SAPHanaSR
package SAPHanaSR is not installed
exit 1
$ rpm -q --qf %{VERSION} saptune
3.1.2
exit 0
$ rpm -qa
barbecue: no rule for rpm -qa (exit 127)
$ BARBECUE_HOST=node02 rpm -q --qf $'VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n' pacemaker
package pacemaker is not installed
node02 exit 1
```

## Part C: systemd on D-Bus

The controller answers for `@systemd GetAll`:

```console
$ curl -s -X POST -d '{"argv":["@systemd","GetAll","pacemaker.service"],"user":null,"stdin":null}' \
    -H 'content-type: application/json' http://127.0.0.1:59455/v1/hosts/node01/exec
exit_code: 0 rule: systemd-unit-properties
Id=pacemaker.service
Description=Pacemaker High Availability Cluster Manager
LoadState=loaded
ActiveState=active
UnitFileState=enabled
UnitFilePreset=disabled
NeedDaemonReload=false
$ # the same for sapping.service, which the model lacks
exit_code: 0 rule: systemd-unit-properties
Id=sapping.service
Description=sapping.service
LoadState=not-found
ActiveState=inactive
UnitFileState=
UnitFilePreset=
NeedDaemonReload=false
```

End to end on a real bus: `dbus-daemon` (Homebrew, a private socket, an open policy) and the
fakehost D-Bus code. The fakehost code is `dbus::serve` with the shim's controller client,
started from a temporary test that is not committed. The client is a small Go program that
uses go-systemd v22.7.0 and godbus v5.2.2, the versions of agent v3.2.0. It makes the agent's
calls: `GetUnitPropertiesContext`, `GetUnitPropertyContext`, `EnableUnitFilesContext`,
`DisableUnitFilesContext`, `ReloadContext`, `ListJobsContext`, `ListUnitsContext` and
`ListUnitsByNamesContext`. On darwin, godbus ignores `DBUS_SYSTEM_BUS_ADDRESS`. So the program
dials the socket itself, with go-systemd's `NewConnection`, EXTERNAL auth and `Hello`. All
the method calls are go-systemd's own.

```console
--- go-systemd v22.7.0 client stdout ---
GetUnitPropertiesContext(pacemaker.service): map[ActiveState:active Description:Pacemaker High Availability Cluster Manager Id:pacemaker.service LoadState:loaded NeedDaemonReload:false UnitFilePreset:disabled UnitFileState:enabled] err=<nil>
GetUnitPropertiesContext(sapping.service): map[ActiveState:inactive Description:sapping.service Id:sapping.service LoadState:not-found NeedDaemonReload:false UnitFilePreset: UnitFileState:] err=<nil>
GetUnitPropertyContext(pacemaker.service, UnitFileState): "enabled" (string) err=<nil>
EnableUnitFilesContext: carries=true changes=[{symlink /etc/systemd/system/multi-user.target.wants/pacemaker.service /usr/lib/systemd/system/pacemaker.service}] err=<nil>
DisableUnitFilesContext: changes=[{unlink /etc/systemd/system/multi-user.target.wants/pacemaker.service }] err=<nil>
GetUnitPropertyContext after disable: "disabled"
ReloadContext: err=<nil>
ListJobsContext: [] err=barbecue: no rule for @systemd ListJobs
ListUnitsContext: [] err=barbecue: no rule for @systemd ListUnits
ListUnitsByNamesContext: [] err=barbecue: no rule for @systemd ListUnitsByNames pacemaker.service
```

The effect of `DisableUnitFiles` changed the model, and the next property read shows
`disabled`. The calls without a rule are D-Bus errors with the controller's message.

## The call log

`GET /v1/calls` of the controller after the runs above. Calls 10 to 19 come from the
go-systemd client. The calls with `rule=None` are unmatched.

```text
1 node01 Exec 'rpm -q --qf VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n pacemaker' rule=rpm-query-package-version exit=0
2 node01 Exec 'rpm -q --qf VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n SAPHanaSR' rule=rpm-query-package-version exit=1
3 node01 Exec 'rpm -q --qf %{VERSION} saptune' rule=rpm-saptune-version exit=0
4 node01 Exec 'rpm -qa' rule=None exit=127
5 node02 Exec 'rpm -q --qf VERSION=%{VERSION}\nINSTALLTIME=%{INSTALLTIME}\n---\n pacemaker' rule=rpm-query-package-version exit=1
6 node01 Exec 'rpm -qa' rule=None exit=127
7 node01 Exec '@systemd GetAll pacemaker.service' rule=systemd-unit-properties exit=0
8 node01 Exec '@systemd GetAll sapping.service' rule=systemd-unit-properties exit=0
9 node01 Exec '@systemd EnableUnitFiles pacemaker.service false true' rule=None exit=127
10 node01 Exec '@systemd GetAll pacemaker.service' rule=systemd-unit-properties exit=0
11 node01 Exec '@systemd GetAll sapping.service' rule=systemd-unit-properties exit=0
12 node01 Exec '@systemd GetAll pacemaker.service' rule=systemd-unit-properties exit=0
13 node01 Exec '@systemd EnableUnitFiles pacemaker.service false true' rule=c1-enable-pacemaker exit=0
14 node01 Exec '@systemd DisableUnitFiles pacemaker.service false' rule=c1-disable-pacemaker exit=0
15 node01 Exec '@systemd GetAll pacemaker.service' rule=systemd-unit-properties exit=0
16 node01 Exec '@systemd Reload' rule=c1-reload exit=0
17 node01 Exec '@systemd ListJobs' rule=None exit=127
18 node01 Exec '@systemd ListUnits' rule=None exit=127
19 node01 Exec '@systemd ListUnitsByNames pacemaker.service' rule=None exit=127
```

Call 9 ran before the scenario rules were in place. A reset of the controller loaded them.

## Part D: the coverage matrix

The catalog is the `checks/` folder of trento-project/checks at tag 1.4.0. It has 150
files. Two of them end in `.yaml.wip`, so the catalog has 148 checks. The stack is a
`stack.json` in `/tmp/c1/.barbecue/c1/`. It points at my controller, which gives the hosts.

`docker` is a stand-in script on `PATH`, because Docker cannot run containers now. The script
logs its argv. It answers `package_version` through the real rpm shim and the controller,
and it fails every other gatherer with `dry run: <gatherer> is not faked here`. So this run
shows the wiring and the matrix, not the agent.

```console
$ barbecue coverage --project c1 --checks /tmp/c1/checks-1.4.0/checks
barbecue: 148 checks, hosts node01 node02, compose project barbecue-c1
barbecue: node01: gathering 78 facts
barbecue: node02: gathering 78 facts
CHECK   HOST    GATHERERS                                         OK  ERRORS  FIRST ERROR
00081D  node01  corosync-cmapctl@v1                               0   1       max_messages: dry run: corosync-cmapctl@v1 is not faked here
00081D  node02  corosync-cmapctl@v1                               0   1       max_messages: dry run: corosync-cmapctl@v1 is not faked here
...
222A57  node01  package_version@v1                                1   0
222A57  node02  package_version@v1                                0   1       compare_sbd_version: fact gathering error: package-version-rpm-cmd-error - error while fetching package version: pack...
33B87B  node01  package_version                                   0   1       compare_supportutils_plugin_ha_sap: fact gathering error: package-version-rpm-cmd-error - error while fetching packag...
...
6 of 148 checks have a host with zero gathering errors
exit 1
```

The script received 156 calls (78 distinct facts per host). The first three:

```text
compose -p barbecue-c1 exec -T node02 trento-agent facts gather --gatherer ascsers_cluster@v1
compose -p barbecue-c1 exec -T node01 trento-agent facts gather --gatherer ascsers_cluster@v1
compose -p barbecue-c1 exec -T node01 trento-agent facts gather --gatherer cibadmin@v1
```

`--json` gives the same matrix:

```console
$ barbecue coverage --project c1 --checks /tmp/c1/checks-1.4.0/checks --json
{"checks": 148, "covered": 6, "uncovered_count": 142, "rows_count": 296}   # summary of the document
[
  {"check": "222A57", "host": "node01", "gatherers": ["package_version@v1"], "facts_ok": 1, "facts_with_errors": 0, "first_error": null},
  {"check": "222A57", "host": "node02", "gatherers": ["package_version@v1"], "facts_ok": 0, "facts_with_errors": 1,
   "first_error": "compare_sbd_version: fact gathering error: package-version-rpm-cmd-error - error while fetching package version: package sbd is not installed exit status 1"}
]
```

## Workspace checks

```console
$ cargo test --workspace          # all test binaries pass
$ cargo clippy --workspace --all-targets -- -D warnings
$ cargo fmt --check
```

## Cleanup

I stopped my controller and my private `dbus-daemon`, and I removed `/tmp/c1`. The failed
build created no image, and no container or network exists.
