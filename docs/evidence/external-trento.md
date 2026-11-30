<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Evidence: fake agents against a Trento outside the stack (phase 1)

Phase 1 runs on one Mac with Docker Desktop (arm64, amd64 emulation). There are no Lima VMs.
Two barbecue stacks play the two sides:

- `extsrv` is the "external" Trento: `barbecue up --with-server --port-base 31000
  --subnet 172.31.14.0/24`. Web is on 127.0.0.1:31000, wanda on 31001, RabbitMQ on 31002.
- `extagents` has only the controller and the fake hosts. Its agents use extsrv through
  `--server-url`, with port base 32000 and subnet 172.31.15.0/24.

extsrv runs a copy of `hana-scale-up` with another name, so its own hosts have other agent
IDs than the hosts of extagents. After its `up`, its two hosts are stopped. They stay in its
web with a critical heartbeat, as hosts that are not the business of extagents.

The output below is real. It holds no secrets: barbecue never prints the AMQP URL, and the
admin password and the AMQP URL go in as files.

## 1. Agents reach a server on localhost

```console
$ barbecue up --project extagents --server-url http://localhost:31000 \
    --admin-password-file .barbecue/extsrv/admin-password \
    --facts-service-url-file .barbecue/extsrv/facts-service-url \
    --port-base 32000 --subnet 172.31.15.0/24
barbecue: localhost:31000 is this machine: the fake hosts use host.docker.internal:31000 instead
barbecue: localhost:31002 is this machine: the fake hosts use host.docker.internal:31002 instead
barbecue: waiting for Trento at http://localhost:31000
barbecue: pushed the agent settings to the controller
barbecue: checking from a fake-host container that http://host.docker.internal:31000 answers and that the AMQP broker host.docker.internal:31002 takes connections
[preflight] web http://host.docker.internal:31000/api/healthz answers HTTP 200 (host.docker.internal is 192.168.65.254, fdc4:f303:9324::254)
[preflight] AMQP host.docker.internal:31002 takes connections (host.docker.internal is 192.168.65.254, fdc4:f303:9324::254)
barbecue: starting the fake hosts
barbecue: waiting for 2 hosts to register
Stack barbecue-extagents is up.
Trento web:  http://localhost:31000
The fake hosts stay registered there until `barbecue down --project extagents --deregister`.
  node01     172.31.15.11    a4514521-1676-55fc-85d0-27aaf69c3b91  registered
  node02     172.31.15.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
```

The web of extsrv lists both stacks. Only the hosts of extagents (172.31.15.x) pass:

```text
fcaa394a-cfa9-5a80-92be-894d87d8d361 node01 critical 172.31.14.11
a4514521-1676-55fc-85d0-27aaf69c3b91 node01 passing 172.31.15.11
c5edc3b6-d6b7-5c94-84e7-6285aba68d7d node02 critical 172.31.14.12
48551a7b-a68b-5e96-a07d-ad3ef3255351 node02 passing 172.31.15.12
```

## 2. Specs against the external server

Without `--wanda-url`, `barbecue test` stops before it does anything:

```console
$ barbecue test --project extagents --server-url http://localhost:31000 specs/increment-a
barbecue: pass --wanda-url for a Trento server outside the stack: https://<server>/wanda behind the reverse proxy of an RPM, container or Kubernetes install, or http://localhost:4001 for a local development server
exit=2
```

With it:

```console
$ barbecue test --project extagents --server-url http://localhost:31000 \
    --wanda-url http://localhost:31001 specs/increment-a
3 specs: 3 passed, 0 failed, 0 broken (30.9s)

$ barbecue test --project extagents --server-url http://localhost:31000 \
    --wanda-url http://localhost:31001 specs/operations
15 specs: 9 passed, 0 failed, 6 broken (157.8s)
```

The 6 broken specs need the scenario `single-hana-single-app`. A stack serves only the
scenarios of its own folder, with its own host containers:

```text
resetting the controller: POST /v1/reset: 400 Bad Request: "scenario single-hana-single-app: No such file or directory (os error 2)"; this stack does not serve the scenario single-hana-single-app, which the spec needs.
```

This is the design (CI runs each spec scenario on its own stack), not a fault of the
external mode. On a stack for that scenario (`--scenario
scenarios/photofinish/single-hana-single-app --templates templates`), against the same
external server:

```text
PASS Operations database start (specs/operations/database-start.yaml, 22.3s)
PASS Operations database stop (specs/operations/database-stop.yaml, 30.4s)
PASS Operations SAP instance start (specs/operations/sap-instance-start.yaml, 14.4s)
PASS Operations SAP instance stop (specs/operations/sap-instance-stop.yaml, 12.2s)
PASS Operations SAP system start (specs/operations/sap-system-start.yaml, 22.4s)
PASS Operations SAP system stop (specs/operations/sap-system-stop.yaml, 22.2s)
6 specs: 6 passed, 0 failed, 0 broken (123.9s)
```

So all 15 operation specs pass against the external server.

## 3. Cleanup: `down --deregister`

Before the cleanup, the web of extsrv held 28 hosts: 26 of extagents (13 identities, one
per `up` and per spec reset, two hosts each) and the 2 stopped hosts of extsrv.

```console
$ barbecue down --project extagents --deregister
barbecue: stopping the agents of node01, node02
barbecue: waiting until Trento sees that the agents stopped, then removing up to 26 fake hosts
barbecue: stopping barbecue-extagents
Removed node01 (173de452-b362-5577-98fd-c60e91f46c9b) from Trento.
...                      (24 more lines, one per agent ID)
Removed node02 (d8530222-3416-5fa9-a470-f2c161f4bc45) from Trento.
Stack barbecue-extagents is down.
```

It took 15 seconds. Afterwards the web of extsrv holds only its own hosts:

```text
2 hosts left in the external web
fcaa394a-cfa9-5a80-92be-894d87d8d361 node01 critical 172.31.14.11
c5edc3b6-d6b7-5c94-84e7-6285aba68d7d node02 critical 172.31.14.12
```

Without the flag, `down` reminds:

```console
$ barbecue down --project extagents
barbecue: the fake hosts stay registered in Trento at https://trento.127.0.0.1.sslip.io:31443; remove them with `barbecue down --project extagents --deregister`
Stack barbecue-extagents is down.
```

## 4. A private CA in front of web

A throwaway nginx container (`registry.suse.com/suse/nginx`) terminates TLS with a
certificate for `trento.127.0.0.1.sslip.io` from a self-signed CA. It proxies `/` to the web
of extsrv and `/wanda/` to its wanda, like the NGINX of an RPM install, and listens on
127.0.0.1:31443. The name resolves to 127.0.0.1 on the Mac and in public DNS.

Without `--ca-file`, barbecue's own client says why it waits in vain:

```text
Error: Trento at https://trento.127.0.0.1.sslip.io:31443 was not ready within 15s (last error: GET https://trento.127.0.0.1.sslip.io:31443/api/readyz: error sending request for url (https://trento.127.0.0.1.sslip.io:31443/api/readyz): client error (Connect): invalid peer certificate: UnknownIssuer); see `docker compose logs web`
```

(The hint at `docker compose logs web` is gone for external servers since then.)

A broker that does not answer stops `up` before the hosts start. Here the AMQP URL points at
a closed port. The web check in the same container passes, with the CA:

```text
[preflight] trusting the CA of barbecue up --ca-file
[preflight] web https://trento.127.0.0.1.sslip.io:31443/api/healthz answers HTTP 200 (trento.127.0.0.1.sslip.io is 192.168.65.254, fdc4:f303:9324::254)
Error: the preflight failed: a fake host cannot reach the Trento server:
  AMQP host.docker.internal:31009 takes no connection (host.docker.internal is 192.168.65.254, fdc4:f303:9324::254): Network is unreachable (os error 101)
```

That message showed the reason of the last address only (IPv6) and hid "connection refused"
of IPv4. Now each address gets its own reason (offline test
`preflight_names_the_reason_of_every_address_of_the_broker`).

### A bug that the first CA run found

With the CA, the preflight passed, but the agents did not register. The agent log:

```text
[agent] ERROR Error while sending the heartbeat to the server error=Post "https://trento.127.0.0.1.sslip.io:31443/api/v1/hosts/a4514521-1676-55fc-85d0-27aaf69c3b91/heartbeat": dial tcp 127.0.0.1:31443: connect: connection refused
```

Docker writes the `extra_hosts` line for the name into `/etc/hosts`. Then the file sync of
fakehost writes the `/etc/hosts` of the model over it, so the agent asks DNS again and gets
127.0.0.1. `host.docker.internal` still worked, because Docker Desktop's DNS knows that
name. The preflight container does not sync files, so it did not see the problem.

The fix: compose tells fakehost the mapped names (`BARBECUE_KEEP_HOSTS`). fakehost copies
docker's lines for them at its start and appends them to every `/etc/hosts` it writes. After
an image rebuild, the same run:

```text
[preflight] trusting the CA of barbecue up --ca-file
[preflight] web https://trento.127.0.0.1.sslip.io:31443/api/healthz answers HTTP 200 (trento.127.0.0.1.sslip.io is 192.168.65.254, fdc4:f303:9324::254)
[preflight] AMQP host.docker.internal:31002 takes connections (host.docker.internal is 192.168.65.254, fdc4:f303:9324::254)
barbecue: starting the fake hosts
barbecue: waiting for 2 hosts to register
Stack barbecue-extagents is up.
Trento web:  https://trento.127.0.0.1.sslip.io:31443
  node01     172.31.15.11    a4514521-1676-55fc-85d0-27aaf69c3b91  registered
  node02     172.31.15.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
```

Inside node01:

```text
[fakehost] trusting the CA of barbecue up --ca-file
[fakehost] keeping 4 lines of docker's /etc/hosts for the server
$ ls /etc/pki/trust/anchors/
barbecue-ca.pem
$ getent hosts trento.127.0.0.1.sslip.io
fdc4:f303:9324::254 trento.127.0.0.1.sslip.io
```

`barbecue test` over HTTPS, with wanda behind `/wanda/` (3 requests reached it there):

```console
$ barbecue test --project extagents \
    --wanda-url https://trento.127.0.0.1.sslip.io:31443/wanda \
    specs/increment-a/registration.yaml specs/operations/cluster-resource-refresh.yaml
2 specs: 2 passed, 0 failed, 0 broken (14.4s)
```

`down --deregister` then removed the 6 agent IDs of this stack, and the 2 hosts of extsrv
stayed.

## What is not verified live

- `amqps://`. The agent library (go-rabbitmq on amqp091) uses the system trust store for
  `amqps://`, which holds the CA. The live run kept AMQP plain. An AMQPS URL needs the broker
  password, and that password stays in a file that only barbecue reads.
- A Linux docker engine. There, `host-gateway` is the bridge address, and a server that
  listens on 127.0.0.1 only is not reachable from containers. The preflight reports that.
- The image with the per-address preflight message. Only that message changed after the
  last image build, so the offline test covers it.
- Phase 2 (the training labs on Lima).

## Cleanup

The stacks `extsrv` and `extagents`, their networks and volumes, the TLS proxy container
and the images of both projects are removed. The pulled base images stay.
