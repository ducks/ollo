"""Exact, independently checked Rust-test fixture for the self-hosting eval."""
import difflib
import re
import subprocess

TARGET = 'tests/ollo_self_host.rs'
EXPECTED = b'''use ollo::provider::parse_response;
use serde_json::json;

#[test]
fn rejects_response_without_choices() {
    assert!(parse_response(&json!({})).is_err());
}
'''


def fixture_patch():
    return ''.join(difflib.unified_diff([], EXPECTED.decode().splitlines(keepends=True), fromfile='/dev/null', tofile='b/' + TARGET))


def verify_code_patch(patch, verify):
    """Apply to an empty disposable tree and accept only the exact test bytes."""
    verify.mkdir()
    (verify / 'tests').mkdir()
    result = subprocess.run(['git', 'apply', '--numstat', str(patch)], cwd=verify, text=True, capture_output=True)
    if result.returncode:
        raise RuntimeError('patch is invalid: ' + result.stderr.strip()[:1000])
    paths = [line.split('\t', 2)[-1] for line in result.stdout.splitlines()]
    if paths != [TARGET]:
        raise RuntimeError('patch targets unexpected files')
    subprocess.run(['git', 'apply', '--check', str(patch)], cwd=verify, capture_output=True, check=True)
    subprocess.run(['git', 'apply', str(patch)], cwd=verify, capture_output=True, check=True)
    if (verify / TARGET).read_bytes() != EXPECTED:
        raise RuntimeError('patch does not produce the exact approved Rust test')


def parse_designed_test_patch(patch):
    """Accept a bounded, single-new-file unified diff without executing Git."""
    raw = patch.read_bytes()
    if not raw or len(raw) > 8192 or b'\0' in raw or b'\r' in raw:
        raise RuntimeError('patch must be 1-8192 bytes of UTF-8 with LF newlines')
    try:
        lines = raw.decode('utf-8').splitlines(keepends=True)
    except UnicodeDecodeError as error:
        raise RuntimeError('patch is not UTF-8') from error
    if any(not line.endswith('\n') for line in lines):
        raise RuntimeError('every patch line must end with LF')
    # Permit only conventional, bounded Git metadata preceding the file headers.
    if lines and lines[0] == f'diff --git a/{TARGET} b/{TARGET}\n':
        lines.pop(0)
    if lines and lines[0] == 'new file mode 100644\n':
        lines.pop(0)
    if lines and re.fullmatch(r'index 0+\.\.[0-9a-f]{4,64}(?: 100644)?\n', lines[0]):
        lines.pop(0)
    if len(lines) < 4 or lines[:2] != ['--- /dev/null\n', f'+++ b/{TARGET}\n']:
        raise RuntimeError('patch must create only the designated test file')
    header = re.fullmatch(r'@@ -0,0 \+1(?:,(\d+))? @@(?: [^\n]*)?\n', lines[2])
    if not header:
        raise RuntimeError('new-file hunk header is invalid')
    count = int(header.group(1) or '1')
    additions = lines[3:]
    if not 1 <= count <= 400 or len(additions) != count or any(not line.startswith('+') for line in additions):
        raise RuntimeError('new-file hunk line count or contents are invalid')
    return ''.join(line[1:] for line in additions).encode('utf-8')
