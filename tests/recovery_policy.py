"""Approval checks for one fresh, seeded recovery fixture."""
import json
import re

from self_host_demo import digest, require


STEPS = ('workspace.read', 'claux.worker', 'worker.patch_apply', 'worker.patch_verify',
         'claux.worker', 'worker.patch_apply', 'worker.patch_verify', 'worker.patch_promote')


def repair_digest(original, patch, old):
    # Reconstruct the only edit this policy permits independently of the runtime.
    additions = [line[1:] for line in patch.splitlines() if line.startswith('+')
                 and not line.startswith('+++ ')]
    require(len(additions) == 1 and re.fullmatch(r'    [x0-9 ()+*/%&|^<>-]{1,120}', additions[0]),
            'expected one arithmetic expression')
    require(original.count('    ' + old + '\n') == 1, 'unexpected baseline')
    return digest(original.replace('    ' + old + '\n', additions[0] + '\n').encode())


def check_action(row, history, spec, task, patch):
    """Raise before issuing an approval if a proposal falls outside the policy."""
    step = len(history)
    require(step < len(STEPS) and row['tool'] == STEPS[step]
            and row['status'] == 'approval_pending', 'unexpected action')
    for i, action in enumerate(history):
        require(action['tool'] == STEPS[i] and action['status'] ==
                ('failed_known' if i == 3 else 'succeeded'), 'unexpected history')
    args = row['args']
    target = spec['target']
    base = spec['verification']['files'][target]
    seed = spec['initial_candidate']['result_sha256']
    if step < 2:
        return  # check_setup checks the exact read and initial worker.
    previous = history[-1]
    if step == 4:
        failure = json.loads(previous['outcome'])
        require(failure['source'] == 'runtime' and failure['status'] == 'failed'
                and failure['exit_code'] == 101 and failure['result_sha256'] == seed
                and failure['verification_action_id'] == previous['id']
                and failure['failed_example_indices'] == task['expected_failures'],
                'unexpected test failure')
        require(args == dict(spec['worker'], prompt=args['prompt'])
                and 0 < len(args['prompt'].strip()) <= 8192, 'worker settings changed')
    elif step in (2, 5):
        check = args['check']
        expected = seed
        if step == 5:
            original = json.loads(history[0]['outcome'])['content']
            require(digest(original.encode()) == base, 'changed baseline')
            expected = repair_digest(original, patch, task['old'])
            require(expected not in (base, seed), 'unchanged repair')
        require(args['checkout'] == spec['checkouts'][int(step == 5)]
                and check['source'] == 'runtime' and check['status'] == 'passed'
                and check['target'] == target and check['base_sha256'] == base
                and check['base_action_id'] == history[0]['id']
                and check['action_id'] == previous['id'] and check['action_hash'] == previous['action_hash']
                and check['result_sha256'] == expected, 'unexpected edit')
    else:
        check_verification_or_promotion(row, history, spec, task)


def check_verification_or_promotion(row, history, spec, task):
    args = row['args']
    previous = history[-1]
    target = spec['target']
    base = spec['verification']['files'][target]
    if row['tool'] == 'worker.patch_verify':
        applied = previous['args']
        result = applied['check']['result_sha256']
        files = dict(spec['verification']['files'])
        files[target] = result
        require(args == dict(apply_action_id=previous['id'], apply_hash=previous['action_hash'],
                             worker_action_id=history[-2]['id'], profile='cargo_integration.v1',
                             checkout=applied['checkout'], device=applied['device'], inode=applied['inode'],
                             target=target, result_sha256=result, spec=dict(spec['verification'], files=files),
                             cgroup_parent=spec['verification']['cgroup_parent']), 'unexpected test request')
    else:
        require(row['tool'] == 'worker.patch_promote', 'unexpected tool')
        result = json.loads(previous['outcome'])
        require(args['repo'] == spec['repo'] and args['base'] == spec['base']
                and args['branch'] == spec['branch'] == 'feature/' + task['name']
                and args['subject'] == spec['subject'] and args['target'] == target
                and args['base_sha256'] == base and args['verification_hash'] == previous['action_hash']
                and args['proposal_sha256'] == history[-2]['args']['check']['proposal_sha256']
                and args['report'] == result and result['source'] == 'runtime'
                and result['verification_action_id'] == previous['id']
                and result['apply_action_id'] == history[-2]['id']
                and result['action_id'] == history[-3]['id']
                and result['result_sha256'] == previous['args']['result_sha256']
                and result['status'] == 'passed' and result['exit_code'] == 0
                and result['tests_passed'] == len(task['examples']), 'unverified promotion')
