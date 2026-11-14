"""Exact, independently checked Rust-test fixture for the self-hosting eval."""
import difflib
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
