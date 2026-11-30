<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Work on barbecue

These pages are for people who change barbecue itself: the controller, fakehost, the model,
the rules, the importer or CI. If you only run fake agents, read [docs/user/](../user/README.md).

- [Architecture](architecture.md): the controller, fakehost, the stack, the call log and the
  collector, with the HTTP API of the controller.
- [The model and the rules](model.md): the model, the path grammar, XML trees, rules,
  templates, effects, deferred effects and baselines.
- [Extend barbecue](extending.md): add a command rule, a file, a SOAP operation, an effect or a
  library action, and answer a new gatherer.
- [CI](ci.md): the test workflows, the matrix, the exit policy, the release workflow and the
  artifacts.
- [Testing barbecue](testing.md): the conventions for tests and live runs, and the traps of the
  development setup.

The design and its history:

- [Design: fake Trento agents](../design/fake-agents.md): the approach and the decisions.
- [Design addendum: full coverage](../design/fake-agents-full-coverage.md): the model that
  mirrors the agent inputs, the import, the checks and the operations.
- [Design: web e2e tests on barbecue](../design/web-e2e-on-barbecue.md): the commands that web's
  Cypress suite uses, and the order of the work.
- [Check coverage](../checks-coverage.md): how barbecue answers each check of `trento-checks`
  1.4.0.
- `docs/evidence/`: the records of the live runs, with real output.

## The code

| Crate | What it holds |
|---|---|
| `crates/barbecue-core` | The model, the paths and patches, the rules and the rendering. Also the deferred effects, the identities and the API types. No I/O. |
| `crates/barbecue` | The `barbecue` binary: the controller, the command line, the stack (compose), the spec runner, the TUI, the importer, the round-trip and the coverage. |
| `crates/fakehost` | The `fakehost` binary that runs in each fake host: every shim, the SAPControl sockets, the file sync, systemd on D-Bus, the metadata endpoint and the agent supervisor. |

| Folder | What it holds |
|---|---|
| `templates/` | The shared rules and templates. Also the baselines and the action library. |
| `scenarios/` | The scenarios and the coverage allowlist. |
| `specs/` | The specs. |
| `images/` | The Dockerfiles of the fake-host image and the controller image. |
| `scripts/` | The photofinish import script and the CI helper scripts. |
