<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Use barbecue

These pages are for people who run fake agents against a Trento installation. You do not need
to know the Rust code. The pages for people who change barbecue itself are in
[docs/dev/](../dev/README.md).

Start here:

1. [Quick start](quick-start.md): start a stack with a Trento Server, change it, test it, stop
   it.
2. [Connect to an existing Trento](connect-to-trento.md): run the fake hosts against a Trento
   that you installed yourself.

Then read what you need:

- [Scenarios and actions](scenarios.md): what a scenario holds, how to change it, and the
  imported photofinish scenarios.
- [Specs](specs.md): write Given/When/Then tests that assert on Trento.
- [Command line](cli.md): every subcommand, its flags and an example.
- [Terminal UI](tui.md): watch and drive a stack from one screen.
- [Web end-to-end tests on barbecue](web-e2e.md): drive a fleet from the Cypress tests of web
  with `reset`, `act`, `set` and `agent`, and load the scenario dump of a customer.
- [Checks](checks.md): find out which checks the fake hosts answer, and flip a check result.
- [Operations](operations.md): the 15 operations of Trento and what each one changes.
- [Troubleshooting](troubleshooting.md): problems that users meet, and their fixes.

Words that these pages use:

- A **stack** is a set of containers that `barbecue up` starts: the controller, one container
  for each fake host, and an optional Trento Server.
- A **scenario** is a folder that describes the hosts, clusters and SAP systems of a stack.
- A **fleet** is a scenario that builds its hosts from other scenarios with `include:`.
- The **model** is the data of a scenario while the stack runs. Every answer of a fake host
  comes from it.
- An **action** is a named change of the model, for example `failover`.
- A **spec** is a YAML test file with the parts `given`, `when` and `then`.
- The **controller** is the service that owns the model and answers the fake hosts.
