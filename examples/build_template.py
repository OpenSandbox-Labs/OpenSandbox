"""Create a reusable workspace template. Delete it in the console when finished."""
import os
import uuid
from opensandbox import Client

client = Client()
template = client.build_template(os.environ["OPENSANDBOX_TEAM_ID"], "agent-" + uuid.uuid4().hex[:10], {
    "sandboxConfig": {
        "image": "opensandbox:python-node",
        "steps": [{"type": "RUN", "args": ["printf ready > marker"]}],
        "readyCommand": "test -f marker",
    }
})
print(template)
with client.create(template) as sandbox:
    assert sandbox.read("marker") == b"ready"
