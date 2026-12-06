<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# barbecue

barbecue runs the real Trento agent 3.2.0 on fake SAP hosts. A Trento Server sees hosts,
clusters, SAP systems, check results and operation results that you choose, and you can change
them while the agents run.

## Where to start

- **I want to use barbecue.** You run fake agents against a Trento installation, write specs,
  drive Cypress tests or reproduce photofinish entries. Read [docs/user/](docs/user/README.md).
- **I want to work on barbecue.** You change the controller, fakehost, the model, the rules or
  CI. Read [docs/dev/](docs/dev/README.md).

## What barbecue is

Each fake host is a container with the official `trento-agent` binary. Only the operating
system around the agent is fake. The agent runs `crm_mon`, reads `/etc/corosync/authkey` and
calls SAPControl. Each time, a small program in the container (`fakehost`) asks a central
controller for the answer. The controller renders every answer from one model of all the
hosts, so the hosts agree with each other.

You change the model with named actions, for example `failover`. The agents report the new
state at their next discovery. The commands that the agent runs for an operation also change
the model, so Trento sees the effect of the operation.

barbecue serves four jobs:

- Find agent bugs: the real agent runs, against answers that you control.
- Show web and wanda with believable data that changes live.
- Give UI work many states that are quick to produce.
- Run end-to-end tests in a deterministic way, on a laptop and in CI.

## Quick start

You need Docker (Docker Desktop or Docker Engine) and the Rust toolchain that
`rust-toolchain.toml` names. On an arm64 Mac, Docker Desktop runs the `linux/amd64` images
with emulation. The first start builds two images and pulls the Trento Server 3.2.0 images
from `registry.suse.com`. On an arm64 Mac, the first `up` took about 7 minutes (7 minutes and
13 seconds in the recorded run), most of it for the two Rust builds. Keep several gigabytes of
disk free: see [the quick start](docs/user/quick-start.md#what-you-need).

1. Get the checkout and build the command line tool. The fake agents are on the branch
   `fake-agents` of https://github.com/trento-project/barbecue until that branch merges into
   `main`:

   ```text
   git clone --branch fake-agents https://github.com/trento-project/barbecue.git
   cd barbecue
   cargo build --release -p barbecue
   export PATH="$PWD/target/release:$PATH"
   ```

2. Start a stack with two fake hosts, one cluster, one HANA database and a Trento Server:

   ```text
   barbecue up --with-server
   ```

   The last lines show where web runs and which hosts registered. This run used its own
   project, ports and subnet (`--project docs --port-base 30000 --subnet 172.31.13.0/24`):

   ```text
   Stack barbecue-docs is up.
   Trento web:  http://localhost:30000  (user admin, password in <checkout>/.barbecue/docs/admin-password)
   Controller:  http://127.0.0.1:30900
     node01     172.31.13.11    a4514521-1676-55fc-85d0-27aaf69c3b91  registered
     node02     172.31.13.12    48551a7b-a68b-5e96-a07d-ad3ef3255351  registered
   ```

3. Open the web address that `up` printed and log in as `admin`. With the defaults that is
   `http://localhost:24000`, and the password is in `.barbecue/default/admin-password` of your
   checkout. The run above used the project `docs` and port 30000, so it printed
   `http://localhost:30000` and the password file `.barbecue/docs/admin-password`.

4. Make the HANA secondary take over, then look at the hosts:

   ```text
   barbecue act failover
   barbecue status
   ```

5. Run the specs of the first increment:

   ```text
   barbecue test specs/increment-a
   ```

6. Stop the stack and remove its data:

   ```text
   barbecue down --volumes
   ```

The [user quick start](docs/user/quick-start.md) explains each step and its output.

## The legacy images `hana_node01` and `hana_node02`

The folders `hana_node01/` and `hana_node02/` hold the first version of barbecue: two images
with an agent built from the `main` branch, fixed command outputs and a SOAP mock
(`soappatrol`). The workflow `.github/workflows/docker-publish.yml` builds them and publishes
them to `ghcr.io`. They do not change with the model and support no operations. barbecue keeps
them as they are. Removing them is a decision for the maintainers.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
