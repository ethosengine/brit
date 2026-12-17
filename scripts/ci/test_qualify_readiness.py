"""Readiness must survive incomplete, stale and misleadingly green CI evidence."""
import copy
import json
from pathlib import Path
import re
import unittest

import qualify_readiness as readiness


class ReadinessTests(unittest.TestCase):
    def setUp(self):
        self.contract = json.loads(readiness.DEFAULT_CONTRACT.read_text())
        self.sha = 'a' * 40
        self.run = {'id': 42, 'run_attempt': 2, 'head_sha': self.sha,
                    'repository': {'full_name': 'ethosengine/brit'},
                    'path': '.github/workflows/ci.yml', 'status': 'completed'}
        self.jobs = {'jobs': [
            {'id': n, 'name': leg['name'], 'run_id': 42, 'run_attempt': 2,
             'head_sha': self.sha, 'status': 'completed', 'conclusion': 'success',
             'steps': [{'name': s, 'status': 'completed', 'conclusion': 'success'} for s in leg['steps']]}
            for n, leg in enumerate(self.contract['milestones']['inherited-ci']['required'], 1)]}
        self.jobs['total_count'] = len(self.jobs['jobs'])

    def result(self, milestone='inherited-ci'):
        return readiness.qualify(self.contract, milestone, self.sha, self.run, self.jobs)

    def test_complete_exact_evidence_and_paginated_input(self):
        self.assertTrue(self.result()['qualified'])
        rows = self.jobs['jobs']
        self.jobs = [{'total_count': len(rows), 'jobs': rows[:4]},
                     {'total_count': len(rows), 'jobs': rows[4:]}]
        self.assertTrue(self.result()['qualified'])

    def test_required_jobs_reject_every_non_success_state(self):
        for state in ('failure', 'cancelled', 'skipped', 'neutral', None, 'timed_out'):
            with self.subTest(state=state):
                self.jobs['jobs'][0]['conclusion'] = state
                self.assertFalse(self.result()['qualified'])

    def test_required_leg_missing_even_with_green_aggregate(self):
        self.jobs['jobs'][0]['name'] = 'Tests pass'
        self.assertFalse(self.result()['qualified'])

    def test_wrong_run_attempt_revision_repository_and_workflow(self):
        for field, value in [('id', 43), ('run_attempt', 1), ('head_sha', 'b'*40),
                             ('repository', {'full_name': 'other/repo'}), ('path', 'other.yml'),
                             ('status', 'in_progress')]:
            with self.subTest(field=field):
                previous = self.run[field]
                self.run[field] = value
                self.assertFalse(self.result()['qualified'])
                self.run[field] = previous

    def test_job_from_other_attempt_or_revision_cannot_be_mixed(self):
        for field, value in [('run_id', 41), ('run_attempt', 1), ('head_sha', 'b'*40)]:
            previous = self.jobs['jobs'][0][field]
            self.jobs['jobs'][0][field] = value
            self.assertFalse(self.result()['qualified'])
            self.jobs['jobs'][0][field] = previous

    def test_skipped_journey_step_is_not_proven_by_job_success(self):
        journey = next(j for j in self.jobs['jobs'] if j['name'] == 'test-journey')
        journey['steps'][0]['conclusion'] = 'skipped'
        self.assertFalse(self.result()['qualified'])

    def test_truncated_and_duplicate_pages_refused(self):
        with self.assertRaises(ValueError):
            readiness.job_rows({'total_count': 999, 'jobs': self.jobs['jobs']})
        duplicate = copy.deepcopy(self.jobs['jobs'][0])
        self.jobs['jobs'].append(duplicate)
        self.jobs['total_count'] += 1
        with self.assertRaises(ValueError):
            self.result()

    def test_unwired_markers_cannot_qualify_from_ci(self):
        for marker in ('native-daily-driver', 'git-compatibility'):
            self.assertFalse(self.result(marker)['qualified'])

    def test_installed_release_requires_its_own_exact_workflow_and_steps(self):
        marker = self.contract['milestones']['installed-unix']
        self.run['path'] = marker['workflow']
        self.jobs = {'jobs': [
            {'id': n, 'name': leg['name'], 'run_id': 42, 'run_attempt': 2,
             'head_sha': self.sha, 'status': 'completed', 'conclusion': 'success',
             'steps': [{'name': step, 'status': 'completed', 'conclusion': 'success'}
                       for step in leg['steps']]}
            for n, leg in enumerate(marker['required'], 1)]}
        self.jobs['total_count'] = len(self.jobs['jobs'])
        result = self.result('installed-unix')
        self.assertTrue(result['qualified'])
        self.assertEqual(result['evidence_scope'], 'automated-installed-fixture')
        self.assertFalse(result['establishes_human_acceptance'])
        self.run['path'] = self.contract['workflow']
        self.assertFalse(self.result('installed-unix')['qualified'])
        self.run['path'] = marker['workflow']
        self.jobs['jobs'][1]['steps'][-1]['conclusion'] = 'skipped'
        self.assertFalse(self.result('installed-unix')['qualified'])

    def test_human_acceptance_cannot_be_synthesized_by_wiring_a_ci_marker(self):
        marker = self.contract['milestones']['native-daily-driver']
        marker['status'] = 'wired'
        marker['required'] = self.contract['milestones']['inherited-ci']['required']
        result = self.result('native-daily-driver')
        self.assertFalse(result['qualified'])
        self.assertFalse(result['establishes_human_acceptance'])
        self.assertIn('human operation', result['issues'][0])

    def test_installed_contract_steps_exist_on_each_unix_release_target(self):
        marker = self.contract['milestones']['installed-unix']
        workflow = (Path(__file__).resolve().parents[2] / marker['workflow']).read_text()
        for leg in marker['required']:
            for step in leg['steps']:
                self.assertIn('- name: ' + step, workflow)
            if leg['job'] == 'build':
                self.assertIn('target: ' + leg['name'].split('(', 1)[1].rstrip(')'), workflow)
        self.assertIn("if: runner.os != 'Windows'", workflow)
        self.assertIn('--test daily_driver', workflow)

    def test_contract_tracks_blocking_jobs_and_real_step_selectors(self):
        workflow = (Path(__file__).resolve().parents[2] / '.github/workflows/ci.yml').read_text()
        jobs = workflow.split('\njobs:\n', 1)[1]
        blocks = dict(re.findall(r'^  ([a-z][\w-]*):\n(.*?)(?=^  [a-z][\w-]*:|\Z)', jobs, re.M | re.S))
        needs_block = blocks['tests-pass'].split('    needs:\n', 1)[1].split('\n    if:', 1)[0]
        blocking = set(re.findall(r'^      - ([\w-]+)$', needs_block, re.M))
        marker = self.contract['milestones']['inherited-ci']
        required = marker['required']
        self.assertEqual(blocking, {leg['job'] for leg in required})
        # A job gates Tests pass or the contract says why it does not; nothing is left undecided.
        excluded = {name for kind in ('deferred', 'disabled') for name in marker[kind] if '@' not in name}
        self.assertFalse(blocking & excluded)
        self.assertEqual(set(blocks), blocking | excluded | {'tests-pass'})
        for leg in required:
            name_line = re.search(r'^    name: (.+)$', blocks[leg['job']], re.M)
            display = name_line.group(1) if name_line else leg['job']
            if display == '${{ matrix.id }}':
                # The scheduler names planned jobs; the contract selects them by that name.
                self.assertRegex(leg['name'], r'^[a-z0-9-]+@[a-z0-9_-]+$')
                self.assertEqual(leg['steps'], ['Run the selected checks'])
            else:
                self.assertEqual(display, leg['name'])
            for step in leg['steps']:
                self.assertIn('- name: ' + step, blocks[leg['job']])
        self.assertIn("contains(needs.*.result, 'skipped')", blocks['tests-pass'])
        self.assertIn('continue-on-error: ${{ !matrix.blocking }}', blocks['run'])
        self.assertIn('steps.contract.outputs.matrix', blocks['plan'])
        # Deferred planned jobs run in their own job, which Tests pass does not wait for. It
        # carries a verbatim copy of run's permissions, environment and steps (zizmor cannot
        # audit YAML aliases), checked here so the two cannot drift, and it is skipped when
        # the plan has none (GitHub refuses an empty matrix).
        self.assertIn('steps.contract.outputs.deferred', blocks['plan'])
        self.assertIn('fromJSON(needs.plan.outputs.matrix)', blocks['run'])
        deferred_job = blocks['run-deferred']
        self.assertNotIn('run-deferred', blocking)
        self.assertIn('run-deferred', marker['deferred'])
        self.assertIn("needs.plan.outputs.deferred != ''", deferred_job)
        self.assertIn('fromJSON(needs.plan.outputs.deferred)', deferred_job)
        self.assertIn('continue-on-error: ${{ !matrix.blocking }}', deferred_job)
        # The hosted runner owns Rust and Docker. Only the selected checks enter Debian.
        for job in (blocks['run'], deferred_job):
            self.assertNotIn('\n    container:', job)
            self.assertNotIn('Install container prerequisites', job)
            self.assertEqual(job.count('bash tests/it/qa/run-32-bit.sh'), 1)
        def shared(block):
            body = block.split('\n    permissions:\n', 1)[1]
            return re.sub(r'(?:\n  #[^\n]*|\n)*\Z', '', body)
        self.assertNotIn('&qa-', workflow)
        self.assertNotIn('*qa-', workflow)
        self.assertEqual(shared(blocks['run']), shared(deferred_job))
        for planned, job in marker['replaced'].items():
            self.assertIn('@', planned)
            self.assertIn(job, blocking, f'{planned} is replaced by a job that does not gate')


if __name__ == '__main__':
    unittest.main()
