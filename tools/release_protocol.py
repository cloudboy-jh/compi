"""Read the release checkout's protocol and verify any native daemon we qualify."""
from pathlib import Path
import re
import subprocess
import sys


def daemon_protocol(daemon=None):
    source = Path(__file__).resolve().parents[1] / 'crates/compi-protocol/src/lib.rs'
    versions = re.findall(r'^pub const PROTOCOL_VERSION:\s*u32\s*=\s*([0-9]+)\s*;',
                          source.read_text(encoding='utf8'), re.MULTILINE)
    if len(versions) != 1 or not 0 < int(versions[0]) <= 0xFFFF_FFFF:
        raise SystemExit(f'Expected one positive u32 PROTOCOL_VERSION in {source}')
    version = int(versions[0])
    if daemon is not None:
        reported = subprocess.check_output([daemon, '--protocol-version'], text=True, timeout=10).strip()
        if reported != str(version):
            raise SystemExit(f'{daemon} reports protocol {reported!r}; this checkout requires {version}')
    return version


if __name__ == '__main__':
    print(daemon_protocol(*sys.argv[1:]))
