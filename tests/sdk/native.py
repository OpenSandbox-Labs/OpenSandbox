import os
from opensandbox import Client

client = Client()
if os.environ.get("OPENSANDBOX_IMPORT_CONTRACT") == "1":
    job = client.import_image("py", "python:3.12-slim", prewarm=1)
    assert client.wait_import(job["id"])["templateID"] == "tpl-one"
    assert client.upload_image("local", bytes([0, 255]))["id"] == "imp-two"
    assert client.upload_image("parts", bytes([0, 255, 128]), prewarm=1)["id"] == "imp-three"
    try:
        client.upload_image("parts", bytes([0, 255, 128]), prewarm=1)
    except RuntimeError:
        pass
    else:
        raise AssertionError("redirect accepted")
if archive := os.getenv("OPENSANDBOX_TEST_ARCHIVE"):
    with open(archive, "rb") as source:
        job = client.upload_image("python-import", source.read())
    assert client.wait_import(job["id"])["templateID"]
session, first = client.create_and_run(["/bin/sh", "-c", "printf ready; exit 3"])
with session as box:
    assert first["exitCode"] == 3 and first["stdout"] == b"ready"
    data = bytes([0, 255, 1, 128])
    box.write("sdk.bin", data)
    out = box.run(["/bin/sh", "-c", "cat sdk.bin; printf diagnostic >&2; exit 7"])
    assert out["exitCode"] == 7 and out["stdout"] == data and out["stderr"] == b"diagnostic"
    box.pause()
    assert client.resume(box.id).read("sdk.bin") == data
