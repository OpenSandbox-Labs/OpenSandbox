"""A deterministic edit-test-repair loop, without model credentials."""
from opensandbox import Client

client = Client()
with client.create("node") as sandbox:
    sandbox.write("test.cjs", b"require('node:assert').equal(require('./sum.cjs')(2,3), 5)")
    for operation in ("-", "+"):
        sandbox.write("sum.cjs", f"module.exports=(a,b)=>a{operation}b".encode())
        check = sandbox.run(["node", "test.cjs"])
        if check["exitCode"] == 0:
            print(sandbox.read("sum.cjs").decode())
            break
        print(check["stderr"].decode())
    else:
        raise RuntimeError("repair failed")
