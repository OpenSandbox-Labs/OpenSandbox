"""OpenSandbox client, Python 3.10+."""
import base64
import http.client
import json
import os
import struct
import uuid
import time
import re
from urllib.parse import urlencode, urlsplit


def _import_id(uid):
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", uid):
        raise ValueError("invalid import or credential ID")
    return uid


def _put_part(url, data):
    # 独立连接不附带网关密钥，http.client 不跟随重定向。
    target = urlsplit(url)
    transport = {"http": http.client.HTTPConnection, "https": http.client.HTTPSConnection}[target.scheme]
    conn = transport(target.hostname, target.port, timeout=120)
    try:
        conn.request("PUT", target.path + ("?" + target.query if target.query else ""), data)
        response = conn.getresponse()
        tag = response.getheader("ETag")
        if not 200 <= response.status < 300 or not tag:
            raise RuntimeError("part upload failed")
        return tag
    finally:
        conn.close()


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

    def imports(self):
        return self._request("GET", "/template-imports")

    def import_image(self, name, image, **options):
        return self._request("POST", "/template-imports", {**options, "name": name, "image": image})

    def upload_image(self, name, archive, **options):
        if not archive:
            raise ValueError("expected a nonempty Docker archive")
        if not options.keys() <= {"cpuCount", "memoryMB", "diskSizeMB", "snapshot", "prewarm", "description"}:
            raise ValueError("unsupported archive option")
        if self.imports().get("multipart") is True:
            plan = self._request("POST", "/template-imports/uploads", {**options, "name": name, "size": len(archive)})
            path = "/template-imports/uploads/" + _import_id(plan["id"])
            try:
                size, urls = plan["partSize"], plan["urls"]
                if not isinstance(size, int) or size <= 0 or len(urls) != (len(archive) + size - 1) // size:
                    raise ValueError("invalid upload plan")
                data = memoryview(archive)
                tags = [_put_part(url, data[i*size:(i+1)*size]) for i, url in enumerate(urls)]
                return self._request("POST", path + "/complete", {"etags": tags})
            except BaseException:
                try:
                    self._request("DELETE", path)
                except Exception:
                    pass
                raise
        if len(archive) > 256 * 1024 * 1024:
            raise ValueError("gateway archive limit is 256 MiB")
        query = urlencode({"name": name, **{k: str(v).lower() if isinstance(v, bool) else v for k, v in options.items()}})
        return self._request("POST", "/template-imports/upload?" + query, archive,
                             {"x-api-key": self._key, "content-type": "application/octet-stream"})

    def import_job(self, uid, action=None):
        path = "/template-imports/" + _import_id(uid)
        if action is None or action == "memory":
            return self._request("GET", path + ("/memory" if action else ""))
        if action not in ("retry", "check", "stop"):
            raise ValueError("invalid import action")
        return self._request("POST", path + "/" + action, {})

    def wait_import(self, uid, timeout=900):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            job = self.import_job(uid)
            if job["status"] == "ready":
                return job
            if job["status"] == "failed":
                raise RuntimeError(job.get("error") or "image import failed")
            time.sleep(min(1, max(0, deadline - time.monotonic())))
        raise TimeoutError("image import still pending")

    def add_registry(self, name, registry, username, password):
        return self._request("POST", "/template-imports/credentials", {
            "name": name, "registry": registry, "username": username, "password": password
        })

    def remove_registry(self, uid):
        return self._request("DELETE", "/template-imports/credentials/" + _import_id(uid))

    def build_template(self, team, name, runtime_config):
        return self._request("POST", "/pop/2026-08-20/templates", {
            "teamID": team, "name": name, "runtimeConfig": runtime_config
        })["templateID"]

    def create(self, template="base", timeout=300, *, volumeMounts: list[dict] | None = None,
               keepWorkspace: bool | None = None, **options):
        """Mount by name and path, with optional subPath and readOnly. An existing /home/user volume replaces the private workspace."""
        # 省略挂载沿用模板，传空列表则移除模板绑定。
        if volumeMounts is not None:
            options["volumeMounts"] = volumeMounts
        if keepWorkspace is not None:
            options["keepWorkspace"] = keepWorkspace
        return Sandbox(self, self._request("POST", "/sandboxes", {
            "templateID": template, "timeout": timeout, **options
        }))

    def create_and_run(self, argv, template="base", timeout=300, timeout_ms=30000):
        if not argv or isinstance(argv, str):
            raise ValueError("expected a nonempty argv list")
        info = self._request("POST", "/sandboxes", {
            "templateID": template, "timeout": timeout,
            "firstCommand": {"cmd": argv[0], "args": argv[1:], "timeoutMs": timeout_ms}
        })
        # 旧服务可能忽略扩展字段。保留实例句柄，不重放有副作用的命令。
        result = info.get("firstCommand", {"error": {"code": 501, "reason": "unsupported"}})
        if "error" not in result:
            for key in ("stdout", "stderr"):
                result[key] = base64.b64decode(result[key])
        return Sandbox(self, info), result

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
        self.git = Git(self)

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


class Git:
    def __init__(self, box):
        self._box = box

    def _run(self, *args):
        result = self._box.run(["git", *args])
        if result["exitCode"]:
            raise RuntimeError(result["stderr"].decode(errors="replace") or "git failed")
        return bytes(result["stdout"])

    def clone(self, https_url, dir="repo"):
        # 凭据由出口代理注入，不能留在进程参数或远端配置中。
        url = urlsplit(https_url)
        if not https_url.startswith("https://") or not url.hostname or any(c in https_url for c in "@?#\\\r\n"):
            raise ValueError("expected credential-free HTTPS repository URL")
        self._run("clone", "--", https_url, dir)
        return dir

    def diff(self, dir="repo"):
        return self._run("-C", dir, "diff", "--binary", "HEAD", "--")

    def apply(self, patch, dir="repo"):
        # 文件接口和命令共用沙箱主目录，-C 后须使用绝对路径。
        path = f"/home/user/.patch-{uuid.uuid4()}"
        try:
            self._box.write(path, patch)
            self._run("-C", dir, "apply", "--", path)
        finally:
            if self._box.run(["rm", "-f", "--", path])["exitCode"]:
                raise RuntimeError("failed to remove patch")

    def branch(self, name, dir="repo"):
        self._run("-C", dir, "switch", "-c", name)
        return name

    def checkout(self, name, dir="repo"):
        self._run("-C", dir, "switch", "--", name)
        return name

    def branches(self, dir="repo"):
        return self._run("-C", dir, "branch", "--format=%(refname:short)").decode().splitlines()

    def log(self, dir="repo", limit=20):
        return self._run("-C", dir, "log", "--oneline", f"--max-count={limit}").decode().splitlines()

    def commit(self, message, dir="repo"):
        self._run("-C", dir, "add", "-A")
        # 只为本次提交补齐缺失的作者信息，不写入仓库配置。
        keys = self._run("-C", dir, "config", "--name-only", "--list").splitlines()
        options = []
        if b"user.name" not in keys:
            options.extend(["-c", "user.name=OpenSandbox"])
        if b"user.email" not in keys:
            options.extend(["-c", "user.email=agent@opensandbox.invalid"])
        self._run("-C", dir, *options, "commit", "-m", message)
        return self._run("-C", dir, "rev-parse", "HEAD").decode().strip()
