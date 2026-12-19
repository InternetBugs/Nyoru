"""B03 branch check: two authorized instances race to claim one handoff.

Use the fixture venv with python -I tests/integration/claim.py. Two
owner-class web identities claim the same offered task through genuinely
concurrent HTTP requests. Exactly one claim wins. No user data, service
logs or reply bodies are printed.
"""

import argparse
import asyncio
from contextlib import AsyncExitStack
from copy import copy
import os
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check
EXTRA_WRITES = {"web_login"}


async def rpc(send, op, *, deny=None, **args):
    if op in EXTRA_WRITES:
        args.setdefault("request_id", str(uuid4()))

    async def checked(body):
        result = await send(body)
        if result.get("ok") is False:
            check(set(result) <= {"ok", "code", "message"}, f"{op} denial returned extra data")
        return result

    return await e2e.rpc(checked, op, denied={deny} if deny else (), **args)


async def browser(run, name):
    """An independent owner-class identity: one web login, one viewer scope.

    The claim protocol only lets the exact recipient or an owner-class actor
    claim, so a handoff addressed to the owner is the one offer two distinct
    authorized identities can both race for.
    """
    login = await rpc(run.owner, "web_login")
    check(login["id"].startswith("web-") and login["token"], "invalid web login grant")
    client = copy(run)
    client.muse_token = login["token"]

    async def send(body):
        client.port = run.port  # The daemon binds a fresh ephemeral port on restart.
        return await client.muse(dict(body, viewer=name))

    actor = f"owner@{login['id']}.{name}"
    who = await rpc(send, "whoami")
    check(who["instance_id"] == actor and who["owner"] is True, "wrong web identity")
    return send, actor


async def offered_session(run, host_id):
    """Park a real SSH session at the second prompt, then offer it once."""
    opened = await rpc(run.muse, "open", host_id=host_id)
    sid, epoch = opened["session_id"], opened["epoch"]
    first = await e2e.observe(run.muse, sid, "PROMPT 1")
    identity = e2e.dialogue(first, 1)
    await rpc(run.muse, "input", session_id=sid, epoch=epoch, data="first\r")
    second = await e2e.observe(run.muse, sid, "PROMPT 2")
    e2e.dialogue(second, 2, identity)
    note = "Second prompt pending. Read the current screen before any input."
    offer = await rpc(run.muse, "handoff", session_id=sid, epoch=epoch, to="owner", note=note)
    e2e.metadata(offer, sid, epoch + 1, None)
    check(offer["seq"] == second["seq"] and offer["recipient"] == "owner"
          and offer["claimed_by"] is None and offer["note"] == note,
          "handoff changed the screen or lost the note")
    print("PASS  B03 session parked at the second prompt and offered once")
    return sid, offer["epoch"], second["seq"], identity, note


async def claim_race(run, sid, epoch, seq, note):
    """Two identities claim the same offer through concurrent HTTP requests."""
    one = await browser(run, "codex-one")
    two = await browser(run, "codex-two")
    for send, _actor in (one, two):
        inbox = await rpc(send, "tasks")
        check(len(inbox) == 1 and inbox[0]["session_id"] == sid and inbox[0]["note"] == note,
              "the offered task was not visible exactly once")

    async def attempt(pair):
        send, actor = pair
        # A separate thread and TCP connection per claim: both requests are
        # in flight before either response returns. No ordering is imposed.
        reply = await send(dict(op="claim", session_id=sid, epoch=epoch,
                                request_id=str(uuid4())))
        return pair, reply

    (pair_a, reply_a), (pair_b, reply_b) = await asyncio.gather(attempt(one), attempt(two))
    check(reply_a.get("code") != "RESULT_UNKNOWN" and reply_b.get("code") != "RESULT_UNKNOWN",
          "claim race returned an unknown result")
    entries = [(pair_a, reply_a), (pair_b, reply_b)]
    for _pair, reply in entries:
        check(set(reply) <= {"ok", "code", "message", "data"}, "claim reply carried extra fields")
    won = [(pair, reply) for pair, reply in entries if reply.get("ok") is True]
    lost = [(pair, reply) for pair, reply in entries if reply.get("ok") is not True]
    check(len(won) == 1 and len(lost) == 1, "concurrent claims did not elect exactly one winner")
    check(lost[0][1].get("code") == "ALREADY_CLAIMED", "losing claim not reported as taken")
    (win_send, win_actor), win_reply = won[0]
    data = win_reply["data"]
    check(data["claimed_by"] == win_actor and data["controller"] is None
          and data["can_write"] is False and data["recipient"] == "owner"
          and data["seq"] == seq, "winning claim recorded control or changed the screen")
    print("PASS  B03 concurrent claims elected one winner and one ALREADY_CLAIMED")
    return (win_send, win_actor), lost[0][0]


async def winner_read_only(winner, sid, epoch, seq):
    """The winner holds the claim but not the keyboard until it reads the screen."""
    send, actor = winner
    state = await rpc(send, "session", session_id=sid)
    check(state["claimed_by"] == actor and state["controller"] is None
          and state["can_write"] is False, "claim itself granted input rights")
    await rpc(send, "input", session_id=sid, epoch=epoch, data="second\r", deny="READ_ONLY")
    await rpc(send, "accept", session_id=sid, epoch=epoch, seq=seq, deny="SNAPSHOT_REQUIRED")
    print("PASS  B03 winner denied input and accept before reading the current screen")


async def loser_denied(loser, sid, epoch):
    """The losing identity cannot reach the keyboard through any claim route."""
    send, _actor = loser
    await rpc(send, "claim", session_id=sid, epoch=epoch, deny="ALREADY_CLAIMED")
    await rpc(send, "input", session_id=sid, epoch=epoch, data="second\r", deny="READ_ONLY")
    view = await rpc(send, "observe", session_id=sid)
    check(view["can_write"] is False, "loser could write after observing")
    await rpc(send, "accept", session_id=sid, epoch=epoch, seq=view["seq"], deny="NOT_CLAIMED")
    await rpc(send, "handoff", session_id=sid, epoch=epoch, to="owner", note="rerouted",
              deny="READ_ONLY")
    print("PASS  B03 loser denied claim, input, accept and re-offer after its own observation")


async def outsider_denied(codex, sid, epoch):
    """An authorized instance outside the offer sees nothing and claims nothing."""
    await rpc(codex, "claim", session_id=sid, epoch=epoch, deny="FORBIDDEN")
    await rpc(codex, "observe", session_id=sid, deny="FORBIDDEN")
    await rpc(codex, "input", session_id=sid, epoch=epoch, data="second\r", deny="FORBIDDEN")
    await rpc(codex, "accept", session_id=sid, epoch=epoch, seq=0, deny="FORBIDDEN")
    print("PASS  B03 non-recipient authorized instance could not see or claim the offer")


async def handoff_completes(winner, loser, sid, epoch, seq, identity):
    """Only the winner can finish the dialogue; the loser stays read-only."""
    send, actor = winner
    snapshot = await e2e.observe(send, sid, "PROMPT 2")
    e2e.metadata(snapshot, sid, epoch, None)
    e2e.dialogue(snapshot, 2, identity)
    check(snapshot["claimed_by"] == actor and snapshot["can_write"] is False
          and snapshot["seq"] == seq, "observing changed the claim or the screen")
    accepted = await rpc(send, "accept", session_id=sid, epoch=epoch, seq=snapshot["seq"])
    check(accepted["epoch"] == epoch + 1 and accepted["seq"] == snapshot["seq"],
          "accept changed the sequence unexpectedly")
    e2e.metadata(accepted, sid, epoch + 1, actor)
    check(accepted["claimed_by"] is None and accepted["can_write"] is True,
          "accept did not hand control to the winner")
    fresh = await rpc(loser[0], "session", session_id=sid)
    check(fresh["epoch"] == accepted["epoch"] and fresh["controller"] == actor
          and fresh["can_write"] is False, "loser kept access after the winner accepted")
    await rpc(loser[0], "input", session_id=sid, epoch=accepted["epoch"], data="second\r",
              deny="READ_ONLY")
    await rpc(send, "input", session_id=sid, epoch=accepted["epoch"], data="second\r")
    final = await e2e.observe(send, sid, "DONE ")
    e2e.dialogue(final, 3, identity)
    check(final["seq"] > snapshot["seq"], "second answer did not advance output")
    print("PASS  B03 winner observed, accepted and answered; the loser stayed read-only")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-claim-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, codex = await e2e.setup(run, fixture, options.auth)
            sid, epoch, seq, identity, note = await offered_session(run, host)
            winner, loser = await claim_race(run, sid, epoch, seq, note)
            await winner_read_only(winner, sid, epoch, seq)
            await loser_denied(loser, sid, epoch)
            await outsider_denied(codex, sid, epoch)
            await handoff_completes(winner, loser, sid, epoch, seq, identity)
    print("PASS  Temporary runtimes removed")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    parser.add_argument("--auth", choices=("key", "password"), default="key")
    try:
        return asyncio.run(run_test(parser.parse_args()))
    except e2e.Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print("FAIL  Timeout, no write was retried", file=sys.stderr)
    except KeyboardInterrupt:
        print("STOP  Interrupted", file=sys.stderr)
    except Exception:
        # Exceptions can contain a response body, a credential or a path.
        print(f"FAIL  {type(sys.exc_info()[1]).__name__} during isolated claim test",
              file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
