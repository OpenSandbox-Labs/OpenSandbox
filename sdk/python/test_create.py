import unittest
from unittest.mock import Mock

from opensandbox import Client


class CreateTest(unittest.TestCase):
    def test_volume_options(self):
        client = Mock()
        client._request.return_value = {"sandboxID": "rl-test", "envdAccessToken": "token"}
        home = {"name": "proj", "path": "/home/user"}
        docs = {"name": "data", "path": "/mnt/docs", "subPath": "docs", "readOnly": True}
        for options in ({}, {"volumeMounts": [home, docs]}, {"keepWorkspace": True},
                        {"volumeMounts": [], "keepWorkspace": False, "network": {}}):
            box = Client.create(client, **options)
            self.assertEqual(box.id, "rl-test")
            client._request.assert_called_with("POST", "/sandboxes", {
                "templateID": "base", "timeout": 300, **options,
            })
