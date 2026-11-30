<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: import lane, phase 1

This file records the checks of phase 1 of the import lane (design addendum section 4):
a second stack beside the first, collector mode, the round-trip comparator, network
fidelity in fakehost, and a web query that shows no credentials.

The output below is real. It holds no secrets. The CLI read the stack credentials itself,
and this file quotes no agent log line.

## Summary

| Check of the brief | Result |
|---|---|
| `cargo test --workspace`, clippy `-D warnings`, `cargo fmt --check` | Pass: 251 tests, 0 failures. |
| Bring up `--collector` as project `collect` (compose project `barbecue-collect`) | Blocked: Docker cannot build an image or create a container (see below). |
| Collected payloads of both hosts of `hana-scale-up` | Shown with the controller run natively. Payloads posted the way the agent posts them, not by the agent. |
| One `roundtrip` run against a fixture | Shown against the native controller: equal, different (exit 1), JSON, setup errors (exit 2). |
| Extra IP address inside a fake host (`ip -brief addr`) | Blocked: no container can start. The controller side is shown. |
| Metadata request answered from the model, `curl` inside a fake host | Blocked inside a fake host. The controller answer is shown. |
| `barbecue trento get` | Shown against the web of `barbecue-default`: its login fails with 500 because its database is down, and the error shows no credential. |
| Bring the second stack down | Nothing of it was created: no container, network or image. |

## The Docker problem

The disk of the Mac was full for some minutes before the build. Since then the Docker
Desktop VM keeps its containerd metadata on a read-only file system. No image builds and no
container starts. A restart of Docker Desktop fixes this, but it also stops the shared stack
`barbecue-default`. So this lane did not restart Docker Desktop.

```text
$ barbecue up --project collect --collector --port-base 25000 --subnet 172.31.8.0/24 --build --timeout 900
barbecue: wrote /Volumes/workspace/barbecue-wt/import/.barbecue/collect/compose.yaml
barbecue: building the images
 Image barbecue/controller:local-collect Building
 Image barbecue/fakehost:rpm-3.2.0-collect Building
 Image barbecue/fakehost:rpm-3.2.0-collect Building
#1 [internal] load local bake definitions
#1 reading from stdin 2.32kB done
#1 DONE 0.0s
failed to solve: write /var/lib/desktop-containerd/daemon/io.containerd.metadata.v1.bolt/meta.db: read-only file system

Error: docker compose build failed (exit status: 1)

$ docker create --name bbq-i1-probe registry.suse.com/bci/bci-base:16.0 true
Error response from daemon: write /var/lib/desktop-containerd/daemon/io.containerd.metadata.v1.bolt/meta.db: read-only file system

$ docker compose -p barbecue-collect ps -a
NAME      IMAGE     COMMAND   SERVICE   CREATED   STATUS    PORTS

$ curl -s -w ' %{http_code}\n' http://127.0.0.1:24000/api/healthz
{"database":"fail"} 500

$ docker ps --filter name=barbecue-default --format '{{.Names}} {{.Status}}'
barbecue-default-postgres-1 Up About an hour (unhealthy)
...
```

The `up` run still shows two things of part A: the second project builds its own images
(`barbecue/controller:local-collect`, `barbecue/fakehost:rpm-3.2.0-collect`), so it never
replaces the images of `barbecue-default`.

The image change of part D (`zypper in iproute2`) did not build. The package is in the BCI
16.0 repository: `x86_64/iproute2-6.12-160000.4.1.x86_64.rpm` in
`https://updates.suse.com/SUSE/Products/SLE-BCI/16.0/x86_64/product/`.

## Native checks without Docker

The controller ran on the Mac as `barbecue controller`, with the scenario `hana-scale-up`,
the template library and the subnet of the second stack:

```text
$ BARBECUE_SUBNET=172.31.8.0/24 barbecue controller --scenario scenarios/hana-scale-up \
    --templates templates --listen 127.0.0.1:25900
WARN barbecue::controller: the API is unauthenticated: set --token or BARBECUE_TOKEN
INFO barbecue::controller: controller listening on 127.0.0.1:25900
```

A stack file `.barbecue/native/stack.json` pointed the CLI at it (collector mode, port
base 25000, subnet 172.31.8.0/24, no token). The fixture is a copy of web 3.2.0
`test/fixtures/scenarios/hana-scale-up-angi`. The importer does not exist yet, so the copy
changes one value per host: the `hostname` of the two host discovery files, `vmangi01` to
`node01` and `vmangi02` to `node02`.

### A: host IPs come from the subnet

```text
$ curl -s http://127.0.0.1:25900/v1/hosts | python3 -I -c '...print name and ip...'
node01 172.31.8.11
node02 172.31.8.12
```

The scenario has 172.31.0.11 and 172.31.0.12. Each IP keeps its host part and takes the
network of the subnet.

### B: collector endpoints

The script posts each fixture payload to `POST /api/v1/collect` as the agent does. It sends the
`X-Trento-Apikey` header and the agent ID that the controller gives the host.
`demo-collector-key` is a test value of this run.

```text
$ curl -s -o /dev/null -w '%{http_code}\n' -X PUT http://127.0.0.1:25900/v1/agent-settings -H 'Content-Type: application/json' -d '{"server_url":"http://controller:24900","api_key":"demo-collector-key","facts_service_url":"amqp://trento:x@rabbitmq:5672","log_level":"info"}'
204

$ post node01 host_discovery /tmp/i1/fixture-demo/851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json wrong-key
401

$ post node02 cloud_discovery 4b67842f-ccf7-46a4-a344-9e918648b117_cloud_discovery.json
202
$ post node02 ha_cluster_discovery 4b67842f-ccf7-46a4-a344-9e918648b117_ha_cluster_discovery.json
202
$ post node02 host_discovery 4b67842f-ccf7-46a4-a344-9e918648b117_host_discovery.json
202
$ post node02 sap_system_discovery 4b67842f-ccf7-46a4-a344-9e918648b117_sap_system_discovery.json
202
$ post node02 saptune_discovery 4b67842f-ccf7-46a4-a344-9e918648b117_saptune_discovery.json
202
$ post node02 subscription_discovery 4b67842f-ccf7-46a4-a344-9e918648b117_subscription_discovery.json
202
$ post node01 cloud_discovery 851a4dd3-9693-44c3-a40b-b32d22872e74_cloud_discovery.json
202
$ post node01 ha_cluster_discovery 851a4dd3-9693-44c3-a40b-b32d22872e74_ha_cluster_discovery.json
202
$ post node01 host_discovery 851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json
202
$ post node01 sap_system_discovery 851a4dd3-9693-44c3-a40b-b32d22872e74_sap_system_discovery.json
202
$ post node01 saptune_discovery 851a4dd3-9693-44c3-a40b-b32d22872e74_saptune_discovery.json
202
$ post node01 subscription_discovery 851a4dd3-9693-44c3-a40b-b32d22872e74_subscription_discovery.json
202

$ curl -s http://127.0.0.1:25900/v1/collected | python3 -I -c '...print host, type, count...'
node01 cloud_discovery count 1
node01 ha_cluster_discovery count 1
node01 host_discovery count 1
node01 sap_system_discovery count 1
node01 saptune_discovery count 1
node01 subscription_discovery count 1
node02 cloud_discovery count 1
node02 ha_cluster_discovery count 1
node02 host_discovery count 1
node02 sap_system_discovery count 1
node02 saptune_discovery count 1
node02 subscription_discovery count 1

$ curl -s -o /dev/null -w '%{http_code}\n' -X POST http://127.0.0.1:25900/api/v1/hosts/x/heartbeat -H 'X-Trento-Apikey: demo-collector-key'
204
```

### C: round-trip report

The payloads equal the fixture:

```text
$ barbecue roundtrip --project native --fixture /tmp/i1/fixture-demo --wait 10s
barbecue: waiting for 12 payloads of 2 hosts
node01 cloud_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_cloud_discovery.json)
node01 ha_cluster_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_ha_cluster_discovery.json)
node01 host_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json)
node01 sap_system_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_sap_system_discovery.json)
node01 saptune_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_saptune_discovery.json)
node01 subscription_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_subscription_discovery.json)
node02 cloud_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_cloud_discovery.json)
node02 ha_cluster_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_ha_cluster_discovery.json)
node02 host_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_host_discovery.json)
node02 sap_system_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_sap_system_discovery.json)
node02 saptune_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_saptune_discovery.json)
node02 subscription_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_subscription_discovery.json)
12 payloads, no differences
[exit 0]
```

Then node01 posts two edited payloads. The host discovery looks like one that agent 3.2.0
sends from a fake host:

- `os_version` 16.0, `agent_version` 3.2.0 and other hardware values.
- The compose address 172.31.8.11 in `ip_addresses`, with its netmask.
- Numeric netmasks.
- The new fields `prometheus_targets`, `prometheus_mode` and `last_boot_timestamp`.

The cluster discovery has another `State`, another `Id` and another last change time. The
report shows only the values that the ignore list does not cover:

```text
$ barbecue roundtrip --project native --fixture /tmp/i1/fixture-demo
barbecue: waiting for 12 payloads of 2 hosts
node01 cloud_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_cloud_discovery.json)
node01 ha_cluster_discovery: 1 difference (851a4dd3-9693-44c3-a40b-b32d22872e74_ha_cluster_discovery.json)
  $.State: fixture "S_IDLE", collected "S_TRANSITION_ENGINE"
node01 host_discovery: 1 difference (851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json)
  $.os_version: fixture "15-SP5", collected "16.0"
node01 sap_system_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_sap_system_discovery.json)
node01 saptune_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_saptune_discovery.json)
node01 subscription_discovery: equal (851a4dd3-9693-44c3-a40b-b32d22872e74_subscription_discovery.json)
node02 cloud_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_cloud_discovery.json)
node02 ha_cluster_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_ha_cluster_discovery.json)
node02 host_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_host_discovery.json)
node02 sap_system_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_sap_system_discovery.json)
node02 saptune_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_saptune_discovery.json)
node02 subscription_discovery: equal (4b67842f-ccf7-46a4-a344-9e918648b117_subscription_discovery.json)
2 differences in 2 of 12 payloads
[exit 1]
```

The same run with `--json`, filtered to the payloads that differ. The exit code of this
pipeline is the one of the filter, so it is not shown.

```text
$ barbecue roundtrip --project native --fixture /tmp/i1/fixture-demo --json | python3 -I -c '...payloads with differences...'
barbecue: waiting for 12 payloads of 2 hosts
{
  "differences": 2,
  "payloads": [
    {
      "host": "node01",
      "discovery_type": "ha_cluster_discovery",
      "fixture_agent_id": "851a4dd3-9693-44c3-a40b-b32d22872e74",
      "fixture_file": "/tmp/i1/fixture-demo/851a4dd3-9693-44c3-a40b-b32d22872e74_ha_cluster_discovery.json",
      "differences": [
        {
          "path": "$.State",
          "fixture": "S_IDLE",
          "collected": "S_TRANSITION_ENGINE"
        }
      ]
    },
    {
      "host": "node01",
      "discovery_type": "host_discovery",
      "fixture_agent_id": "851a4dd3-9693-44c3-a40b-b32d22872e74",
      "fixture_file": "/tmp/i1/fixture-demo/851a4dd3-9693-44c3-a40b-b32d22872e74_host_discovery.json",
      "differences": [
        {
          "path": "$.os_version",
          "fixture": "15-SP5",
          "collected": "16.0"
        }
      ]
    }
  ]
}
```

Setup errors are exit 2:

```text
$ barbecue roundtrip --project native --fixture crates/barbecue/tests/fixtures/photofinish/hana-scale-up-angi
barbecue: fixture host "vmangi02" (crates/barbecue/tests/fixtures/photofinish/hana-scale-up-angi/4b67842f-ccf7-46a4-a344-9e918648b117_host_discovery.json) is not a host of the stack; the stack has ["node01", "node02"]
[exit 2]

$ barbecue roundtrip --project native --fixture /nonexistent
barbecue: reading the fixture folder /nonexistent: No such file or directory (os error 2)
[exit 2]
```

### D: addresses and metadata in the model (controller side)

The patch sets `network.addresses` and `cloud.metadata` of node01. The metadata is the Azure
document of the fixture.

```text
$ curl -X POST http://127.0.0.1:25900/v1/patches -d '<network.addresses and cloud.metadata of node01>'
200

$ curl -s http://127.0.0.1:25900/v1/hosts/node01/network; echo
{"generation":3,"addresses":["10.70.1.4/24","10.70.1.13/24"]}

$ curl -s http://127.0.0.1:25900/v1/hosts/node02/network; echo
{"generation":3,"addresses":[]}

$ curl -s -H 'Metadata: True' 'http://127.0.0.1:25900/v1/hosts/node01/metadata/metadata/instance?api-version=2021-02-01&format=json' | python3 -I -c '...name, vmSize, ipAddress...'
vmangi02 Standard_E4s_v3 [{'privateIpAddress': '10.70.1.5'}]

$ curl -s -o /dev/null -w '%{http_code}\n' 'http://127.0.0.1:25900/v1/hosts/node01/metadata/metadata/instance?api-version=2021-02-01&format=json'
404

$ curl -s -w ' %{http_code}\n' -H 'Metadata: True' 'http://127.0.0.1:25900/v1/hosts/node02/metadata/metadata/instance?api-version=2021-02-01&format=json'
barbecue: no metadata for GET /metadata/instance on node02 404
```

Azure answers only with the `Metadata` header, and node02 has no cloud metadata. The fakehost
side has unit tests only (`net::tests` and `metadata::tests` in `crates/fakehost`). That side
adds the addresses to eth0, routes 169.254.169.254 to the host and forwards the requests.

### E: web query without credentials

`barbecue trento get` ran in the main checkout, against the web of `barbecue-default`. This is
a read-only query. The login fails because the database of that stack is down (see above).
The error names the status and no credential:

```text
$ barbecue trento get /api/v1/hosts --project default
Error: POST /api/session: 500 Internal Server Error: {"errors":[{"title":"Internal Server Error","detail":"Something went wrong."}]}
[exit 1]

$ barbecue trento get api/v1/hosts --project default
Error: the API path "api/v1/hosts" must start with /, for example /api/v1/hosts
[exit 1]
```

A test against a fake web covers the success path: `crates/barbecue/tests/trento_cli.rs`.
There, the request carries the bearer token, and the output has the JSON and no password or
token.

## Still to run live

When Docker can create containers again, run on a second stack:

```text
barbecue up --project collect --collector --port-base 25000 --subnet 172.31.8.0/24 --build
curl -s -H "Authorization: Bearer ..." http://127.0.0.1:25900/v1/collected   # or barbecue roundtrip
barbecue roundtrip --project collect --fixture <fixture copy with node01/node02 host names>
docker compose -f .barbecue/collect/compose.yaml exec node01 ip -brief addr
docker compose -f .barbecue/collect/compose.yaml exec node01 curl -s -H 'Metadata: True' \
  'http://169.254.169.254/metadata/instance?api-version=2021-02-01&format=json'
barbecue down --project collect --volumes
```

The address and metadata checks need a patch of `network.addresses` and `cloud.metadata` first,
as in section D.
