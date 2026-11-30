<!--
SPDX-FileCopyrightText: SUSE LLC
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Terminal UI

`barbecue tui` shows a running stack on one terminal screen: the hosts, key values of the
model, the actions and the call log. It reads the controller every second. It works without
Trento: then the heartbeat column stays empty.

```text
barbecue tui
barbecue tui --project demo
```

## The screen

This screen comes from a stack of the project `docs`, right after the drift spec. So the salt is
the salt of that spec, and the corosync token is 30000. The row `Cluster DC` shows the DC, the designated coordinator that makes the cluster decisions:

```text
┌ barbecue ──────────────────────────────────────────────────────────────────────────────────────────────────┐
│scenario hana-scale-up  salt increment-b-corosync-token-drift  generation 11  controller http://127.0.0.1:30│
└────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
┌ Hosts ──────────────────────────────────────────┐┌ Key state ────────────────────┐┌ Actions ───────────────┐
│HOST     IP              AGENT    CALL  HEARTBEAT││Cluster DC      node01         ││> failover              │
│node01   172.31.13.11    31e049ae 6s    passing  ││Maintenance     false          ││  sr-broken             │
│node02   172.31.13.12    4d4fb3cc 6s    passing  ││HANA primary    node01         ││  corosync-token-drift  │
│                                                 ││HANA secondary  node02         ││  hana-stop-node01      │
│                                                 ││SR status       SOK            ││  cluster-stop-node02   │
│                                                 ││Corosync token  30000          ││  hana-stop-node02      │
│                                                 ││Saptune node01  HANA           ││                        │
│                                                 ││Saptune node02  HANA           ││                        │
│                                                 ││Unmatched calls  0             ││                        │
└─────────────────────────────────────────────────┘└───────────────────────────────┘└────────────────────────┘
┌ Calls ─────────────────────────────────────────────────────────────────────────────────────────────────────┐
│  869 22:36:57 node01   exec dmidecode -s system-manufacturer  -> dmidecode-string                          │
│  870 22:36:58 node02   exec dmidecode -s system-manufacturer  -> dmidecode-string                          │
│  871 22:36:58 node01   exec dmidecode -s bios-vendor  -> dmidecode-string                                  │
│  872 22:36:58 node02   exec dmidecode -s bios-vendor  -> dmidecode-string                                  │
│  873 22:36:58 node01   exec dmidecode  -> dmidecode-all                                                    │
│  874 22:36:58 node02   exec dmidecode  -> dmidecode-all                                                    │
│  875 22:36:58 node01   exec systemd-detect-virt  -> systemd-detect-virt                                    │
│  876 22:36:58 node02   exec systemd-detect-virt  -> systemd-detect-virt                                    │
└────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
↑/↓ select  Enter apply  r reset  u unmatched  ? help  q quit
```

The screen was 110 columns wide, so the first line is cut. Some empty rows are left out. The panels are:

| Panel | What it shows |
|---|---|
| barbecue | The scenario, the salt and the generation. Then the controller URL and the Trento URL. |
| Hosts | Each host with its IP and the start of its agent ID. Then the age of its last call and its heartbeat in web. |
| Key state | The rows of `tui.yaml`, and the number of unmatched calls. |
| Actions | The actions of `actions.yaml`, in file order. |
| Calls | The newest calls of the call log. |

The TUI asks Trento for the heartbeats on every fifth refresh, because the web API is slower
than the controller. A failed refresh shows an error line and keeps the last good data.

## Keys

| Key | What it does |
|---|---|
| ↑ and ↓ | Select an action. |
| Enter | Apply the selected action. |
| `r` | Reset the scenario to its start. Press `y` to confirm. The hosts keep their identities. |
| `u` | Show only the calls that no rule answered, or all calls again. |
| `?` | Show the help. |
| `q` or Ctrl-C | Quit. |

After Enter on `failover`, the key state panel showed the new roles. This capture ran against a
controller without Docker, so the heartbeat column is empty:

```text
│HOST     IP              AGENT    CALL  HEARTBEAT││Cluster DC      node02         ││> failover              │
│node01   172.31.13.11    a4514521 1m    -        ││Maintenance     false          ││  sr-broken             │
│node02   172.31.13.12    48551a7b -     -        ││HANA primary    node02         ││  corosync-token-drift  │
│                                                 ││HANA secondary  node01         ││  hana-stop-node01      │
```

## The key state panel: `tui.yaml`

`tui.yaml` in the scenario folder lists the rows of the key state panel. Each row has a label
and a path into the model. The path uses the syntax of the patches, see
[Scenarios and actions](scenarios.md#address-a-value-with-a-path).

`scenarios/hana-scale-up/tui.yaml`:

```yaml
- { label: "Cluster DC", path: "clusters[name=hana_cluster].crm_mon.summary.current_dc.@name" }
- { label: "Maintenance", path: "clusters[name=hana_cluster].crm_mon.summary.cluster_options.@maintenance-mode" }
- { label: "HANA primary", path: "hosts[name=node01].sap.hana.sr.primary.host" }
- { label: "HANA secondary", path: "hosts[name=node01].sap.hana.sr.secondary.host" }
- { label: "SR status", path: "hosts[name=node01].sap.hana.sr.status" }
- { label: "Corosync token", path: "clusters[name=hana_cluster].corosync.token" }
- { label: "Saptune node01", path: "hosts[name=node01].saptune.solution" }
- { label: "Saptune node02", path: "hosts[name=node02].saptune.solution" }
```

The row "Unmatched calls" is always there. It comes from the call log. `barbecue import`
writes a `tui.yaml` for each imported scenario. `--summary <file>` uses another file.
