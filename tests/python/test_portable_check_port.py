"""TASK-178: the scripted --portable-check port (scripts/prepare_external_vulkan.py --portable-check, docs/inputs/slice508-port.json).

The synthetic tests need no private files. The pin test derives the port from the donor checkout of GT4_ASSETS_ROOT into a
temporary folder under that checkout's private/ and compares every file with docs/inputs/slice508-port.json; it is skipped
when the donor is absent.
"""
import hashlib
import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
import prepare_external_vulkan as port  # noqa: E402

ASSETS = Path(os.environ.get('GT4_ASSETS_ROOT', 'C:/Antigravity/gt4-staticrecomp'))
DONOR = ASSETS / 'private/references/ps2-web-recomp'
PIN = ROOT / 'docs/inputs/slice508-port.json'

DONOR_LIKE_MAIN = (
    '#include <string>\n#include <vector>\n\nint main(int argc, char **argv) {\n'
    '    if (argc < 2) return usage();\n    const auto emulate = [&]() -> int { return 0; };\n'
    '    return emulate();\n}\n')


class PortableCheckHooks(unittest.TestCase):
    def test_hooks_add_the_entry_and_the_flush(self):
        result = port.apply_portable_check_hooks(DONOR_LIKE_MAIN)
        self.assertIn('#include "install_paths.hpp"', result)
        self.assertIn('std::strcmp(argv[1], "--portable-check") == 0', result)
        self.assertIn('gt4::install::run_portable_check(GT4_VULKAN_SHADER_DIR)', result)
        self.assertIn('ps2::iop::sio2::flush_cards_now();', result)
        # The entry is checked before the usage test, the flush runs after emulate().
        self.assertLess(result.index('--portable-check'), result.index('if (argc < 2) return usage();'))
        self.assertLess(result.index('const int result = emulate();'), result.index('flush_cards_now();\n#endif'))

    def test_missing_or_repeated_anchor_is_refused(self):
        with self.assertRaises(ValueError):
            port.apply_portable_check_hooks(DONOR_LIKE_MAIN.replace('    return emulate();\n}', '    return 0;\n}'))
        with self.assertRaises(ValueError):
            port.apply_portable_check_hooks(DONOR_LIKE_MAIN + '    if (argc < 2) return usage();\n')


@unittest.skipUnless((DONOR / 'host/main.cpp').exists(), 'needs the pinned donor checkout in GT4_ASSETS_ROOT')
class PortableCheckPortPin(unittest.TestCase):
    def test_derived_port_matches_its_pin(self):
        pin = json.loads(PIN.read_text(encoding='utf-8'))['inputs']['PORT']
        with tempfile.TemporaryDirectory(dir=ASSETS / 'private') as scratch:
            output = Path(scratch) / 'port'
            port.prepare(output, ASSETS, gs_stream=True, portable_check=True)
            actual = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in sorted(output.iterdir())}
            shutil.rmtree(output)
        self.assertEqual(actual, pin)


if __name__ == '__main__':
    unittest.main()
