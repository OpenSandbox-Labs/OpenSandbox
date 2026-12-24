"""OpenSandbox client, Python 3.10+."""
import base64
import http.client
import json
import os
import struct
from urllib.parse import urlencode, urlsplit


class Client:
    def __init__(self):
        url = urlsplit(os.environ["OPENSANDBOX_URL"])
        if not (url.scheme == "https" or url.scheme == "http" and url.hostname in ("127.0.0.1", "::1")) or not url.hostname or "@" in url.netloc or url.path not in ("", "/") or url.query or url.fragment:
            raise ValueError("expected HTTPS or loopback HTTP origin")
        self._url = url
        self._key = os.environ["E2B_API_KEY"]
        if not self._key:
            raise ValueError("missing E2B_API_KEY")

    def _request(self, method, path, data=None, headers=None, raw=False):
        # 管控密钥不能随文件、命令或重定向发送。
        headers = headers or {"x-api-key": self._key}
        if isinstance(data, dict):
            data = json.dumps(data).encode()
            headers["content-type"] = "application/json"
        transport = http.client.HTTPSConnection if self._url.scheme == "https" else http.client.HTTPConnection
        conn = transport(self._url.hostname, self._url.port, timeout=120)
        try:
            conn.request(method, path, data, headers)
            res = conn.getresponse()
            if not 200 <= res.status < 300:
                raise RuntimeError(f"HTTP {res.status}, request {res.getheader('x-request-id')}")
            body = res.read()
            return body if raw or not body else json.loads(body)
        finally:
            conn.close()

    def build_template(self, team, name, runtime_config):
        return self._request("POST", "/pop/2026-08-20/templates", {
            "teamID": team, "name": name, "runtimeConfig": runtime_config
        })["templateID"]

    def create(self, template="base", timeout=300, **options):
        return Sandbox(self, self._request("POST", "/sandboxes", {
            "templateID": template, "timeout": timeout, **options
        }))

    def resume(self, sandbox_id):
        return Sandbox(self, self._request("POST", _path(sandbox_id) + "/connect"))


def _path(sid):
    if not sid.startswith("rl-") or not sid.replace("-", "").isalnum():
        raise ValueError("invalid sandbox ID")
    return "/sandboxes/" + sid


class Sandbox:
    def __init__(self, client, info):
        self._client = client
        self.id = info["sandboxID"]
        self._path = _path(self.id)
        self._token = info["envdAccessToken"]

    def _data(self, method, path, body=None, **headers):
        return self._client._request(method, path, body, {
            "e2b-sandbox-id": self.id, "x-access-token": self._token, **headers
        }, raw=True)

    def write(self, path, data):
        self._data("POST", "/files?" + urlencode({"path": path}), data,
                   **{"content-type": "application/octet-stream"})

    def read(self, path):
        return self._data("GET", "/files?" + urlencode({"path": path}))

    def run(self, argv, timeout_ms=30000):
        body = json.dumps({"process": {"cmd": argv[0], "args": argv[1:]}}).encode()
        stream = self._data("POST", "/process.Process/Start", struct.pack(">BI", 0, len(body)) + body,
                            **{"content-type": "application/connect+json", "connect-protocol-version": "1",
                               "connect-timeout-ms": str(timeout_ms)})
        # 只有完整的 Connect 尾帧才能确认进程结果。
        result = {"stdout": bytearray(), "stderr": bytearray()}
        offset = 0
        while offset + 5 <= len(stream):
            flag, size = struct.unpack_from(">BI", stream, offset)
            offset += 5
            packet = json.loads(stream[offset:offset + size])
            offset += size
            if flag == 2:
                if offset == len(stream) and not packet.get("error") and "exitCode" in result:
                    return result
                break
            if flag or "exitCode" in result:
                break
            event = packet["event"]
            if "start" in event:
                result["pid"] = event["start"]["pid"]
            if "end" in event and "pid" in result:
                result["exitCode"] = event["end"]["exitCode"]
            for key in ("stdout", "stderr"):
                result[key].extend(base64.b64decode(event.get("data", {}).get(key, ""), validate=True))
        raise RuntimeError("incomplete command stream")

    def browser(self, action, **params):
        return self._client._request("POST", self._path + "/browser", {"action": action, **params})

    def pause(self):
        self._client._request("POST", self._path + "/pause")

    def destroy(self):
        self._client._request("DELETE", self._path)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.destroy()

    def screenshot(self):
        page = self._client._request("GET", self._path + "/browser")
        return base64.b64decode(page["data"], validate=True)
