<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Connect to an existing Trento

`barbecue up --with-server` starts its own Trento Server. You can also run the fake hosts
against a Trento that you installed yourself: an RPM install with systemd, a docker or
Kubernetes install, or web and wanda from a development checkout. This page describes what
exists today.

The path is verified end to end: two stacks on one Mac with Docker Desktop, one as the
Trento and one with the fake hosts, also behind an HTTPS proxy with a private CA. The records
are in For developers: `docs/evidence/external-trento.md`. This page says at each point what
is verified and what is not.

## What barbecue needs from your Trento

- The URL of web. The command line on your machine and the agents in the containers both use
  this URL, so both must reach it.
- The user name and the password of a web user that can read the API key. The default user is
  `admin`.
- The AMQP URL of the RabbitMQ that your web and wanda use. The agents read facts requests and
  operation requests from it. The URL holds the RabbitMQ password. The fake-host containers
  must reach the broker: its port must accept connections from them.
- For `barbecue test`, the URL of wanda.
- For an `https` URL with a private CA, the CA certificate as a PEM file.

## Start the fake hosts

1. Put the web password in a file that only you can read:

   ```text
   umask 077
   printf '%s\n' 'the-admin-password' > ~/trento-admin-password
   ```

2. Give the AMQP URL in the environment, or in a file that only you can read. A flag shows in the
   process list:

   ```text
   export BARBECUE_FACTS_SERVICE_URL='amqp://trento:the-rabbitmq-password@rabbitmq.example.com:5672'
   ```

   The file form is `--facts-service-url-file <file>`. It wins over the environment variable.

3. Start the stack:

   ```text
   barbecue up --project mytrento --server-url http://trento.example.com \
     --admin-password-file ~/trento-admin-password
   ```

`--server-url` needs `--admin-password-file` and the AMQP URL. Without them, the command stops
before it starts anything:

```text
$ barbecue up --project probe --server-url http://trento.example.com
error: the following required arguments were not provided:
  --admin-password-file <ADMIN_PASSWORD_FILE>

Usage: barbecue up --admin-password-file <ADMIN_PASSWORD_FILE> --project <PROJECT> --server-url <SERVER_URL>

For more information, try '--help'.
$ barbecue up --project probe --server-url http://trento.example.com --admin-password-file ~/trento-admin-password
Error: --server-url needs the AMQP URL of the server: --facts-service-url-file <file>, or BARBECUE_FACTS_SERVICE_URL
```

The user is `admin` unless you give `--admin-user`.

`--server-url` cannot go together with `--with-server` or `--collector`.

## What `barbecue up --server-url` does

1. It writes the compose file of the stack: the controller and one container for each fake
   host. It starts no PostgreSQL, RabbitMQ, web or wanda.
2. It starts the controller and waits until `GET <url>/api/readyz` answers 200.
3. It logs in with `POST /api/session` and reads the API key from
   `GET /api/v1/settings/api_key`.
4. It gives the controller the agent settings: the web URL, the API key and the AMQP URL. The
   fake hosts fetch them from the controller.
5. It checks from a container that the fake hosts can reach web and the broker. See
   [Reach your Trento from the containers](#reach-your-trento-from-the-containers).
6. It starts the fake hosts and waits until `GET /api/v1/hosts` lists every agent ID.

The stack file `.barbecue/<project>/stack.json` keeps the web URL and the path of the password
file, never the password. `barbecue status`, `barbecue trento get` and `barbecue tui` read
them, so they work as on a stack with its own server.

## Reach your Trento from the containers

The command line runs on your machine, and the agents run in containers. A URL with `localhost`
reaches your Trento from the command line. In a container, `localhost` points at the container
itself. So `up` changes the URL for the containers and leaves yours alone:

- A URL with `localhost`, `127.0.0.1`, `[::1]` or a name that ends in `.localhost` gets the
  host `host.docker.internal` in the containers. Docker Desktop resolves that name to your
  machine. `up` says so:

  ```text
  barbecue: localhost:31000 is this machine: the fake hosts use host.docker.internal:31000 instead
  barbecue: localhost:31002 is this machine: the fake hosts use host.docker.internal:31002 instead
  ```

  This applies to the AMQP URL too, so a web at `localhost:4000` and a RabbitMQ at
  `localhost:5673` work.
- A name that resolves to your machine only, for example `trento.127.0.0.1.sslip.io`, keeps its
  spelling, so that the TLS certificate still matches. Compose maps the name to the Docker host
  with `extra_hosts`. fakehost keeps that line in the `/etc/hosts` that it writes in each
  container.
- Any other name must resolve and answer in the containers.

Before it starts the fake hosts, `up` starts one container from the fake-host image and checks
two things from inside it: web answers `GET /api/healthz` with HTTP 200, and the AMQP broker
takes connections. The container uses the same trust store as the agent. A problem stops `up`
before the hosts start, and names the reason of each address of the broker:

```text
barbecue: checking from a fake-host container that http://host.docker.internal:31000 answers and that the AMQP broker host.docker.internal:31002 takes connections
[preflight] web http://host.docker.internal:31000/api/healthz answers HTTP 200 (host.docker.internal is 192.168.65.254, fdc4:f303:9324::254)
[preflight] AMQP host.docker.internal:31002 takes connections (host.docker.internal is 192.168.65.254, fdc4:f303:9324::254)
barbecue: starting the fake hosts
```

The check ran on Docker Desktop (Mac). On a Linux Docker engine, `host-gateway` is the address of
the Docker bridge. A web that listens on `127.0.0.1` only is then not reachable from the
containers, and the check reports it. Make web and RabbitMQ listen on the bridge or on all
addresses. This case is not verified live.

## Use https and a private CA

An `https` URL works. If a public CA signed the certificate, you need nothing more. If a private
CA signed it, give the CA certificate as a PEM file:

```text
barbecue up --project mytrento --server-url https://trento.example.com \
  --admin-password-file ~/trento-admin-password --ca-file ~/my-ca.pem
```

barbecue trusts the CA on top of the system CAs, in its own requests, in the check container and
in each fake host (the agent reads the system trust store). Without `--ca-file`, barbecue says why
it waits in vain:

```text
Error: Trento at https://trento.127.0.0.1.sslip.io:31443 was not ready within 15s (last error: GET https://trento.127.0.0.1.sslip.io:31443/api/readyz: error sending request for url (https://trento.127.0.0.1.sslip.io:31443/api/readyz): client error (Connect): invalid peer certificate: UnknownIssuer)
```

The record of that run ends the message with `see docker compose logs web`. barbecue no longer
prints that hint for an outside server, because the stack has no web log. `barbecue test` and
`barbecue trento get` use the same CA.

Verified: a throwaway nginx with a certificate of a private CA in front of web and wanda, like
the NGINX of an RPM install. Not verified: `amqps://`. The agent uses the system trust store for
`amqps://` too, which holds the CA, but the live run kept AMQP plain.

## Run specs against your Trento

`barbecue test` reads the web URL from the stack file. `--server-url` overrides it.

```text
barbecue test --project mytrento --wanda-url https://trento.example.com/wanda specs/increment-a
```

Without `--wanda-url`, barbecue refuses to start, because it cannot guess the wanda URL of a
Trento outside the stack:

```text
$ barbecue test --project extagents --server-url http://localhost:31000 specs/increment-a
barbecue: pass --wanda-url for a Trento server outside the stack: https://<server>/wanda behind the reverse proxy of an RPM, container or Kubernetes install, or http://localhost:4001 for a local development server
```

The wanda URL for each kind of install:

| Install | `--wanda-url` |
|---|---|
| RPM, container or Kubernetes install with the reverse proxy in front | `https://<server>/wanda` |
| Web and wanda from a development checkout | `http://localhost:4001` |
| Another barbecue stack with `--with-server` | `http://localhost:<port base + 1>`, for example `http://localhost:31001` |

Verified: the proxy form with an NGINX that sends `/` to web and `/wanda/` to wanda (three
requests reached wanda there), and the barbecue stack. Not verified: a real RPM or Kubernetes
install. The URL of the table is what the reverse proxy of those installs serves, as the message
of barbecue says. A development server was not run either.

Only the stack's own scenario runs. A spec that needs another scenario breaks, because the
controller serves only the scenarios of the folder that the stack started with:

```text
resetting the controller: POST /v1/reset: 400 Bad Request: "scenario single-hana-single-app: No such file or directory (os error 2)"; this stack does not serve the scenario single-hana-single-app, which the spec needs.
```

Start a stack for that scenario with `--scenario`. With the specs of `specs/operations` on such
stacks, all 15 operation specs passed against the outside Trento.

Every spec resets the controller with its own salt, so each spec registers new hosts in your
Trento. Your Trento keeps them after the run. The next section removes them.

## Remove the fake hosts

The fake hosts stay registered in your Trento after `barbecue down`, with a critical heartbeat.
A stack that ran 13 identities (one for each `up` and each spec reset, two hosts each) left 26
hosts. `barbecue down --deregister` removes them:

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

The command stops the agents, waits until web marks their heartbeats critical, and then
deregisters each agent ID that the stack ran. It knows the IDs from the controller and from a list
that `up`, `test` and `reset` keep in the state folder of the stack. Hosts that this stack did
not run stay: the match is by agent ID. In the run above it took 15 seconds, and the web
held only its own two hosts afterwards.

Without the flag, `down` reminds you:

```console
$ barbecue down --project extagents
barbecue: the fake hosts stay registered in Trento at https://trento.127.0.0.1.sslip.io:31443; remove them with `barbecue down --project extagents --deregister`
Stack barbecue-extagents is down.
```

`--deregister` needs the password file of the stack, because it logs in to web. A stack without
a Trento server registered no hosts, so the flag is an error there.

