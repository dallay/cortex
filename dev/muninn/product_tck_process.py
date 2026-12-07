"""Execute a pinned TCK profile without handing pytest the operator's report path."""

from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory


def run_profile(command, selector, report, env, log, *, child=subprocess.run):
    """Run pytest in a new private directory and publish its raw receipt in the parent."""
    with TemporaryDirectory(prefix='muninn-tck-profile-') as directory:
        process = child(
            command + selector + [
                '--json-report', '--json-report-file=tck-report.json',
                '--json-report-omit=log,streams',
            ],
            cwd=directory, env=env, stdout=log, stderr=log,
        )
        receipt = Path(directory, 'tck-report.json')
        if receipt.is_symlink() or not receipt.is_file():
            raise RuntimeError('pytest did not emit a regular profile report')
        shutil.copyfile(receipt, report)
        return process.returncode
