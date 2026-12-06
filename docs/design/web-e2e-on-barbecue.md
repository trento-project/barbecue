<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Web e2e tests on barbecue (design)

Status: draft for review. Date: 2026-11-29.

## Intent

Web's Cypress e2e suite loads its data with photofinish. Today a new test state is expensive. Somebody needs a real SAP system in that state and runs commands on it. Then they take the discovery payload that the agent sends and turn it into a JSON file for photofinish. Recording from real SAP systems (an eBPF tap) comes later and is not part of this design.

Barbecue removes that cost. A test state becomes a change to the inputs of a fake host, and the real trento-agent 3.2.0 produces the payload. Nelson's requirement: writing and fixing tests on barbecue must be easier than today, not only equal.

Nelson's decision: photofinish leaves the e2e tests completely. It stays for the demo and PR environments until the team decides otherwise, and support keeps loading customer scenario dumps with it.

## Goals

- Every web job that runs Cypress uses barbecue's fake agents, in one cut-over PR: `test-e2e`, `e2e-flaky-tests-detection`, `test-regression` and `test-integration`. No e2e job installs photofinish after the PR.
- A test describes its state with named actions in Trento's terms, with parameters, for example `cy.fleet.act('saptune-not-compliant', { host: 'vmhdbprd01' })`.
- Every spec starts from a clean fleet with `cy.fleet.reset(<base>)`. No restore entries, no double preload, no state that leaks from one spec into the next.
- Every fleet command returns only when web shows the change. Tests do not sleep and do not depend on Cypress retries to cover data that has not arrived.
- Heartbeats are real. `cy.fleet.stopAgent(host)` and `cy.fleet.startAgent(host)` stop and start the agent of a fake host.
- IDs are consistent by construction. The PR updates the fixtures once, as `ids.yaml` lists.

## Non-goals

- The demo environment and the PR environments. They stay on photofinish for now.
- Removing photofinish, `.photofinish.toml` or the payload files from web. The demo job still loads them.
- Running Cypress in barbecue's own CI. Barbecue's pipeline tests barbecue only.
- Recording real SAP systems.

## Anti-goals

- Barbecue model paths scattered over spec files. Model paths live in one catalog file.
- A generated catalog in web. The 82 generated entries of barbecue (about 11,000 lines for the 27-host fleet) never enter web.
- One CI job that mixes photofinish and barbecue. Fake agents keep photofinish's host IDs, so both write to the same hosts.
- Fixed sleeps in tests or in fleet commands.

## Constraints

- Web's CI runs web from source (`mix phx.server` on `localhost:4000`). It starts Postgres, RabbitMQ (host port 5673, user `trento`) and wanda (`trento-wanda:demo`) with `docker compose --profile wanda`. Cypress logs in as `admin` / `adminpassword`. `test-e2e` runs 8 containers. Each one has its own web and its own database.
- Barbecue connects to that web in external mode (`barbecue up --server-url …`, merged in d14d2cb). Barbecue maps `localhost` to the Docker host for the fake agents.
- Web's CI installs a released barbecue CLI and pulls released images (task P1). It does not build Rust. Web pins the barbecue version.
- The images run trento-agent 3.2.0. Discovery runs every 10 s, subscriptions every 20 s.
- Cypress `exec` has a 60 s timeout. `defaultCommandTimeout` is 10 s.
- Two photofinish entries cannot be reproduced by a real agent: `cluster-sbd-unhealthy` (a device outside `SBD_DEVICE`) and `sap-systems-overview-DAA`. Real agents reproduce the other 80 entries today. Barbecue's generated catalog has one action for each, and a spec per entry compares the agent's payloads with photofinish's.
- Each of the 8 `test-e2e` containers is its own runner. It runs one web and one fleet. barbecue's own CI already runs the 27-host fleet on the same runner type.
- A fleet entry with its wait took 22.6 s in the C3 live check. With 2 or 3 specs per container, a reset per spec adds about one minute per container.

## Approaches

- **A. Same flow, generated files.** `loadScenario(<entry>)` stays. The entries become generated YAML. It is the smallest change, but authoring stays awkward, and restore entries and shared state stay.
- **B. State inside the test, by model path.** `cy.fleet.set(<path>, <value>)` in specs. It gives clean specs and real waits, but every spec depends on barbecue's model paths.
- **C. Named actions with parameters, plus reset per spec and built-in waits.** Web keeps a small hand-written catalog. Specs call actions by name.

Nelson picked **C**, in **one PR**:

- The generated catalog never has to be added and then removed.
- One job cannot run half photofinish and half barbecue.
- The PR stays reviewable with one commit per spec area.

## Design

### In web

- `test/e2e/barbecue/scenarios/<base>/scenario.yaml`: the fleets that specs reset to. They are generated once with `barbecue import --photofinish` from web's own payloads. They are the 27-host fleet and the bases that tests add on top of it: `hana-scale-up-cost-opt`, `hana-scale-up-angi`, `multi-tenant`, `sap-system-java`, and any other that a spec needs. After the import, people edit these files by hand.
- `test/e2e/barbecue/actions.yaml`: the hand-written catalog. It uses barbecue's library action format (`params`, Jinja templating, `set`/`unset`/`append` patches). There is one action per intent, not per photofinish entry. For example, one `saptune` action with a `state` parameter replaces the ten `host-<name>-saptune-<state>` entries. The expected size is a few dozen actions.
- Cypress commands in `test/e2e/cypress/support/`: `cy.fleet.reset(base)`, `cy.fleet.act(name, params)`, `cy.fleet.stopAgent(host)`, `cy.fleet.startAgent(host)`, and an escape hatch `cy.fleet.set(path, value)` for one-off states. Each command calls the barbecue CLI. On failure, it shows the CLI's message.
- The specs: `before(() => cy.fleet.reset(...))` replaces `preloadTestData`. Actions replace `loadScenario`. Reset replaces the restore entries. The fleet commands replace the heartbeat tasks in `plugins/index.js`. `waitForHeartbeatsExpired` becomes a wait on a stopped agent.
- The fixtures: cluster, database and SAP system IDs change as `ids.yaml` lists. Host IDs stay. `agentVersion` becomes `3.2.0`. The PR imports the bases from web's payloads, which also writes their `ids.yaml`. The PR uses those files once. After the PR, the IDs follow from the model, and `barbecue ids` prints them.
- `alerting.cy.js` (run by `test-integration` with `ALERTING_TESTS`) moves to the fleet commands like every other spec. `base_po.loadScenario` and the photofinish expose value are removed.
- The two entries that a real agent cannot reproduce get new states. The SBD test uses an SBD device whose `sbd dump` fails, and a real agent reports that device as unhealthy. The DAA test uses a modelled diagnostics agent instance. If a state stays out of reach, the test moves to the closest state that a real agent can produce. The PR description lists it. (My call.)
- CI (`test-e2e`, `e2e-flaky-tests-detection`): install the pinned barbecue release. Then run `barbecue up` in external mode against `http://localhost:4000` and the compose RabbitMQ, with the released images and web's scenario folder. Each of the 8 containers starts its own fleet. The photofinish steps leave these two jobs only.

### In barbecue

The commands above need these barbecue features. The C3 lane listed the gaps.

1. Scenario and template folders outside the barbecue checkout. Today `--templates` and `.barbecue/` default to the current directory, and a fleet reset needs every base in the folder that `up` mounted.
2. A fleet built from several bases at load time. The hosts of the extra bases start paused and join when an action adds them. This replaces the 1.7 MB generated `demo` union.
3. `barbecue act <name> --param k=v` against a catalog file of the caller, with the same wait as `photofinish --wait`.
4. `barbecue reset <base>` with that wait. A reset patches the model back to the base. It does not restart containers.
5. `barbecue ids <scenario>`: prints the web IDs (clusters, databases, SAP systems) that a scenario produces. Test authors use it when they edit identity values of a base. (My call.)
6. A released CLI and images (task P1, in progress).

`barbecue agent stop|start` exists already (merged in 06be2c2).

#### The CLI contract (my call)

- Every fleet command takes `--project`, and `act` takes `--catalog <file>`. `up` takes the scenario folder.
- Exit codes: 0 when web shows the change. 1 when the command refuses before any change, for example an unknown action or a bad parameter. 2 for an infrastructure error or a timeout.
- `reset`, `act` with the same parameters, `agent stop` and `agent start` are idempotent.
- Every wait has a bound. The default is 50 s, and `--wait=<t>` changes it. On a timeout, the message names the hosts and the data that web does not show. The Cypress commands give `cy.exec` a timeout above that bound.

#### Order (my call)

1. Barbecue builds features 1 to 5, then the controller publishes a release candidate tag (`v0.1.0-rc.N`) after Nelson's go.
2. The web PR pins that release candidate. Its CI is the acceptance test.
3. Barbecue tags a release when the web PR is ready to merge, and the PR pins it.

### Assertions

My call: the PR changes the setup code of specs freely, because that is the point of the change. An assertion changes only for a reason that `ids.yaml` or a known difference gives. The known differences are `agent_version`, container IP addresses, and the two entries that a real agent cannot reproduce. The PR description lists every changed assertion with its reason.

### After the web PR works

Barbecue deletes its generated catalog: `scenarios/photofinish/photofinish.yaml`, the entry actions, `specs/photofinish/` and the `demo` union. It keeps the landscapes for the coverage gate, the frozen importer fixtures, and a small entry catalog as a test fixture.

### test-regression

- The job restores old Postgres dumps (`trento_dev` and `trento_eventstore_dev`). Then it runs specs that check two data migrations: `databases_overview.cy.js` and `sap_systems_overview.cy.js` (SAP system split), `host_details.cy.js` (process manager rename). These are the same spec files as in `test-e2e`.
- The dumps hold photofinish's cluster, database and SAP system IDs. Without a change, fake agents register the same objects under barbecue's IDs, next to the old ones.
- My call: the PR rewrites the IDs in both dumps with the `ids.yaml` mapping and commits the rewritten dumps. The rewrite replaces each old UUID string with its new UUID. After the restore, the fleet registers against the existing objects. The job then runs the same spec files as `test-e2e`.
- Fallback: if the rewritten dumps do not restore, or the migrations fail on them, rebuild each dump. Run the Trento release from before its migration, connect barbecue's fleet in external mode, and dump that database. Nobody checked yet that agent 3.2.0 works against that older web.

### Pinning and new test states

Web's scenarios and catalog live in web, so a new test state needs no barbecue release. A state needs a barbecue release only for a new agent input or a new agent version. A new agent input is a file, command or SOAP call that barbecue does not answer yet. The team bumps the pinned version by hand, as it does with `PHOTOFINISH_VERSION` today.

## Left to the builder

- Action names and parameters.
- How the Cypress commands call the CLI (`cy.exec` or a task).
- How to group the commits by spec area.
- The CI matrix details, for example whether the image pull is cached.
