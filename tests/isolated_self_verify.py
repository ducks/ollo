"""Opt-in isolated Rust verification of bounded self-hosting evaluation patches.

This is an evaluation fixture, not a general-purpose command sandbox. The
designed-test scenario compiles untrusted test code only inside the sandbox.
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
import signal
import threading
import subprocess
import sys
import tarfile
import tempfile

sys.dont_write_bytecode = True
from self_patch_smoke import verify_patch
from self_code_fixture import TARGET, fixture_patch, verify_code_patch, parse_designed_test_patch


def run_bounded(command):
    """Drain output with a fixed memory cap, and kill the sandbox on timeout."""
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
    outputs = [bytearray(), bytearray()]
    truncated = [False, False]
    def drain(stream, index):
        while chunk := stream.read(8192):
            remaining = 1024 * 1024 - len(outputs[index])
            outputs[index].extend(chunk[:max(0, remaining)])
            if len(chunk) > remaining:
                truncated[index] = True
    threads = [threading.Thread(target=drain, args=(stream, i), daemon=True)
               for i, stream in enumerate((process.stdout, process.stderr))]
    for thread in threads:
        thread.start()
    try:
        process.wait(timeout=300)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        raise RuntimeError('isolated test timed out')
    for thread in threads:
        thread.join(timeout=5)
    if any(thread.is_alive() for thread in threads) or any(truncated):
        raise RuntimeError('isolated test output exceeded limits or did not close')
    return subprocess.CompletedProcess(command, process.returncode,
                                       outputs[0].decode('utf-8', 'replace'),
                                       outputs[1].decode('utf-8', 'replace'))


def with_fresh_build(command, old_build, new_build):
    """Replace exactly the disposable build mount, failing closed on ambiguity."""
    matches = [i for i in range(1, len(command) - 1)
               if command[i - 1] == '--bind' and command[i] == str(old_build)
               and command[i + 1] == '/build']
    if len(matches) != 1 or old_build == new_build:
        raise RuntimeError('cannot safely replace build mount')
    updated = command.copy()
    updated[matches[0]] = str(new_build)
    return updated


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--patch', type=Path, help='candidate patch; defaults to a scripted fixture')
    parser.add_argument('--scenario', choices=('manifest', 'rust-test', 'designed-test'), default='manifest')
    args = parser.parse_args()
    if sys.platform != 'linux':
        raise SystemExit('SKIP: requires Linux and Bubblewrap')
    if args.scenario == 'designed-test' and not args.patch:
        raise RuntimeError('designed-test requires a candidate patch')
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
            if args.scenario == 'designed-test':
                candidate = parse_designed_test_patch(patch)
            else:
                verify_code_patch(patch, verify)
                candidate = (verify / TARGET).read_bytes()
            if (checkout / TARGET).exists():
                raise RuntimeError('fixture target already exists in committed checkout')
            (checkout / TARGET).write_bytes(candidate)
            test_target = 'ollo_self_host'
        build = root / 'baseline-build'
        build.mkdir()
        command = [
            '/usr/bin/bwrap', '--unshare-all', '--die-with-parent', '--new-session',
            '--cap-drop', 'ALL', '--clearenv', '--setenv', 'HOME', '/tmp',
            '--setenv', 'PATH', '/toolchain/bin:/usr/bin', '--setenv', 'CARGO_HOME', '/cargo',
            '--setenv', 'CARGO_BUILD_JOBS', '2',
            '--setenv', 'CARGO_NET_OFFLINE', 'true', '--setenv', 'CARGO_TARGET_DIR', '/build/target',
            '--ro-bind', '/usr', '/usr', '--symlink', 'usr/lib', '/lib',
            '--symlink', 'usr/lib', '/lib64', '--symlink', 'usr/bin', '/bin',
            '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp', '--tmpfs', '/cargo',
            '--dir', '/cargo/registry', '--ro-bind', str(toolchain), '/toolchain',
            '--ro-bind', str(checkout), '/work', '--bind', str(build), '/build', '--chdir', '/work',
        ]
        for path in registry_parts:
            command += ['--ro-bind', str(path), '/cargo/registry/' + path.name]
        command += ['--', '/toolchain/bin/cargo', 'test', '--offline', '--locked', '--test', test_target]
        # This tests the checked fixture only. A failure or timeout is not a pass.
        result = run_bounded(command)
        if result.returncode:
            raise RuntimeError('isolated test failed: ' + result.stderr[-4000:])
        summary = re.search(r'test result: ok\. (\d+) passed; 0 failed;', result.stdout)
        if summary is None or int(summary.group(1)) == 0:
            raise RuntimeError('test process exited without any passing tests')
        passing_tests = set(re.findall(r'^test (.+) \.\.\. ok$', result.stdout, re.MULTILINE))
        if len(passing_tests) != int(summary.group(1)):
            raise RuntimeError('could not identify every passing test')
        negative_control = None
        if args.scenario in ('rust-test', 'designed-test'):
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
            # Generated code can write to the build directory. Give the mutant a
            # fresh build, so state left by the first run cannot affect it.
            mutant_build = root / 'mutant-build'
            mutant_build.mkdir()
            mutant_command = with_fresh_build(command, build, mutant_build)
            mutant = run_bounded(mutant_command)
            failed = re.findall(r'^test (.+) \.\.\. FAILED$', mutant.stdout, re.MULTILINE)
            failed_summary = re.search(r'test result: FAILED\. \d+ passed; (\d+) failed;', mutant.stdout)
            if (mutant.returncode != 101 or not failed or not failed_summary
                    or int(failed_summary.group(1)) != len(failed)
                    or not set(failed).issubset(passing_tests)):
                raise RuntimeError('negative control did not fail a test: ' + (mutant.stdout + mutant.stderr)[-2000:])
            negative_control = {'status':'detected', 'tests':failed, 'exit_code':mutant.returncode, 'fresh_build':True}
        if (source / 'Cargo.toml').read_bytes() != original:
            raise RuntimeError('source manifest changed during verification')
        if (source / 'src/provider.rs').read_bytes() != source_provider_before:
            raise RuntimeError('source provider changed during verification')
        print(json.dumps({'status':'passed', 'scenario':args.scenario, 'checks':['bounded candidate patch', 'network-isolated Bubblewrap', f'cargo test --offline --locked --test {test_target}', 'source files unchanged'], 'tests_passed':int(summary.group(1)), 'negative_control':negative_control, 'fixture_code_executed':args.scenario == 'rust-test', 'unreviewed_code_executed':args.scenario == 'designed-test'}))


if __name__ == '__main__':
    main()
