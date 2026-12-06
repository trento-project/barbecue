<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Testing barbecue

This page gives the conventions for changes to barbecue, and the traps of the development
setup. Problems of users are in [Troubleshooting](../user/troubleshooting.md).

## Before each commit

Run the three checks of `rust.yml`. All three must pass:

```text
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

`--locked` makes cargo fail when `Cargo.lock` is out of date, instead of changing it. CI uses it,
so a local run that passes without it can still fail there.

- Write the failing test first. Watch it fail for the right reason, then write the code.
- When you change a test that still passes, prove that it can fail: break the code on purpose,
  watch the test fail, then restore the code.
- Sign off each commit (`git commit -s`). Write the subject in the imperative, in plain English.
- Every new file starts with the SPDX header that the other files of its kind use.

### License headers

The license check (`.licenserc.yaml`) runs in the workflow `docker-publish.yml`. It reads `.j2`
files with the Twig comment style. A new template starts with one comment block:

```jinja
{#-
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-#}
```

Use `{#` and `#}` without the dashes only where the dashes change the rendered output. The
golden tests show it. A Markdown file starts with the same two lines in an HTML comment.

### Images

Base images come from `registry.suse.com/bci/` only, build stages included.

## Work without Docker

Most work on rules and templates needs no stack:

- `barbecue render` prints any answer of any host, with actions applied. It loads the scenario
  like the controller does.
- `barbecue controller` runs the controller on your machine. The `fakehost` binary works as a
  shim on your machine too: link it under the name of a command and set `BARBECUE_CONTROLLER`
  and `BARBECUE_HOST`.

```text
$ BARBECUE_CONTROLLER=http://127.0.0.1:30900 BARBECUE_HOST=node01 ./crmadmin -qD
node01
$ BARBECUE_CONTROLLER=http://127.0.0.1:30999 BARBECUE_HOST=node01 ./crm_mon -1
barbecue: controller unreachable at http://127.0.0.1:30999 (no connection within 5s: error sending request for url (http://127.0.0.1:30999/v1/hosts/node01/exec): client error (Connect): tcp connect error: Connection refused (os error 61))
fakehost: shim crm_mon -1 failed after 5.01s: barbecue: controller unreachable at http://127.0.0.1:30999 (no connection within 5s: error sending request for url (http://127.0.0.1:30999/v1/hosts/node01/exec): client error (Connect): tcp connect error: Connection refused (os error 61))
```

The second shim exited with code 1 after 5 seconds, because no controller listened on that
port. It printed the message twice: once as the answer of the command, and once as the log line
of a failed call (outside a container, on stderr). The offline tests in `crates/barbecue-core/tests/` and `crates/barbecue/tests/` use the
same code as the controller, so they never disagree with it.

## One cargo target for each worktree

Give each git worktree its own target folder:

```text
export CARGO_TARGET_DIR=/path/to/targets/<worktree> CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
```

Cargo names the artifacts of workspace crates by their path relative to the workspace root. Two
worktrees with the same layout get the same artifact names. With a shared target folder, a test
run of one worktree can link the code of the other. The symptoms are compile errors that point
at files of the other worktree, or a binary that lacks your changes.

`CARGO_INCREMENTAL=0` and `CARGO_PROFILE_DEV_DEBUG=0` keep the target folder small.

## Live runs

A live run starts a stack and checks behavior through web and wanda. It is the final proof, and
it is slow, above all under emulation. These rules keep it short:

- Run each live check once. If a check failed or flaked, repeat that check only.
- Rebuild the images only after a change of the code that goes into an image: `crates/` for the
  binaries, `images/` for the Dockerfiles. Templates, rules and scenarios load at run time.
- Between scenarios, reuse the running stack: a spec resets the controller to its scenario.
  `barbecue up` without `--build` reuses the images.
- Run one stack at a time, and bring it down before you start the next one.
- Give each stack its own project, port base and subnet, so it never touches another stack:

  ```text
  barbecue up --project docs --port-base 30000 --subnet 172.31.13.0/24 --with-server
  ```

- Everything that you do not run live gets an offline test, and goes on the list of what CI must
  run.
- At the end, remove your containers, networks, volumes and test images:

  ```text
  barbecue down --project docs --volumes
  docker image rm barbecue/fakehost:rpm-3.2.0-docs barbecue/controller:local-docs
  ```

- Before a large build, look at the free disk space with `df -h`. A full disk breaks Docker
  Desktop until it restarts (see [Troubleshooting](../user/troubleshooting.md)).

Record each live run with its real output in `docs/evidence/`, without secrets.

## Traps

**A scenario rule shadows a library rule.** A scenario rule goes before every library rule, so a
broad one takes calls from the library. The call log names the rule that answered. See
[Extend barbecue](extending.md#traps).

**File templates must not read counters.** A counter does not change the generation. The
controller renders the files of a host once for each generation, so the file stays old.

**Secrets stay in `.barbecue/`.** The generated passwords and tokens live in
`.barbecue/<project>/` with mode 0600. Let the CLI read them. `barbecue trento get <path>` asks
web with the admin password of the stack and never prints it.

**The agent log holds the AMQP URL.** fakehost masks the password in the container log. Still,
never paste a log line with a URL into an issue or a document.

**The call log holds command lines.** A secret in the arguments of a command lands in the call
log. CI uploads the call log of a failed job.
