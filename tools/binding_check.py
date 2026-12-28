"""Exercise copy/paste authorization on a disposable deployment without external accounts."""

import argparse
import base64
import concurrent.futures
import json
import secrets
import sqlite3
import tempfile
import time
from http.client import HTTPConnection
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlsplit

from mcp_check import CHATGPT, CODEX, OTHER, SITE, server


def copy(api, account, scope="read", space=None, status=200):
    return api.web(
        account,
        "desk/binding",
        {"action": "create", "workspace": space or account.workspace, "scope": scope},
        status,
    )


def paste(api, bundle, req, status=200):
    return api.send(
        "/oauth/bind",
        body={"binding": bundle, "request": "?" + urlencode(req)},
        status=status,
    )


def finish(api, reply, req, verifier):
    redirect = reply["redirect"]
    assert redirect.split("?")[0] == req["redirect_uri"]
    args = parse_qs(urlsplit(redirect).query)
    assert args["iss"] == [api.site] and args["state"] == [req["state"]]
    fields = {
        "grant_type": "authorization_code",
        "code": args["code"][0],
        "code_verifier": verifier,
        "client_id": req["client_id"],
        "resource": api.resource,
        "redirect_uri": req["redirect_uri"],
    }
    api.send(
        "/oauth/token",
        fields={**fields, "code_verifier": secrets.token_urlsafe(44)},
        status=400,
    )
    return api.send("/oauth/token", fields=fields)


def race(api, binding, req):
    def attempt(_):
        c = HTTPConnection(api.http.host, api.http.port, timeout=20)
        try:
            c.request(
                "POST",
                "/oauth/bind",
                json.dumps({"binding": binding, "request": "?" + urlencode(req)}),
                {"Host": urlsplit(api.site).netloc, "Content-Type": "application/json"},
            )
            r = c.getresponse()
            return r.status, json.loads(r.read())
        finally:
            c.close()

    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        results = list(pool.map(attempt, range(2)))
    assert sorted(r[0] for r in results) == [200, 400], [r[0] for r in results]
    return next(body for status, body in results if status == 200)


def check(binary, web):
    with tempfile.TemporaryDirectory(prefix="qx-paste-") as tmp:
        data = Path(tmp) / "temp"
        with server(binary, web, data, SITE) as api:
            owner = api.login("Alpha")
            viewer = api.login("乙账号")
            cli = api.register(CODEX)
            verifier, req = api.authorize(cli, CODEX)
            api.send("/api/desk/binding", body={"action": "create"}, status=403)
            copy(api, owner, "confirm", status=403)
            copy(api, viewer, space=owner.workspace, status=403)
            first = copy(api, owner)
            second = copy(api, owner, "research")
            state = api.web(owner, "desk/remote")
            assert state["pending"] == second["pending"] and second[
                "binding"
            ] not in json.dumps(state)
            assert not api.web(viewer, "desk/remote")["pending"]
            paste(api, first["binding"], req, 400)
            api.web(
                owner,
                "desk/binding",
                {"action": "cancel", "id": first["pending"]["id"]},
            )
            api.web(
                viewer,
                "desk/binding",
                {"action": "cancel", "id": second["pending"]["id"]},
            )
            key = second["binding"]
            assert key.startswith("QX1.")
            details = json.loads(base64.urlsafe_b64decode(key[4:] + "==="))
            assert set(details) == {
                "endpoint",
                "account",
                "workspace",
                "scope",
                "shared",
                "expires",
                "ticket",
            }
            assert (
                details["endpoint"] == api.resource
                and details["account"] == details["workspace"] == "Alpha"
            )
            assert details["scope"] == "research" and not details["shared"]
            assert 0 < details["expires"] - int(time.time()) <= 301
            with sqlite3.connect(data / "auth/accounts.sqlite3") as db:
                dump = "\n".join(db.iterdump())
                assert key not in dump and details["ticket"] not in dump
            db.close()
            altered = json.dumps({**details, "scope": "read"}).encode()
            paste(
                api,
                "QX1." + base64.urlsafe_b64encode(altered).decode().rstrip("="),
                req,
                400,
            )
            paste(api, key, {**req, "resource": OTHER + "/mcp"}, 400)
            paste(api, key, {**req, "redirect_uri": CHATGPT}, 400)
            response = race(api, key, req)
            assert not api.web(owner, "desk/remote")["pending"]
            paste(api, key, req, 400)
            tokens = finish(api, response, req, verifier)
            assert "strategy_save" in api.tools(tokens)
            assert "strategy_delete" in api.tools(tokens)
            assert "live_start" not in api.tools(tokens)
            print(
                "PASS single-use clipboard, atomic race, tamper rejection, PKCE, no plaintext storage"
            )

            def invalidated(trigger):
                b = copy(api, viewer)
                trigger(b)
                paste(api, b["binding"], req, 400)

            invalidated(
                lambda b: api.web(
                    viewer,
                    "desk/binding",
                    {"action": "cancel", "id": b["pending"]["id"]},
                )
            )

            def expire(_):
                with sqlite3.connect(data / "auth/accounts.sqlite3") as db:
                    db.execute("UPDATE mcp_bindings SET expires=unixepoch()-1")
                db.close()

            invalidated(expire)
            share = {"username": viewer.credentials["username"]}
            api.web(owner, "auth/shares", share, 204)
            copy(api, viewer, "research", owner.workspace, 403)
            shared = copy(api, viewer, "read", owner.workspace)
            chat = api.register()
            alternate, request = api.authorize(chat, CHATGPT)
            live = {
                "action": "create",
                "scope": "confirm",
                "acknowledge_live": True,
                "workspace": owner.workspace,
            }
            api.web(viewer, "desk/binding", live, 403)
            privileged = api.web(owner, "desk/binding", live)
            api.send(
                "/oauth/bind",
                body={
                    "binding": privileged["binding"],
                    "request": "?" + urlencode(request),
                    "disconnect": secrets.token_hex(32),
                    "live_public_key": secrets.token_urlsafe(32),
                },
                status=400,
            )
            api.web(
                owner,
                "desk/binding",
                {"action": "cancel", "id": privileged["pending"]["id"]},
            )
            print(
                "PASS shared role and remote OAuth client cannot bind an interactive live grant"
            )
            target = finish(
                api, paste(api, shared["binding"], request), request, alternate
            )
            assert "execution_status" not in api.tools(target)
            api.call(target, "strategy_save", denied=True)
            api.call(target, "strategy_delete", denied=True)
            pending = copy(api, viewer, "read", owner.workspace)
            api.web(owner, "auth/shares", share, 204, method="DELETE")
            api.web(owner, "auth/shares", share, 204)
            paste(api, pending["binding"], request, 400)
            api.rpc(target, "tools/list", {}, 401)
            invalidated(
                lambda _: api.web(
                    viewer,
                    "auth/password",
                    {
                        "current": viewer.credentials["password"],
                        "next": secrets.token_urlsafe(24),
                    },
                    204,
                )
            )
            unclaimed = copy(api, owner)
            api.web(owner, "auth/logout", {}, 204)
            paste(api, unclaimed["binding"], req, 400)
            assert api.call(tokens, "workspace_status")["scope"] == "research"
            print(
                "PASS cancellation, expiration, read-only share, unshare, password reset, logout"
            )
            fresh = api.login("independent")
            handle = secrets.token_hex(32)
            ticket = copy(api, fresh)["binding"]
            request = {
                "binding": ticket,
                "request": "?" + urlencode(req),
                "disconnect": handle,
            }
            issued = api.send("/oauth/bind", body=request)
            active = finish(api, issued, req, verifier)
            api.rpc({"access_token": handle}, "tools/list", {}, 401)
            api.refresh(cli, {"refresh_token": handle}, 400)
            api.send("/oauth/revoke", fields={"token": handle, "client_id": chat})
            assert api.tools(active)
            rotated = api.refresh(cli, active)
            api.send("/oauth/revoke", fields={"token": handle, "client_id": cli})
            api.rpc(rotated, "tools/list", {}, 401)
            api.refresh(cli, rotated, 400)
            assert api.tools(tokens)
            print(
                "PASS client-specific disconnect, no tool access, independent of token rotations"
            )

            spare = copy(api, fresh)["binding"]
        with server(binary, web, data, OTHER) as other:
            _, different = other.authorize(other.register(CODEX), CODEX)
            paste(other, spare, different, 400)
        with server(binary, web, data, "") as off:
            off.send("/oauth/bind", status=404)
            off.send("/oauth/bind", body={}, status=405)
        print("PASS issuer pinning and disabled deployment")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--web", type=Path, required=True)
    args = parser.parse_args()
    check(args.binary.resolve(), args.web.resolve())
