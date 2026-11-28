<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Connect to an existing Trento

`barbecue up --with-server` starts its own Trento Server. You can also run the fake hosts
against a Trento that you installed yourself: an RPM install with systemd, a docker or
Kubernetes install, or web and wanda from a development checkout. This page describes what
exists today.

TODO: another lane verifies this path end to end and extends it: network reachability from the
containers, TLS, the wanda URL and the cleanup of the fake hosts. This page gets the results
after that lane merges. The open points are marked with TODO lines.

## What barbecue needs from your Trento

- The URL of web. The command line on your machine and the agents in the containers both use
  this URL, so both must reach it.
- The user name and the password of a web user that can read the API key. The default user is
  `admin`.
- The AMQP URL of the RabbitMQ that your web and wanda use. The agents read facts requests and
  operation requests from it. The URL holds the RabbitMQ password.
- For `barbecue test`, the URL of wanda.

## Start the fake hosts

1. Put the web password in a file that only you can read:

   ```text
   umask 077
   printf '%s\n' 'the-admin-password' > ~/trento-admin-password
   ```

2. Give the AMQP URL in the environment, not as a flag. A flag shows in the process list:

   ```text
   export BARBECUE_FACTS_SERVICE_URL='amqp://trento:the-rabbitmq-password@rabbitmq.example.com:5672'
   ```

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
  --facts-service-url <FACTS_SERVICE_URL>

Usage: barbecue up --admin-password-file <ADMIN_PASSWORD_FILE> --facts-service-url <FACTS_SERVICE_URL> --project <PROJECT> --server-url <SERVER_URL>

For more information, try '--help'.
```

`--server-url` cannot go together with `--with-server` or `--collector`.

## What `barbecue up --server-url` does

1. It writes the compose file of the stack: the controller and one container for each fake
   host. It starts no PostgreSQL, RabbitMQ, web or wanda.
2. It starts the controller and waits until `GET <url>/api/readyz` answers 200.
3. It logs in with `POST /api/session` and reads the API key from
   `GET /api/v1/settings/api_key`.
4. It gives the controller the agent settings: the web URL, the API key and the AMQP URL. The
   fake hosts fetch them from the controller.
5. It starts the fake hosts and waits until `GET /api/v1/hosts` lists every agent ID.

The stack file `.barbecue/<project>/stack.json` keeps the web URL and the path of the password
file, never the password. `barbecue status`, `barbecue trento get` and `barbecue tui` read
them, so they work as on a stack with its own server.

TODO: the containers must reach the web URL. A URL with `localhost` points into each container,
not to your machine. Document the address that works for each kind of install (for example
`host.docker.internal` on Docker Desktop) after the verification.

TODO: describe `https` URLs and certificates that your machine and the containers must trust.

## Run specs against your Trento

`barbecue test` reads the web URL from the stack file. `--server-url` overrides it.

```text
barbecue test --project mytrento --wanda-url http://trento.example.com:4001 specs/increment-a
```

Without `--wanda-url`, the runner takes the host of the web URL and the wanda port of the
stack: the port base plus one, 24001 by default. That port is right for a stack from
`barbecue up --with-server`. For your own install, pass the wanda URL.

TODO: give the wanda URL of each kind of install, for example behind a reverse proxy.

Every spec resets the controller with its own salt, so each spec registers new hosts in your
Trento. Your Trento keeps them after the run.

TODO: describe how to remove the fake hosts from your Trento after a run.

## Stop the fake hosts

```text
barbecue down --project mytrento
```

This removes the controller and the fake-host containers. It does not touch your Trento. The
heartbeats stop, and web marks the hosts as critical.
