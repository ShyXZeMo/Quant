"""Regression tests for app installation, grants, account and deployment boundaries.

Emulates a TLS-terminating proxy on a disposable loopback instance. The OAuth
client and callback are synthetic. No browser, model or exchange traffic.
"""

import argparse
import base64
import hashlib
import json
import os
import secrets
import sqlite3
import subprocess
import tempfile
from contextlib import contextmanager
from http.client import HTTPConnection
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlsplit

from web_session import Account

SITE = "https://team.example.test"
OTHER = "https://personal.example.test:8443"
CHATGPT = "https://chatgpt.com/connector_platform_oauth_redirect"
CODEX = "http://127.0.0.1:51817/callback"


@contextmanager
def server(binary, web, data, site, *, agent_live=True):
    env = {k: v for k, v in os.environ.items() if not k.startswith("QUANTXZEMO_")}
    if not agent_live:
        env["QUANTXZEMO_AGENT_LIVE"] = "0"
    if site:
        env["QUANTXZEMO_MCP_ORIGIN"] = site
    p = subprocess.Popen(
        [
            str(binary),
            "--data",
            str(data),
            "web",
            "--no-open",
            "--no-runner",
            "--no-worker",
            "--listen",
            "127.0.0.1:0",
            "--web-dir",
            str(web),
        ],
        cwd=data.parent,
        env=env,
        stdout=subprocess.PIPE,
        encoding="utf-8",
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    try:
        addr = p.stdout.readline().split("http://")[1].split()[0]
        http = HTTPConnection(addr, timeout=30)
        try:
            yield API(http, site)
        finally:
            http.close()
    finally:
        if p.poll() is None:
            p.kill()
        p.wait(timeout=15)
        p.stdout.close()


class API:
    def __init__(self, http, site):
        self.http, self.site = http, site
        self.resource = site + "/mcp"

    def send(
        self, path, *, fields=None, body=None, method=None, headers=None, status=200
    ):
        h = {"Host": urlsplit(self.site or SITE).netloc, **(headers or {})}
        # A guard can reject an unauthorized request before consuming its
        # body. Do not reuse that socket for the next independent test.
        if status >= 400:
            h["Connection"] = "close"
        payload = None
        if fields is not None:
            payload = urlencode(fields)
            h["Content-Type"] = "application/x-www-form-urlencoded"
        if body is not None:
            payload = json.dumps(body)
            h["Content-Type"] = "application/json"
        self.http.request(
            method or ("GET" if payload is None else "POST"), path, payload, h
        )
        r = self.http.getresponse()
        raw = r.read()
        assert r.status == status, (path.split("?")[0], r.status, status)
        if status == 401 and path == "/mcp":
            assert (
                self.site + "/.well-known/oauth-protected-resource/mcp"
                in r.getheader("WWW-Authenticate")
            )
        if not raw or "application/json" not in r.getheader("Content-Type", ""):
            return None
        return json.loads(raw)

    def web(self, user, path, body=None, status=200, method=None):
        return self.send(
            "/api/" + path,
            body=body,
            headers=user.headers,
            status=status,
            method=method,
        )

    def login(self, name):
        account = Account(name)
        account.headers = {**account.authenticate(self.http), "Origin": self.site}
        return account

    def register(self, redirect=CHATGPT):
        data = self.send(
            "/oauth/register",
            status=201,
            body={
                "redirect_uris": [redirect],
                "client_name": "Ignored label",
                "token_endpoint_auth_method": "none",
                "response_types": ["code"],
                "grant_types": ["authorization_code", "refresh_token"],
            },
        )
        assert data["redirect_uris"] == [redirect] and "client_secret" not in data
        return data["client_id"]

    def authorize(self, client, redirect=CHATGPT):
        verifier = secrets.token_urlsafe(40)
        pkce = (
            base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
            .decode()
            .rstrip("=")
        )
        args = {
            "client_id": client,
            "redirect_uri": redirect,
            "resource": self.resource,
            "response_type": "code",
            "code_challenge_method": "S256",
            "code_challenge": pkce,
            "scope": "quant",
            "state": secrets.token_urlsafe(16),
        }
        self.send("/oauth/authorize?" + urlencode(args))
        return verifier, args

    def consent(self, user, request, scope="read", workspace=None, status=200):
        data = self.web(
            user,
            "mcp/consent",
            {
                "request": "?" + urlencode(request),
                "home": user.workspace,
                "allow": True,
                "workspace": workspace or user.workspace,
                "scope": scope,
            },
            status,
        )
        if status != 200:
            return None
        callback = urlsplit(data["redirect"])
        assert data["redirect"].split("?")[0] == request["redirect_uri"]
        q = parse_qs(callback.query)
        assert q["iss"] == [self.site] and q["state"] == [request["state"]]
        return q["code"][0]

    def grant(self, user, scope="read", workspace=None, redirect=CHATGPT, client=None):
        client = client or self.register(redirect)
        verifier, request = self.authorize(client, redirect)
        code = self.consent(user, request, scope, workspace)
        return self.send(
            "/oauth/token",
            fields={
                "grant_type": "authorization_code",
                "code": code,
                "code_verifier": verifier,
                "redirect_uri": redirect,
                "resource": self.resource,
                "client_id": client,
            },
        )

    def refresh(self, client, tokens, status=200):
        return self.send(
            "/oauth/token",
            fields={
                "grant_type": "refresh_token",
                "refresh_token": tokens["refresh_token"],
                "resource": self.resource,
                "client_id": client,
            },
            status=status,
        )

    def rpc(self, tokens, method, params, status=200):
        data = self.send(
            "/mcp",
            body={"jsonrpc": "2.0", "id": 1, "method": method, "params": params},
            headers={
                "Authorization": "Bearer " + tokens["access_token"],
                "MCP-Protocol-Version": "2025-11-25",
                "Accept": "application/json, text/event-stream",
            },
            status=status,
        )
        if status == 200:
            assert data.get("id") == 1 and "result" in data, method
            return data["result"]

    def tools(self, tokens):
        return {t["name"]: t for t in self.rpc(tokens, "tools/list", {})["tools"]}

    def call(self, tokens, name, args=None, *, denied=False):
        data = self.rpc(tokens, "tools/call", {"name": name, "arguments": args or {}})
        assert bool(data.get("isError")) == denied, (name, denied)
        return data.get("structuredContent")


def discovery(api):
    api.send("/mcp", status=401)
    api.send("/mcp", headers={"Host": "unrelated.test"}, status=403)
    api.send("/mcp", headers={"Origin": OTHER}, status=403)
    api.send("/mcp?access_token=test", status=401)
    resource = api.send("/.well-known/oauth-protected-resource/mcp")
    assert resource == api.send("/.well-known/oauth-protected-resource")
    assert resource["resource"] == api.resource and resource[
        "authorization_servers"
    ] == [api.site]
    config = api.send("/.well-known/oauth-authorization-server")
    assert config["issuer"] == api.site and config[
        "code_challenge_methods_supported"
    ] == ["S256"]
    for uri in [
        "http://unrelated.test/callback",
        CHATGPT + "?return=other",
        "http://user@127.0.0.1:9000/callback",
        "http://localhost:51234/other",
        "https://chatgpt.com.example.test/connector_platform_oauth_redirect",
    ]:
        api.send("/oauth/register", body={"redirect_uris": [uri]}, status=400)
    api.send("/oauth/register", body={"redirect_uris": [CODEX, CHATGPT]}, status=400)
    api.register("https://chatgpt.com/connector/oauth/test-id")
    print("PASS discovery, issuer and redirect restrictions")


def credentials(api, user, data):
    client = api.register(CODEX)
    verifier, req = api.authorize(client, CODEX)
    for key, val in [
        ("resource", OTHER + "/mcp"),
        ("code_challenge_method", "plain"),
        ("redirect_uri", CHATGPT),
        ("scope", "confirm"),
    ]:
        api.send("/oauth/authorize?" + urlencode({**req, key: val}), status=400)
    api.send("/api/mcp/consent", body={}, status=403)
    api.consent(user, req, scope="confirm", status=422)
    code = api.consent(user, req)
    fields = {
        "grant_type": "authorization_code",
        "client_id": client,
        "code": code,
        "redirect_uri": CODEX,
        "resource": api.resource,
        "code_verifier": verifier,
    }
    for key, val in [
        ("code_verifier", secrets.token_urlsafe(48)),
        ("client_id", api.register()),
        ("resource", OTHER + "/mcp"),
        ("redirect_uri", CHATGPT),
    ]:
        api.send("/oauth/token", fields={**fields, key: val}, status=400)
    tokens = api.send("/oauth/token", fields=fields)
    api.send("/oauth/token", fields=fields, status=400)
    tools = api.tools(tokens)
    assert "strategy_save" not in tools and "strategy_delete" not in tools
    assert "execution_status" in tools
    assert tools["get_profile"]["_meta"]["openai/profile"] is True
    assert tools["get_profile"]["outputSchema"]["required"] == ["id"]
    identity = api.call(tokens, "get_profile")
    assert identity["name"] == user.credentials["username"]
    api.send("/mcp", headers=user.headers, status=401)
    with sqlite3.connect(data / "auth/accounts.sqlite3") as db:
        exported = "\n".join(db.iterdump())
        for secret in (tokens["access_token"], tokens["refresh_token"], code, verifier):
            assert secret not in exported
        db.execute("UPDATE mcp_grants SET expires=unixepoch()-1")
    db.close()
    api.rpc(tokens, "tools/list", {}, 401)
    changed = api.refresh(client, tokens)
    assert changed["refresh_token"] != tokens["refresh_token"]
    assert identity == api.call(changed, "get_profile")
    api.rpc(tokens, "tools/list", {}, 401)
    api.refresh(client, tokens, 400)
    api.rpc(changed, "tools/list", {}, 401)
    api.refresh(client, changed, 400)
    print(
        "PASS PKCE, single-use code, rotation, replay invalidation, grant storage and profile"
    )


def isolation(api, alice, bob):
    client = api.register()
    owner = api.grant(alice, "research", client=client)
    personal = api.grant(bob, "research", client=client)
    assert (
        api.call(owner, "get_profile")["id"] != api.call(personal, "get_profile")["id"]
    )
    assert set(api.web(alice, "desk/agent")) == {"recent"}
    assert "config" not in api.web(alice, "desk/agent")
    names = api.tools(owner)
    for name in ["demo_start", "demo_stop", "live_start", "live_stop"]:
        assert name not in names
        api.call(owner, name, denied=True)
    assert "strategy_save" in names and "strategy_delete" in names and "paper_start" in names
    api.call(personal, "workspace_status", {"request_pairing": True}, denied=True)
    api.call(personal, "strategy_list", {"workspace": alice.workspace}, denied=True)
    draft = {
        "strategy_id": "D2-1",
        "target_id": "D2-COPY",
        "revision": 0,
        "name": "isolated",
        "changes": {"/rules/risk/giveback": "42"},
    }
    assert api.call(owner, "strategy_save", draft)["revision"] == 1
    assert api.call(personal, "strategy_list", {"filter": "D2-COPY"})["total"] == 0
    job = api.call(
        owner,
        "backtest_submit",
        {
            "source": "sample",
            "start": "2026-01-01",
            "end": "2026-01-02",
            "revision": 1,
            "variants": [{"strategy_id": "D2-COPY"}],
        },
    )["jobs"][0]["job_id"]
    api.call(personal, "backtest_results", {"job_ids": [job]}, denied=True)
    api.call(personal, "backtest_cancel", {"job_id": job}, denied=True)
    _, req = api.authorize(client)
    api.consent(bob, req, "read", alice.workspace, 422)
    share = {"username": bob.credentials["username"]}
    api.web(alice, "auth/shares", share, 204)
    api.consent(bob, req, "research", alice.workspace, 422)
    shared = api.grant(bob, workspace=alice.workspace, client=client)
    assert api.call(shared, "workspace_status")["shared"] is True
    assert api.call(shared, "strategy_list", {"filter": "D2-COPY"})["total"] == 1
    assert (
        api.call(shared, "backtest_results", {"job_ids": [job]})["jobs"][0]["job_id"]
        == job
    )
    visible = api.tools(shared)
    assert "strategy_list" in visible
    for name, args in [
        ("strategy_save", draft),
        ("strategy_delete", {"revision": 1, "strategy_ids": ["D2-COPY"]}),
        ("execution_status", {}),
        ("backtest_cancel", {"job_id": job}),
        ("paper_account_create", {"label": "fixture"}),
    ]:
        assert name not in visible
        api.call(shared, name, args, denied=True)
    links = api.web(bob, "desk/remote")["links"]
    assert all(row["mine"] for row in links)
    row = next(row for row in links if row["workspace"] == alice.workspace)
    change = {
        "id": row["id"],
        "revision": row["revision"],
        "workspace": alice.workspace,
        "scope": "research",
        "revoke": False,
    }
    api.web(bob, "desk/remote", change, 422)
    api.web(alice, "desk/remote", change, 422)
    api.web(alice, "desk/remote", dict(change, revoke=True))
    api.rpc(shared, "tools/list", {}, 401)
    second = api.grant(bob, workspace=alice.workspace, client=client)
    api.web(alice, "auth/shares", share, 204, method="DELETE")
    api.web(alice, "auth/shares", share, 204)
    api.rpc(second, "tools/list", {}, 401)
    api.refresh(client, second, 400)
    assert api.call(personal, "strategy_list")["revision"] == 0
    assert api.call(owner, "backtest_cancel", {"job_id": job})["cancelled"]
    deletion = {"revision": 1, "strategy_ids": ["D2-COPY"]}
    receipt = api.call(owner, "strategy_delete", deletion)
    assert receipt["revision"] == 2 and receipt["source_revision"] == 1
    assert [p["id"] for p in receipt["deleted"]] == ["D2-COPY"]
    api.call(owner, "strategy_delete", deletion, denied=True)
    assert api.call(owner, "strategy_list", {"filter": "D2-COPY"})["total"] == 0
    old = api.call(owner, "strategy_get", {"revision": 1, "strategy_id": "D2-COPY"})
    assert old["profile"]["name"] == "isolated"
    _, req = api.authorize(client)
    code = api.consent(bob, req, workspace=alice.workspace)
    assert code
    api.web(
        bob,
        "auth/password",
        {"current": bob.credentials["password"], "next": secrets.token_urlsafe(20)},
        204,
    )
    api.rpc(personal, "tools/list", {}, 401)
    api.refresh(client, personal, 400)
    api.web(alice, "auth/logout", {}, 204)
    assert (
        api.call(owner, "workspace_status")["account"] == alice.credentials["username"]
    )
    print(
        "PASS per-account grants, remote jobs, read-only shares, revoke, re-share, password and logout"
    )
    return client, owner


def source_strategies(api, other):
    user = api.login("Coder")
    token = api.grant(user, "research")
    tools = api.tools(token)
    for tool, field in [
        ("strategy_get", "as_source"),
        ("strategy_check", "parameters"),
        ("strategy_save", "source"),
        ("backtest_submit", "workspace_snapshot"),
    ]:
        assert field in tools[tool]["inputSchema"]["properties"]
    code = """qxs 1
strategy CODE-PCT "按初始本金分配"
symbol ETH_USDT
period 5m
input float stake = 3 range 1 8
set leverage = 2
long = price > 0
size_principal = IF(side > 0, stake, stake / 2)
"""
    key = {"strategy_id": "CODE-PCT"}
    variant = dict(key, source=code, parameters={"stake": 6})
    draft = dict(variant, revision=0)
    checked = api.call(token, "strategy_check", draft)
    assert checked["saved"] is False
    assert checked["compiled"]["inputs"][0]["value"] == 6
    variant["expected_fingerprint"] = checked["fingerprint"]
    batch = {
        "revision": 0,
        "source": "sample",
        "start": "2026-01-01",
        "end": "2026-01-02",
        "variants": [variant],
    }
    api.call(token, "backtest_submit", dict(batch, workspace_snapshot=True), denied=True)
    job = api.call(token, "backtest_submit", batch)["jobs"][0]
    assert job["fingerprint"] == checked["fingerprint"]
    query = dict(key, as_source=True)
    api.call(token, "strategy_get", query, denied=True)
    frozen = dict(key, source_job_id=job["job_id"])
    api.call(other, "strategy_get", dict(frozen, as_source=True), denied=True)
    api.call(token, "strategy_get", dict(frozen, strategy_id="D2-1"), denied=True)
    snapshot = api.call(token, "strategy_get", dict(frozen, as_source=True))
    assert "stake = 6 range" in snapshot["source"]
    assert snapshot["fingerprint"] == checked["fingerprint"]
    save = dict(
        frozen,
        revision=0,
        target_id=key["strategy_id"],
        expected_fingerprint=checked["fingerprint"],
    )
    assert api.call(token, "strategy_save", save)["revision"] == 1
    api.call(token, "strategy_save", save, denied=True)
    stored = api.call(token, "strategy_get", query)
    assert stored["source"] == snapshot["source"]
    updated = api.call(token, "strategy_check", dict(key, revision=1, parameters={"stake": 2}))
    assert updated["compiled"]["inputs"][0]["value"] == 2
    assert updated["fingerprint"] != checked["fingerprint"]
    assert api.call(token, "strategy_get", query)["source"] == stored["source"]
    print("PASS source, parameters, unsaved backtest, isolated job recall, save and revision guard")
    # A separate market picker edit must not flatten stake into a constant.
    changed = dict(
        key,
        revision=1,
        target_id=key["strategy_id"],
        replace=True,
        changes={"/data_sources": {"price": {"mode": "custom", "exchanges": ["binance"]}}},
    )
    assert api.call(token, "strategy_save", changed)["revision"] == 2
    with_market = api.call(token, "strategy_get", dict(query, revision=2))
    assert "stake = 6 range" in with_market["source"] and "binance" in with_market["source"]
    resized = api.call(token, "strategy_check", dict(key, revision=2, parameters={"stake": 3}))
    assert resized["compiled"]["inputs"][0]["value"] == 3
    assert api.call(token, "strategy_get", dict(query, revision=1))["source"] == stored["source"]
    print("PASS parameter overrides and version recall after changing market source")


def check(binary, web):
    with tempfile.TemporaryDirectory(prefix="qx-remote-") as tmp:
        data = Path(tmp) / "main"
        with server(binary, web, data, "") as disabled:
            disabled.send("/mcp", status=404)
            disabled.send("/.well-known/oauth-authorization-server", status=404)
        with server(binary, web, data, SITE) as api:
            discovery(api)
            alice = api.login("Alice")
            bob = api.login("Bob")
            credentials(api, alice, data)
            client, owner = isolation(api, alice, bob)
            source_strategies(api, owner)
            profile = api.call(owner, "get_profile")
        # Even an identical data directory must not accept another issuer's
        # credentials when its public deployment address changes.
        with server(binary, web, data, OTHER) as moved:
            moved.rpc(owner, "tools/list", {}, 401)
            moved.refresh(client, owner, 400)
        with server(binary, web, Path(tmp) / "second", OTHER) as other:
            duplicate = other.grant(other.login("Alice"))
            assert other.call(duplicate, "get_profile")["id"] != profile["id"]
            assert other.call(duplicate, "strategy_list")["revision"] == 0
            other.rpc(owner, "tools/list", {}, 401)
        with server(binary, web, data, SITE) as restarted:
            assert restarted.call(owner, "get_profile") == profile
            renewed = restarted.refresh(client, owner)
            assert restarted.call(renewed, "get_profile") == profile
            restarted.send(
                "/oauth/revoke",
                fields={"client_id": client, "token": renewed["refresh_token"]},
            )
            restarted.rpc(renewed, "tools/list", {}, 401)
            restarted.refresh(client, renewed, 400)
        with sqlite3.connect(data / "app.sqlite3") as db:
            assert db.execute("SELECT count(*) FROM desk_dispatch").fetchone() == (0,)
        db.close()
        print(
            "PASS default off, multiple origins, restart, independent token revocation and no dispatch"
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--web", type=Path, required=True)
    args = parser.parse_args()
    check(args.binary.resolve(), args.web.resolve())
