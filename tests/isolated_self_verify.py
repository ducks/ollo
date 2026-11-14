"""Opt-in isolated Rust verification of a fixed, independently checked patch.

This is an evaluation fixture, not a general-purpose command sandbox. It runs
only hardcoded tests and accepts only exact, independently checked changes.
Requires Linux, Bubblewrap, git, a local Rust toolchain and a populated offline
Cargo registry. Run under a disposable cgroup with resource limits; see docs.
"""
import argparse
import difflib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile

sys.dont_write_bytecode = True
from self_patch_smoke import verify_patch
from self_code_fixture import TARGET, fixture_patch, verify_code_patch


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--patch', type=Path, help='candidate patch; defaults to a scripted fixture')
    parser.add_argument('--scenario', choices=('manifest', 'rust-test'), default='manifest')
    args = parser.parse_args()
    if sys.platform != 'linux':
        raise SystemExit('SKIP: requires Linux and Bubblewrap')
    source = Path(__file__).resolve().parents[1]
    source_provider_before = (source / 'src/provider.rs').read_bytes()
    rustc = Path(subprocess.run(['rustup', 'which', 'rustc'], capture_output=True, text=True, check=True).stdout.strip()).resolve(strict=True)
    toolchain = rustc.parent.parent
    cargo_home = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo')).resolve(strict=True)
    registry = cargo_home / 'registry'
    registry_parts = [registry / name for name in ('cache', 'index', 'src')]
    if not all(path.is_dir() for path in registry_parts):
        raise RuntimeError('a populated offline Cargo registry is required')
    archive = subprocess.run(['git', 'archive', '--format=tar', 'HEAD'], cwd=source, capture_output=True, check=True).stdout
    with tempfile.TemporaryDirectory(prefix='ollo-isolated-verification-') as tmp:
        root = Path(tmp)
        checkout = root / 'checkout'
        checkout.mkdir()
        with tarfile.open(fileobj=io.BytesIO(archive), mode='r:') as tar:
            tar.extractall(checkout, filter='data')
        original = (checkout / 'Cargo.toml').read_bytes()
        if args.patch:
            patch = args.patch.resolve(strict=True)
        else:
            patch = root / 'fixture.patch'
            if args.scenario == 'manifest':
                text = original.decode()
                patch.write_text(''.join(difflib.unified_diff(text.splitlines(keepends=True), ('# Reviewed by Ollo.\n' + text).splitlines(keepends=True), fromfile='a/Cargo.toml', tofile='b/Cargo.toml')))
            else:
                patch.write_text(fixture_patch())
        verify = root / 'checked'
        if args.scenario == 'manifest':
            verify_patch(original, patch, verify)
            (checkout / 'Cargo.toml').write_bytes((verify / 'Cargo.toml').read_bytes())
            test_target = 'provider'
        else:
            verify_code_patch(patch, verify)
            if (checkout / TARGET).exists():
                raise RuntimeError('fixture target already exists in committed checkout')
            (checkout / TARGET).write_bytes((verify / TARGET).read_bytes())
            test_target = 'ollo_self_host'
        command = [
            '/usr/bin/bwrap', '--unshare-all', '--die-with-parent', '--new-session',
            '--cap-drop', 'ALL', '--clearenv', '--setenv', 'HOME', '/tmp',
            '--setenv', 'PATH', '/toolchain/bin:/usr/bin', '--setenv', 'CARGO_HOME', '/cargo',
            '--setenv', 'CARGO_BUILD_JOBS', '2',
            '--setenv', 'CARGO_NET_OFFLINE', 'true', '--setenv', 'CARGO_TARGET_DIR', '/work/target',
            '--ro-bind', '/usr', '/usr', '--symlink', 'usr/lib', '/lib',
            '--symlink', 'usr/lib', '/lib64', '--symlink', 'usr/bin', '/bin',
            '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp', '--tmpfs', '/cargo',
            '--dir', '/cargo/registry', '--ro-bind', str(toolchain), '/toolchain',
            '--bind', str(checkout), '/work', '--chdir', '/work',
        ]
        for path in registry_parts:
            command += ['--ro-bind', str(path), '/cargo/registry/' + path.name]
        command += ['--', '/toolchain/bin/cargo', 'test', '--offline', '--locked', '--test', test_target]
        # This tests the checked fixture only. A failure or timeout is not a pass.
        result = subprocess.run(command, capture_output=True, text=True, timeout=300)
        if result.returncode:
            raise RuntimeError('isolated test failed: ' + result.stderr[-4000:])
        summary = re.search(r'test result: ok\. (\d+) passed; 0 failed;', result.stdout)
        if summary is None or int(summary.group(1)) == 0:
            raise RuntimeError('test process exited without any passing tests')
        negative_control = None
        if args.scenario == 'rust-test':
            # Fixed mutation only: verify that the proposed test detects an
            # implementation that incorrectly accepts a response without choices.
            provider = checkout / 'src/provider.rs'
            provider_source = provider.read_text()
            marker = 'pub fn parse_response(value: &Value) -> Result<ModelReply> {\n'
            if provider_source.count(marker) != 1:
                raise RuntimeError('cannot safely apply fixed negative-control mutation')
            mutation = ('    if value.get("choices").is_none() {\n'
                        '        return Ok(ModelReply { model: None, content: Some("mutant".into()), '
                        'tool_calls: vec![], finish_reason: Some("stop".into()), usage: None });\n'
                        '    }\n')
            provider.write_text(provider_source.replace(marker, marker + mutation, 1))
            mutant = subprocess.run(command, capture_output=True, text=True, timeout=300)
            if (mutant.returncode != 101 or
                    'test rejects_response_without_choices ... FAILED' not in mutant.stdout or
                    'test result: FAILED. 0 passed; 1 failed;' not in mutant.stdout):
                raise RuntimeError('negative control did not fail the expected test: ' + mutant.stderr[-2000:])
            negative_control = {'status':'detected', 'test':'rejects_response_without_choices', 'exit_code':mutant.returncode}
        if (source / 'Cargo.toml').read_bytes() != original:
            raise RuntimeError('source manifest changed during verification')
        if (source / 'src/provider.rs').read_bytes() != source_provider_before:
            raise RuntimeError('source provider changed during verification')
        print(json.dumps({'status':'passed', 'scenario':args.scenario, 'checks':['exact fixture patch', 'network-isolated Bubblewrap', f'cargo test --offline --locked --test {test_target}', 'source files unchanged'], 'tests_passed':int(summary.group(1)), 'negative_control':negative_control, 'fixture_code_executed':args.scenario == 'rust-test', 'unreviewed_code_executed':False}))


if __name__ == '__main__':
    main()
