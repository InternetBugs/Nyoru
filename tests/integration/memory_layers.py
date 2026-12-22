"""Run layered memory checks with the e2e fixture and debug binaries.

Use the fixture venv with python -I tests/integration/memory_layers.py.
Notes live on four layers (host, global, group, service): each host sees
global notes, the notes of its own group and its own host notes, plus
service notes only when the service is named. A legacy database without
the layer column is migrated in place, keeping old rows as host-layer
notes. No user data is printed.
"""

import asyncio
from contextlib import AsyncExitStack
from copy import copy
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check

EXTRA_WRITES = {"set_host_group", "set_host_tags"}

LEGACY_TEXT = "legacy host note from before layers existed"


async def rpc(send, op, **args):
    if op in EXTRA_WRITES and "request_id" not in args:
        args["request_id"] = str(uuid4())
    return await e2e.rpc(send, op, **args)


async def agent(run, host, name, mode):
    grant = await rpc(run.owner, "grant", id=name, label=name, mode=mode,
                      host_ids=[host], ttl_seconds=3600)
    client = copy(run)
    client.muse_token = grant["token"]

    async def send(body):
        client.port = run.port
        return await client.muse(body)

    return send


async def add_host(run, fixture, name):
    await rpc(run.owner, "probe", host=e2e.LOOPBACK, port=fixture["port"])
    return await rpc(run.owner, "add_host", name=name, host=e2e.LOOPBACK,
                     port=fixture["port"], username=fixture["username"],
                     fingerprint=fixture["host_fingerprint"],
                     auth={"kind": "key", "pem": fixture["client_private_key"]})


def seed_legacy(home):
    """Pre-create the pre-layer schema so startup must migrate it in place."""
    profile = json.dumps({
        "id": "legacy-host", "name": "Legacy", "host": e2e.LOOPBACK, "port": 22,
        "username": "root", "fingerprint": "SHA256:" + "a" * 50,
        "tags": "", "protected": False,
    })
    db = sqlite3.connect(home / "workspace.sqlite3")
    try:
        db.execute("CREATE TABLE hosts(id TEXT PRIMARY KEY, profile TEXT NOT NULL, sealed BLOB)")
        db.execute("CREATE TABLE notes(id TEXT PRIMARY KEY, host_id TEXT NOT NULL "
                   "REFERENCES hosts(id) ON DELETE CASCADE, body TEXT NOT NULL, "
                   "author TEXT NOT NULL, confirmed INTEGER NOT NULL, created INTEGER NOT NULL)")
        db.execute("CREATE TABLE provenance(note_id TEXT PRIMARY KEY REFERENCES notes(id) "
                   "ON DELETE CASCADE, session_id TEXT, reviewer TEXT, reviewed_at INTEGER)")
        db.execute("INSERT INTO hosts VALUES('legacy-host', ?, NULL)", (profile,))
        db.execute("INSERT INTO notes VALUES('legacy-note','legacy-host',?, 'owner', 1, 1700000000)",
                   (LEGACY_TEXT,))
        db.commit()
    finally:
        db.close()


def texts(items):
    return {item["text"] for item in items}


def by_text(items, text):
    return next(item for item in items if item["text"] == text)


async def legacy_migration(run):
    data = await rpc(run.owner, "memory", host_id="legacy-host")
    check(len(data) == 1 and data[0]["text"] == LEGACY_TEXT,
          "legacy note missing after migration")
    check(data[0]["layer"] == "host", "legacy note did not default to the host layer")
    check(data[0]["scope"] is None, "legacy note should have no scope")
    check(data[0]["confirmed"] is True, "legacy note lost its approval")
    print("PASS  a pre-layer database migrated with old rows kept as host-layer notes")


async def layered_visibility(run, fixture):
    alpha = await add_host(run, fixture, "alpha")
    beta = await add_host(run, fixture, "beta")
    alpha, beta = alpha["id"], beta["id"]
    await rpc(run.owner, "set_host_group", host_id=alpha, group="alpha")
    await rpc(run.owner, "set_host_group", host_id=beta, group="beta")
    await rpc(run.owner, "remember", host_id=alpha, text="global note", layer="global")
    await rpc(run.owner, "remember", host_id=alpha, text="alpha group note",
              layer="group", group="alpha")
    await rpc(run.owner, "remember", host_id=beta, text="beta group note",
              layer="group", group="beta")
    await rpc(run.owner, "remember", host_id=alpha, text="alpha host note")
    await rpc(run.owner, "remember", host_id=beta, text="beta host note",
              layer="host", group=None)
    await rpc(run.owner, "remember", host_id=alpha, text="blog service note",
              layer="service", service="blog")

    alpha_items = await rpc(run.owner, "memory", host_id=alpha)
    check(texts(alpha_items) == {"global note", "alpha group note", "alpha host note"},
          f"alpha saw unexpected notes {sorted(texts(alpha_items))}")
    beta_items = await rpc(run.owner, "memory", host_id=beta)
    check(texts(beta_items) == {"global note", "beta group note", "beta host note"},
          f"beta saw unexpected notes {sorted(texts(beta_items))}")
    for text, layer, scope in (("global note", "global", None),
                               ("alpha group note", "group", "alpha"),
                               ("alpha host note", "host", None)):
        item = by_text(alpha_items, text)
        check(item["layer"] == layer and item["scope"] == scope,
              f"{text} lost its layer or scope marker")
    print("PASS  each host sees global, its group and its own notes across layers")

    filtered = await rpc(run.owner, "memory", host_id=alpha, service="blog")
    check("blog service note" in texts(filtered), "named service did not surface its notes")
    check(by_text(filtered, "blog service note")["scope"] == "blog",
          "service note lost its scope marker")
    filtered = await rpc(run.owner, "memory", host_id=beta, service="blog")
    check("blog service note" in texts(filtered),
          "service notes did not follow the named service to another host")
    print("PASS  service-layer notes surface only when their service is named")

    # Moving beta into alpha's group shares the group layer; clearing hides it again.
    await rpc(run.owner, "set_host_group", host_id=beta, group="alpha")
    moved = await rpc(run.owner, "memory", host_id=beta)
    check("alpha group note" in texts(moved), "group note did not follow the new group")
    check("beta group note" not in texts(moved), "stale group note stayed visible")
    await rpc(run.owner, "set_host_group", host_id=beta, group=None)
    cleared = await rpc(run.owner, "memory", host_id=beta)
    check("alpha group note" not in texts(cleared), "cleared group note stayed visible")
    print("PASS  set_host_group moves a host between groups and clears its group")


async def approval_and_replay(run, fixture, host):
    writer = await agent(run, host, "mem-writer", "operate")
    reader = await agent(run, host, "mem-reader", "observe")
    note = await rpc(writer, "remember", host_id=host, text="writer group note",
                     layer="group", group="alpha")
    check(note["confirmed"] is False and note["layer"] == "group",
          "agent note should start unapproved on its layer")
    own = await rpc(writer, "memory", host_id=host)
    check("writer group note" in texts(own), "writer cannot see its own pending note")
    pending = await rpc(reader, "memory", host_id=host)
    check("writer group note" not in texts(pending),
          "unapproved note leaked to another agent")
    await rpc(run.owner, "approve_memory", id=note["id"])
    approved = await rpc(reader, "memory", host_id=host)
    item = by_text(approved, "writer group note")
    check(item["confirmed"] is True and item["layer"] == "group" and item["scope"] == "alpha",
          "approved note missing or mislabelled for the reader")
    print("PASS  agent notes stay hidden until the owner approves them")

    receipt = str(uuid4())
    first = await rpc(run.owner, "remember", host_id=host,
                      text="replayed global note", layer="global", request_id=receipt)
    second = await rpc(run.owner, "remember", host_id=host,
                       text="replayed global note", layer="global", request_id=receipt)
    check(first == second, "replayed receipt returned different data")
    view = await rpc(run.owner, "memory", host_id=host)
    check(sum(1 for item in view if item["text"] == "replayed global note") == 1,
          "replayed receipt wrote the note twice")
    print("PASS  replaying a remember receipt is idempotent")


async def tagging(run, host):
    writer = await agent(run, host, "tag-writer", "operate")
    reader = await agent(run, host, "tag-reader", "observe")
    saved = await rpc(writer, "set_host_tags", host_id=host, tags=" prod, web ，prod ")
    check(saved == {"id": host, "tags": "prod,web"}, "agent tags were not normalized")
    await rpc(reader, "set_host_tags", host_id=host, tags="x", denied=("FORBIDDEN",))
    await rpc(reader, "set_host_group", host_id=host, group="beta", denied=("FORBIDDEN",))
    await rpc(writer, "set_host_tags", host_id="missing-host", tags="x", denied=("FORBIDDEN",))
    await rpc(writer, "set_host_group", host_id=host, group="ops")
    listed = next(item for item in await rpc(reader, "hosts") if item["id"] == host)
    check(listed.get("tags") == "prod,web" and listed.get("group") == "ops",
          "host listing did not expose tags and group")
    cleared = await rpc(writer, "set_host_tags", host_id=host, tags="")
    check(cleared == {"id": host, "tags": ""}, "agent could not clear tags")
    await rpc(writer, "set_host_group", host_id=host)
    listed = next(item for item in await rpc(reader, "hosts") if item["id"] == host)
    check(listed.get("group") is None, "omitting group did not clear it")
    await rpc(writer, "set_host_group", host_id=host, group="alpha")
    print("PASS  agents with host write access set and clear tags and groups")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-mem-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            seed_legacy(run.home)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            await legacy_migration(run)
            await layered_visibility(run, fixture)
            alpha = await rpc(run.owner, "hosts")
            host = next(item["id"] for item in alpha if item["name"] == "alpha")
            await tagging(run, host)
            await approval_and_replay(run, fixture, host)
    print("PASS  Temporary runtimes removed")
    return 0


def main():
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    try:
        return asyncio.run(run_test(parser.parse_args()))
    except e2e.Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print(f"FAIL  Timeout, no write was retried", file=sys.stderr)
    except KeyboardInterrupt:
        print(f"STOP  Interrupted", file=sys.stderr)
    except Exception:
        import traceback
        traceback.print_exc()
        print(f"FAIL  unexpected error during isolated memory layer test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
