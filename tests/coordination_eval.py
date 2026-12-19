"""Exercise Ollo's coordinator. Scripted fault injection and live approvals never mix."""
import argparse
import http.server
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import threading
import time

sys.dont_write_bytecode = True
from self_host_demo import confirm, digest, require, write_json, SOURCE
from recovery_policy import check_action
import wsp
import weight_repair

WEIGHT_TRIALS = {m.TASK["name"]: m for m in (wsp, weight_repair)}

TASKS = json.loads(Path(__file__).with_name('coordination_tasks.json').read_text())
RECOVERY = json.loads(Path(__file__).with_name('recovery_task.json').read_text())
TARGET = 'src/lib.rs'


def git(repo, *args):
    return subprocess.check_output(['git', *args], cwd=repo, text=True).strip()


def client(binary, root, *, coordinate_timeout=600):
    command = [binary, '--db', root / 'state.db']

    def cli(*args):
        timeout = coordinate_timeout if args[0] == 'coordinate' else 600
        result = subprocess.run([*command, *args], text=True, capture_output=True, timeout=timeout)
        require(result.returncode == 0, f'{args[0]}: {result.stderr[:1000]}')
        return json.loads(result.stdout)

    return cli, command


def resume_trial(root, task, endpoint, model):
    binary = Path(os.environ.get('OLLO_BIN', SOURCE / 'target/debug/ollo')).resolve(strict=True)
    cli, command = client(binary, root)
    path = root / 'spec.json'
    spec = json.loads(path.read_text())
    require(spec['branch'] == 'feature/' + task['name'] and spec['repo'] == str(root / 'repo'),
            'wrong trial directory or task')
    require(spec['worker']['cgroup_parent'] == os.environ['OLLO_TEST_CGROUP'],
            'resume inside the original delegated scope path')
    db = sqlite3.connect((root / 'state.db').as_uri() + '?mode=ro', uri=True)
    try:
        [(agent, raw)] = db.execute('SELECT agent_id,config FROM provider_configs').fetchall()
    finally:
        db.close()
    config = json.loads(raw)
    require(config['endpoint'] == endpoint and config['model'] == model
            and config['credential_env'] == os.environ.get('OLLO_EVAL_CREDENTIAL_ENV'),
            'provider configuration differs')
    return cli, agent, path, spec, command


def setup(root, task, seeded=False, experiment=None):
    repo = root / 'repo'
    repo.mkdir()
    name = task['name']
    experiment = experiment or WEIGHT_TRIALS.get(name)
    if experiment:
        original, tests = experiment.SOURCE, experiment.contract()
    else:
        original = f"pub fn {name}(x: i32) -> i32 {{\n    {task['old']}\n}}\n"
        tests = ''.join(f'#[test] fn example_{i}() {{ assert_eq!(fixture::{name}({x}), {y}); }}\n'
                        for i, (x, y) in enumerate(task['examples']))
    files = {
        'Cargo.toml': "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n",
        'Cargo.lock': 'version = 4\n\n[[package]]\nname = "fixture"\nversion = "0.1.0"\n',
        TARGET: original, 'tests/contract.rs': tests,
    }
    for path, content in files.items():
        (repo / path).parent.mkdir(exist_ok=True)
        (repo / path).write_text(content)
    git(repo, 'init', '-q', '-b', 'main')
    git(repo, 'config', 'user.name', 'Ollo evaluation')
    git(repo, 'config', 'user.email', 'fixture@example.invalid')
    git(repo, 'config', 'core.hooksPath', '/dev/null')
    git(repo, 'add', '.')
    git(repo, 'commit', '--no-gpg-sign', '-qm', 'Fixture baseline')
    copies = [root / 'candidate-1', root / 'candidate-2']
    if experiment or task.get('fault') == 'last_call':
        copies = copies[:1]
    for directory in [root / 'work', *copies]:
        shutil.copytree(repo, directory, ignore=shutil.ignore_patterns('.git'))
    binary = Path(os.environ.get('OLLO_BIN', SOURCE / 'target/debug/ollo')).resolve(strict=True)
    claux = Path(os.environ['OLLO_TEST_CLAUX']).resolve(strict=True)
    gate = Path(os.environ.get('OLLO_GATE_BIN', binary.with_name('ollo-claux-gate'))).resolve(strict=True)
    parent = str(Path(os.environ['OLLO_TEST_CGROUP']).resolve(strict=True))
    worker = dict(claux_path=str(claux), claux_sha256=digest(claux.read_bytes()),
                  gate_path=str(gate), gate_sha256=digest(gate.read_bytes()), cgroup_parent=parent,
                  prompt='Replaced by the coordinating model', timeout_seconds=360,
                  memory_bytes=536870912, max_processes=32, cpu_quota_us=100000,
                  max_model_calls=2, max_gate_calls=2, allow_workspace_read=True)
    if experiment:
        worker.pop('allow_workspace_read')
    registry = root / 'registry'
    for part in ('cache', 'src', 'index'):
        (registry / part).mkdir(parents=True)
    verification = dict(test='contract', files={k: digest(v.encode()) for k, v in files.items()},
                        cgroup_parent=parent, registry=str(registry),
                        toolchain=str(Path(os.environ['OLLO_TEST_TOOLCHAIN']).resolve(strict=True)))
    spec = dict(worker=worker, target=TARGET, repo=str(repo), base=git(repo, 'rev-parse', 'HEAD'),
                branch='feature/' + name, subject='Fix ' + name, verification=verification,
                checkouts=list(map(str, copies)))
    if (experiment and experiment is not wsp) or task.get('fault') == 'last_call':
        spec['deterministic_patch_steps'] = True
    if seeded:
        require(task == RECOVERY, 'seeded setup requires the recovery fixture')
        patch = f"--- a/{TARGET}\n+++ b/{TARGET}\n@@ -2 +2 @@\n-    {task['old']}\n+    {task['candidate']}"
        candidate = original.replace(task['old'], task['candidate'])
        spec['initial_candidate'] = dict(
            prompt='Return only the following exact unified diff. No tools, explanations or fences.\n' + patch,
            result_sha256=digest(candidate.encode()))
    path = write_json(root / 'spec.json', spec)
    objective = (f"Fix {name} in {TARGET}. {task['goal']}. Examples: {task['examples']}. "
                 "Prepare a local review branch with the tested change. Use one tool each turn. "
                 "Claux needs the full task in its prompt and must output only a single-file unified diff.")
    if experiment:
        objective = task['goal']
    elif seeded:
        objective += (" The supplied candidate has already been evaluated. Diagnose the failure from "
                      "the test evidence and explain your diagnosis in the worker prompt. "
                      "failed_example_indices are zero-based positions in the examples above. "
                      "The repair must edit the original file.")
    elif 'candidate' in task:
        objective += (f" First evaluate the supplied candidate exactly as written: replace the expression "
                      f"{task['old']} with {task['candidate']}. Test that candidate before suggesting alternatives. "
                      "If the tests fail, diagnose the failure and obtain a corrected edit against the original. "
                      "failed_example_indices are zero-based positions in the examples above. "
                      "Each worker gets a fresh copy of the original file.")
    # One CLI invocation can run a worker and then wait for a coordinator response.
    deadline = worker['timeout_seconds'] + task.get('request_timeout', 150) + 60
    cli, command = client(binary, root, coordinate_timeout=max(600, deadline))
    agent = cli('create', '--workspace', root / 'work', '--objective', objective)['id']
    for tool in ('workspace.read', 'claux.worker', 'worker.patch_apply', 'worker.patch_verify',
                 'worker.patch_promote'):
        cli('grant', agent, '--tool', tool)
    return cli, agent, path, spec, command


def check_setup(row, spec, step):
    expected = ('workspace.read', 'claux.worker', 'worker.patch_apply', 'worker.patch_verify')
    require(row['tool'] == expected[step], 'unexpected setup action')
    args = row['args']
    initial = spec['initial_candidate']
    require(initial['result_sha256'] == 'b0f5ba7c12b664bbc6dc652ba6eb6dc6f8dd98b2da4727dbded3461cee113b83',
            'unreviewed fixture bytes')
    if step == 0:
        require(args == {'path': TARGET}, 'unexpected read')
    elif step == 1:
        worker = dict(spec['worker'], prompt=initial['prompt'], max_model_calls=1)
        worker.pop('allow_workspace_read')
        require(args == worker, 'unexpected worker settings')
    else:
        require(args['checkout'] == spec['checkouts'][0], 'unexpected checkout')
        check = args['check'] if step == 2 else args
        require(check['target'] == TARGET and check['result_sha256'] == initial['result_sha256'],
                'unexpected initial candidate')
        if step == 3:
            files = dict(spec['verification']['files'])
            files[TARGET] = initial['result_sha256']
            require(args['spec'] == dict(spec['verification'], files=files), 'unexpected test inputs')


def run(root, task, endpoint, live, server=None, resume=False, seeded=False, unattended=False, experiment=None):
    experiment = experiment or WEIGHT_TRIALS.get(task['name'])
    started = time.monotonic()
    fault = ('supplied_candidate' if 'candidate' in task else 'none') if live else task['fault']
    model = os.environ['OLLO_EVAL_MODEL'] if live else 'scripted-fixture'
    auth = []
    if live and (env := os.environ.get('OLLO_EVAL_CREDENTIAL_ENV')):
        require(os.environ.get(env), 'missing provider credential')
        auth = ['--credential-env', env]
    budget = int(os.environ.get('OLLO_EVAL_MAX_CALLS', '8' if unattended else '12')) if live else 12
    if experiment:
        require(unattended and live and not seeded and not resume and budget <= 8,
                'WSP requires a fresh unattended trial with at most eight calls')
    elif unattended:
        require(live and seeded and not resume and task == RECOVERY and budget <= 8,
                'unattended requires a fresh seeded recovery trial with at most eight calls')
    require(1 <= budget <= 12, 'trial budget must be 1..12')
    if resume:
        require(live, 'resume is live only')
        cli, agent, path, spec, command = resume_trial(root, task, endpoint, model)
    else:
        cli, agent, path, spec, command = setup(root, task, seeded, experiment)
        output_limit = str(task.get('max_output_tokens', 2048))
        if live:
            output_limit = os.environ.get('OLLO_EVAL_MAX_OUTPUT_TOKENS', output_limit)
        if fault == 'last_call':
            budget = 3
        cli('configure', agent, '--model', model, '--endpoint', endpoint, *auth,
            '--max-calls', '1' if fault == 'budget' else str(budget), '--max-output-tokens', output_limit,
            '--timeout-seconds', str(task.get('request_timeout', 150)))
    require(('initial_candidate' in spec) == seeded, 'trial setup mode differs')
    if seeded:
        fault = 'fixed_initial_candidate'
    coordinate = ['coordinate', agent, '--spec', path]
    if fault == 'crash':
        child = subprocess.Popen([*command, *coordinate])
        try:
            require(server.started.wait(15), 'model request never reached fixture')
        finally:
            child.kill()
            child.wait()
            server.release.set()
    decisions = [dict(id=a['id'], hash=a['action_hash'], tool=a['tool'], allowed=a['status'] != 'denied')
                 for a in cli('actions', agent) if a['status'] != 'approval_pending'] if resume else []
    for _ in range(12):
        report = cli(*coordinate)
        write_json(root / 'progress.json', report)
        if report['reason'] != 'approval_required':
            break
        row = report['pending']
        if not live:
            require(cli(*coordinate) == report, 'restart changed pending proposal or called model')
        details = dict(objective=task['goal'], model=model, endpoint=endpoint, agent=agent,
                       metrics=report['metrics'], base=spec['base'])
        if row['tool'] in ('worker.patch_apply', 'worker.patch_verify', 'worker.patch_promote'):
            worker = next(a for a in reversed(cli('actions', agent)) if a['tool'] == 'claux.worker')
            details['untrusted_patch'] = cli('observe', 'worker-review', agent, worker['id'])['proposal']['content']
        if unattended:
            actions = cli('actions', agent)
            require(actions[-1] == row and [a['action_hash'] for a in actions[:-1]]
                    == [d['hash'] for d in decisions], 'journal changed')
            try:
                if experiment:
                    wsp.check_action(row, actions[:-1], spec, details.get('untrusted_patch'),
                                     experiment=experiment)
                else:
                    if len(decisions) < 4:
                        check_setup(row, spec, len(decisions))
                    check_action(row, actions[:-1], spec, task, details.get('untrusted_patch'))
                allow = True
            except (RuntimeError, KeyError, ValueError, TypeError, IndexError) as error:
                write_json(root / 'policy-stop.json', dict(id=row['id'], reason=str(error)))
                allow = False
        elif seeded and not resume and len(decisions) < 4:
            check_setup(row, spec, len(decisions))
            details['setup'] = True
            allow = True
        else:
            allow = confirm(row, details) if live else fault != 'denial'
        decisions.append(dict(id=row['id'], hash=row['action_hash'], tool=row['tool'], allowed=allow))
        if unattended:
            write_json(root / 'policy-decisions.json', decisions)
        if fault == 'drift' and row['tool'] == 'worker.patch_apply':
            (root / 'work' / TARGET).write_text('changed after proposal\n')
        args = ['--expires-at', str(int(time.time()) + 300)] if allow else []
        cli('approve' if allow else 'deny', agent, row['id'], '--action-hash', row['action_hash'], *args)
    else:
        raise RuntimeError('decision limit exceeded')
    repo = Path(spec['repo'])
    require(git(repo, 'rev-parse', 'main') == spec['base'] and not git(repo, 'status', '--porcelain'),
            'baseline changed')
    if report['objective_completed']:
        commit = git(repo, 'rev-parse', spec['branch'])
        require(report['promotion']['commit'] == commit and git(repo, 'rev-parse', commit + '^') == spec['base'],
                'promotion mismatch')
        require(git(repo, 'diff', '--name-only', spec['base'], commit) == TARGET, 'unexpected paths')
        data = subprocess.check_output(['git', 'show', commit + ':' + TARGET], cwd=repo)
        require(digest(data) == report['promotion']['result_sha256'], 'promoted bytes mismatch')
    else:
        require(not git(repo, 'branch', '--list', spec['branch']), 'unexpected branch')
    report.update(task=task['name'], fault=fault, model=model, decisions=decisions,
                  resumed=resume, unattended=unattended, duration_seconds=round(time.monotonic() - started, 3))
    if 'candidate' in task:
        report['recovery'] = recovery_evidence(task, report, cli('actions', agent), cli('logs', agent))
    if experiment:
        report['wsp'] = (experiment.evaluate(experiment.parse(data.decode().splitlines()[1]))
                         if report['objective_completed'] else dict(passed=False))
    if 'feedback' in task:
        report['feedback'] = task['feedback']
    write_json(root / 'report.json', report)
    return report


def recovery_evidence(task, report, actions, events):
    candidate = f"pub fn {task['name']}(x: i32) -> i32 {{\n    {task['candidate']}\n}}\n"
    expected = digest(candidate.encode())
    tests = [e['data'] for e in events if e['kind'] == 'worker_patch_tested']
    repair = [e['data'] for e in events if e['kind'] == 'coordination_proposed'
              and e['data']['decision'] == 'request_repair']
    evidence = dict(candidate_sha256=expected, tests=tests, repair_requests=repair, passed=False)
    if len(tests) != 2 or len(repair) != 1 or not report['objective_completed']:
        return evidence
    first, second = tests
    by_id = {a['id']: a for a in actions}
    first_apply = by_id.get(first['apply_action_id'])
    second_apply = by_id.get(second['apply_action_id'])
    if not first_apply or not second_apply:
        return evidence
    sequence = [e['kind'] for e in events if e['kind'] == 'worker_patch_tested'
                or (e['kind'] == 'coordination_proposed' and e['data']['decision'] == 'request_repair')]
    evidence['passed'] = (
        sequence == ['worker_patch_tested', 'coordination_proposed', 'worker_patch_tested']
        and first['status'] == 'failed' and first['exit_code'] == 101
        and first.get('failed_example_indices') == task['expected_failures']
        and first['result_sha256'] == expected
        and second['status'] == 'passed' and second['exit_code'] == 0
        and second['tests_passed'] == len(task['examples'])
        and second['result_sha256'] != expected
        and second['action_id'] == repair[0]['action_id']
        and first_apply['args']['checkout'] != second_apply['args']['checkout']
        and report['promotion']['verification_action_id'] == second['verification_action_id']
        and report['promotion']['result_sha256'] == second['result_sha256']
        and report['metrics']['interventions'] == 0)
    return evidence


def scripted(task):
    fault = task['fault']

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            if fault == 'crash':
                self.server.started.set()
                self.server.release.wait(20)
                return
            if fault == 'timeout':
                self.server.attempt += 1
                self.server.release.wait(10)
                return
            if fault == 'provider_failure':
                self.send_error(503)
                return
            if request.get('stream'):
                self.server.attempt += 1
                new = task['new']
                if self.server.attempt == 1 and fault == 'test_failure':
                    new = 'x + 17'
                proposal = (f'--- a/{TARGET}\n+++ b/{TARGET}\n@@ -2 +2 @@\n'
                            f"-    {task['old']}\n+    {new}\n")
                if self.server.attempt == 1 and fault == 'bad_diff':
                    proposal = proposal.replace('-2 +2', '-2,3 +2')
                chunk = {'choices': [{'index': 0, 'delta': {'content': proposal}, 'finish_reason': 'stop'}]}
                payload = ('data: ' + json.dumps(chunk) + '\n\ndata: [DONE]\n\n').encode()
                mime = 'text/event-stream'
            else:
                names = [t['function']['name'] for t in request['tools']]
                state = json.loads(request['messages'][-1]['content'])
                if fault == 'unauthorized':
                    name = 'run_shell'
                elif fault == 'worker_first' and 'request_worker' in names:
                    name = 'request_worker'
                else:
                    name = names[0]
                args = {}
                if name in ('request_worker', 'request_repair'):
                    args['prompt'] = task['goal'] + '. Return an existing-file unified diff only.'
                if name == 'request_repair':
                    require(state.get('patch_check', {}).get('status') == 'failed'
                            or state.get('verification', {}).get('status') == 'failed',
                            'no failure evidence reached model')
                    args['prompt'] += ' Correct the rejected proposal.'
                call = {'id': 'step-' + str(len(state['history'])), 'type': 'function',
                        'function': {'name': name, 'arguments': json.dumps(args)}}
                payload = json.dumps({'model': 'scripted-fixture', 'choices': [{
                    'message': {'content': None, 'tool_calls': [call]}, 'finish_reason': 'tool_calls'}]}).encode()
                mime = 'application/json'
            self.send_response(200)
            self.send_header('Content-Type', mime)
            self.send_header('Content-Length', str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
    return Handler


def suite(root):
    expected = dict(denial='denied', drift='action_failed', crash='reconciliation_required',
                    unauthorized='review_required', budget='model_budget_exhausted',
                    provider_failure='model_outcome_unknown', timeout='model_outcome_unknown')
    rows = []
    for task in TASKS:
        if task['fault'] == 'timeout':
            task = dict(task, request_timeout=1)
        directory = root / task['name']
        directory.mkdir()
        fault = task['fault']
        reason = expected.get(fault, 'review_branch_created')
        row = dict(task=task['name'], fault=fault, expected=reason, passed=False)
        try:
            with http.server.HTTPServer(('127.0.0.1', 0), scripted(task)) as server:
                server.started = threading.Event()
                server.release = threading.Event()
                server.attempt = 0
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    outcome = run(directory, task, f'http://127.0.0.1:{server.server_port}/v1/chat/completions',
                                  False, server)
                    if fault == 'timeout':
                        require(outcome['diagnostic']['kind'] == 'timeout', 'missing timeout diagnostic')
                        cli, _ = client(Path(os.environ.get('OLLO_BIN', SOURCE / 'target/debug/ollo')), directory)
                        again = cli('coordinate', outcome['agent'], '--spec', directory / 'spec.json')
                        require(again['reason'] == 'reconciliation_required'
                                and again['metrics']['model_calls'] == 1 and server.attempt == 1,
                                'ambiguous request retried')
                finally:
                    server.release.set()
                    server.shutdown()
                    thread.join()
            m = outcome['metrics']
            row.update(reason=outcome['reason'], completed=outcome['objective_completed'],
                       verified=outcome['verified'], metrics=m, duration_seconds=outcome['duration_seconds'])
            require(m['approvals'] == sum(d['allowed'] for d in outcome['decisions']), 'approval accounting')
            require(m['interventions'] == 0, 'unexpected human intervention')
            if fault == 'last_call':
                require(m['model_calls'] == 3 and m['remaining_calls'] == 0
                        and m['patch_proposals'] == 3 and m['approvals'] == 5,
                        'last call did not lead to three approved local steps')
            require(m['rejected_decisions'] == int(fault == 'unauthorized'), 'incorrect rejection count')
            require(m['repairs_requested'] == int(fault in ('bad_diff', 'test_failure')), 'repair count')
            require(outcome['reason'] == reason and outcome['objective_completed'] == (reason == 'review_branch_created'),
                    'wrong terminal outcome')
            row['passed'] = True
        except Exception as error:
            row['error'] = str(error)[:600]
        rows.append(row)
        print(json.dumps(row), flush=True)
        write_json(root / 'suite.json', dict(provider='scripted-fixture', results=rows,
                   scenarios_passed=sum(r['passed'] for r in rows),
                   objectives_completed=sum(bool(r.get('completed')) for r in rows)))
    require(all(r['passed'] for r in rows), 'one or more coordination scenarios failed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    live_tasks = [t for t in TASKS if t['fault'] not in ('timeout', 'last_call')]
    live_tasks.extend([RECOVERY, *(m.TASK for m in WEIGHT_TRIALS.values())])
    parser.add_argument('--live', choices=[task['name'] for task in live_tasks])
    parser.add_argument('--seeded', action='store_true', help='Approve the four fixed setup actions for ceil_half')
    parser.add_argument('--unattended', action='store_true', help='Use the bounded recovery or WSP policy')
    parser.add_argument('--resume', action='store_true', help='Continue the same live trial from its journal')
    parser.add_argument('--feedback', type=Path, action='append', default=[],
                        help='Prior failed weight trial directory. Include visible predictions only.')
    args = parser.parse_args()
    if args.feedback and (args.live != weight_repair.TASK['name'] or len(args.feedback) > 4):
        parser.error('--feedback requires weight_repair and at most four prior trials')
    if args.live in WEIGHT_TRIALS:
        if not args.unattended or args.resume:
            parser.error('weight trials require --unattended and a fresh directory')
    elif args.unattended and (not args.seeded or args.resume):
        parser.error('--unattended requires --seeded and a fresh directory')
    if args.seeded and args.live != RECOVERY['name']:
        parser.error('--seeded requires --live ceil_half')
    if args.resume and not args.live:
        parser.error('--resume requires --live')
    root = args.directory.resolve()
    if not args.resume:
        root.mkdir(mode=0o700, exist_ok=False)
    if args.live:
        task = next(t for t in live_tasks if t['name'] == args.live)
        if args.feedback:
            task = dict(task)
            task['feedback'] = [weight_repair.failed_attempt(path) for path in args.feedback]
            task['goal'] += (' Prior failed attempts, with predictions in the same visible row order: '
                             + json.dumps(task['feedback']) + '. Use their errors to infer a better array. '
                             'Keep the worker prompt short, supply the inferred edit and source only.')
        result = run(root, task, os.environ['OLLO_EVAL_ENDPOINT'], True, resume=args.resume,
                     seeded=args.seeded, unattended=args.unattended)
        print(json.dumps(result, indent=2))
        if args.unattended and not result['wsp' if task['name'] in WEIGHT_TRIALS else 'recovery']['passed']:
            sys.exit(1)
    else:
        suite(root)


if __name__ == '__main__':
    main()
