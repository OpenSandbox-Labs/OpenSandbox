from opensandbox import Client

client = Client()
with client.create() as box:
    data = bytes([0, 255, 1, 128])
    box.write("sdk.bin", data)
    out = box.run(["/bin/sh", "-c", "cat sdk.bin; printf diagnostic >&2; exit 7"])
    assert out["exitCode"] == 7 and out["stdout"] == data and out["stderr"] == b"diagnostic"
    box.pause()
    assert client.resume(box.id).read("sdk.bin") == data
