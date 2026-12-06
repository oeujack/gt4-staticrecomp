"""Exercise the runtime GameStartPlan parser with the launcher JSON shape."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class LanPlanTest(unittest.TestCase):
    def test_start_plan(self):
        root = os.environ.get("GT4_NATIVE_BUILD")
        if not root:
            self.skipTest("GT4_NATIVE_BUILD is required")
        fixture = Path(root) / "lan_iop_fixture.exe"
        plan = dict(lobby_id=1, start_id=2, local_address="127.0.0.2",
                    local_slot=0, local_name="Host", is_host=True,
                    host_address="127.0.0.2", game_port=17500, race={},
                    peers=[dict(slot=1, name="Guest", address="127.0.0.3", is_host=False)])
        cases = [(json.dumps(plan), True), ("{" * 70000, False)]
        for changed in [dict(peers=[]), dict(game_port=65536),
                        dict(local_address="255.255.255.255"), dict(extra=1)]:
            cases.append((json.dumps(plan | changed), False))
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "plan.json"
            for data, valid in cases:
                with self.subTest(valid=valid, length=len(data)):
                    path.write_text(data, encoding="utf-8")
                    result = subprocess.run([fixture, path], timeout=5)
                    self.assertEqual(result.returncode, 0 if valid else 1)
