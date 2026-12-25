import os
from urllib.parse import urlsplit
from unittest import TestCase

from opensandbox import Client

check = TestCase()
url = os.getenv("OPENSANDBOX_GIT_CLONE_URL")
options = {"network": {"allowOut": [urlsplit(url).hostname + ":443"]}} if url else {}
with Client().create(**options) as box:
    git = box.git
    check.assertEqual(box.run(["git", "init", "-b", "main", "repo"])["exitCode"], 0)
    path = "repo/data.bin"
    box.write(path, b"base")
    git.commit("initial")
    git.branch("feature")
    check.assertCountEqual(git.branches(), ["main", "feature"])
    # 用二进制内容验证补丁往返，文本 diff 无法覆盖这个场景。
    data = b"\x00\xff"
    box.write(path, data)
    patch = git.diff()
    box.write(path, b"base")
    git.apply(patch)
    check.assertEqual(box.read(path), data)
    git.commit("binary change")
    check.assertEqual(git.diff(), b"")
    check.assertEqual([line.split(" ", 1)[1] for line in git.log()], ["binary change", "initial"])
    git.checkout("main")
    check.assertEqual(box.read(path), b"base")
    with check.assertRaises(RuntimeError):
        git.checkout("missing")
    with check.assertRaises(RuntimeError):
        git.apply(b"invalid patch")
    # 使用无外部依赖的项目验证在仓库中安装依赖及运行测试。
    box.write("repo/package.json", b'{"scripts":{"test":"node check.js"}}')
    box.write("repo/check.js", b'require("assert").equal(require("fs").readFileSync("data.bin","utf8"),"base")')
    for command in (["install", "--offline", "--no-fund", "--no-audit"], ["test"]):
        result = box.run(["npm", "--prefix", "repo", *command])
        check.assertEqual(result["exitCode"], 0, result["stderr"])
    if os.getenv("OPENSANDBOX_GIT_CLONE_URL"):
        git.clone(os.environ["OPENSANDBOX_GIT_CLONE_URL"], "remote")
        check.assertTrue(git.log("remote", 1))
