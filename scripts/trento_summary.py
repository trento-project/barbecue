#!/usr/bin/env python3
# SPDX-FileCopyrightText: SUSE LLC
# SPDX-License-Identifier: GPL-3.0-or-later
"""Print what Trento stores for a barbecue stack: hosts, clusters and databases.

It logs in with a password file (POST /api/session), calls GET /api/v1/hosts,
GET /api/v2/clusters and GET /api/v1/databases, and prints selected fields. It never
prints the password or the access token. Only the Python standard library is needed.

    python3 scripts/trento_summary.py                 # summary
    python3 scripts/trento_summary.py --mode primary  # HANA status per cluster node
    python3 scripts/trento_summary.py --mode raw      # the three responses as JSON
"""
import argparse
import json
import urllib.request


def call(base, method, path, body=None, token=None):
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(base + path, data=data, method=method)
    request.add_header("Content-Type", "application/json")
    if token:
        request.add_header("Authorization", "Bearer " + token)
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.loads(response.read())


def summary(hosts, clusters, databases):
    print("== GET /api/v1/hosts")
    for h in hosts:
        print(
            f"  {h['hostname']:<8} id={h['id']} heartbeat={h.get('heartbeat')} health={h.get('health')} "
            f"agent={h.get('agent_version')} ips={h.get('ip_addresses')} provider={h.get('provider')} "
            f"cluster_id={h.get('cluster_id')} saptune={'yes' if h.get('saptune_status') else 'no'} "
            f"subscriptions={len(h.get('sles_subscriptions') or [])}"
        )
    print("== GET /api/v2/clusters")
    for c in clusters:
        d = c.get("details") or {}
        print(
            f"  {c.get('name')} id={c['id']} type={c.get('type')} sid={c.get('sid')} health={c.get('health')} "
            f"hosts={c.get('hosts_number')} resources={c.get('resources_number')} "
            f"sr_health={d.get('sr_health_state')} sr_mode={d.get('system_replication_mode')} "
            f"op_mode={d.get('system_replication_operation_mode')} sync={d.get('secondary_sync_state')} "
            f"fencing={d.get('fencing_type')} maintenance={d.get('maintenance_mode')}"
        )
        for n in d.get("nodes") or []:
            print(
                f"    node {n.get('name')} site={n.get('site')} hana_status={n.get('hana_status')} "
                f"resources={len(n.get('resources') or [])}"
            )
    print("== GET /api/v1/databases")
    for db in databases:
        print(f"  {db.get('sid')} id={db['id']} health={db.get('health')}")
        for i in db.get("database_instances") or []:
            print(
                f"    instance {i.get('instance_number')} host={i.get('instance_hostname')} "
                f"system_replication={i.get('system_replication')} "
                f"tier={i.get('system_replication_tier')} sr_status={i.get('system_replication_status')} "
                f"health={i.get('health')} features={i.get('features')}"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--url", default="http://127.0.0.1:24000", help="the Trento web URL")
    parser.add_argument("--user", default="admin")
    parser.add_argument(
        "--password-file",
        default=".barbecue/default/admin-password",
        help="a file that holds the password of --user",
    )
    parser.add_argument("--mode", choices=["summary", "primary", "raw"], default="summary")
    args = parser.parse_args()

    base = args.url.rstrip("/")
    with open(args.password_file, encoding="utf-8") as f:
        password = f.read().strip()
    session = call(base, "POST", "/api/session", {"username": args.user, "password": password})
    token = session["access_token"]
    hosts = call(base, "GET", "/api/v1/hosts", token=token)
    clusters = call(base, "GET", "/api/v2/clusters", token=token)
    databases = call(base, "GET", "/api/v1/databases", token=token)

    if args.mode == "raw":
        print(json.dumps({"hosts": hosts, "clusters": clusters, "databases": databases}, indent=2))
    elif args.mode == "primary":
        for c in clusters:
            nodes = (c.get("details") or {}).get("nodes") or []
            print(" ".join(f"{n.get('name')}={n.get('hana_status')}" for n in nodes))
    else:
        summary(hosts, clusters, databases)


if __name__ == "__main__":
    main()
