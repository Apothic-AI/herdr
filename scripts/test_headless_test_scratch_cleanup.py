"""The headless server test harness must not leave a scratch directory behind.

The Rust test `the_test_server_removes_the_scratch_directory_it_created` checks the
MECHANISM from inside the test process: the directory exists while the server is alive and
is gone once the server drops. This control checks the EFFECT from outside it, on the
filesystem the operator actually pays for: it runs that test out of process with TMPDIR
pointed at a directory this control owns, and counts what survives.

Why it exists. `test_headless_server_with_event_hub` creates a `hh-<pid>-<nanos>` directory
in the system temp dir for the client socket, and for a long time nothing removed it: the
socket inside was unlinked when the server dropped, and the empty directory stayed.
Measured 2026-12-30 on vici: 7,456 such directories, the oldest from 2026-11-05, every one
of them an inode the filesystem had to keep. The filesystem said nothing about it, because
a directory nobody names is a directory nobody can reclaim.

The control is not vacuous: it asserts that the probe test actually RAN, and it carries the
pre-fix shape - a directory created and never removed - as its own control, so a clean
directory proves something.
"""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


REPO = Path(__file__).parents[1]

# The Rust test that proves the mechanism. A substring filter, so the control does not
# depend on the module path; the "1 passed" assertion below is what makes a wrong name
# loud instead of vacuous.
RUST_TEST = "the_test_server_removes_the_scratch_directory_it_created"


def scratch_directories(directory: Path) -> list[str]:
    """The scratch directories the harness leaves in `directory`."""
    return sorted(path.name for path in directory.glob("hh-*"))


class HeadlessTestScratchCleanup(unittest.TestCase):
    def test_a_headless_test_run_leaves_no_scratch_directory_behind(self):
        owned = Path(tempfile.mkdtemp(prefix="herdr-scratch-control-"))
        try:
            env = {**os.environ, "TMPDIR": str(owned)}
            proc = subprocess.run(
                ["cargo", "test", "--locked", "--", RUST_TEST],
                cwd=str(REPO),
                env=env,
                capture_output=True,
                text=True,
                timeout=3600,
            )
            self.assertEqual(
                proc.returncode,
                0,
                "the headless scratch test failed:\n"
                + proc.stdout[-2000:]
                + "\n"
                + proc.stderr[-2000:],
            )
            self.assertIn(
                "1 passed",
                proc.stdout,
                "the probe test did not run, so an empty directory would prove nothing:\n"
                + proc.stdout[-2000:],
            )
            left = scratch_directories(owned)
            self.assertEqual(
                left,
                [],
                "the test run left scratch directories behind: " + ", ".join(left),
            )
        finally:
            shutil.rmtree(owned, ignore_errors=True)

    def test_the_probe_finds_a_leftover_directory(self):
        # The pre-fix shape, kept as the control: create the directory, never remove it.
        owned = Path(tempfile.mkdtemp(prefix="herdr-scratch-control-"))
        try:
            leaked = owned / ("hh-%d-0" % os.getpid())
            leaked.mkdir()
            found = scratch_directories(owned)
            self.assertEqual(
                found,
                [leaked.name],
                "the probe does not find a leftover, so a clean run proves nothing",
            )
        finally:
            shutil.rmtree(owned, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
