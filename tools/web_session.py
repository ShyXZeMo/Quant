"""Cookie authentication for disposable test accounts on the loopback service."""

import json
import secrets


class Account:
    def __init__(self, name):
        self.credentials = {"username": name, "password": secrets.token_urlsafe(24)}
        self.workspace = None

    def authenticate(self, connection):
        action = "login" if self.workspace else "register"
        headers = {"Content-Type": "application/json", "X-QuantXZeMo": "1"}
        connection.request("POST", "/api/auth/" + action, json.dumps(self.credentials), headers)
        response = connection.getresponse()
        body = json.loads(response.read())
        if response.status != 200:
            raise RuntimeError(f"Account setup failed: {body}")
        cookie = response.getheader("Set-Cookie", "")
        assert "HttpOnly" in cookie and "SameSite=Strict" in cookie
        assert self.workspace in (None, body["workspace"]) and body["role"] == "editor"
        self.workspace = body["workspace"]
        headers.update({"Cookie": cookie.split(";", 1)[0], "X-Quant-Workspace": self.workspace})
        return headers
