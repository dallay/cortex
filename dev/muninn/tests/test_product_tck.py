"""El runner TCK rechaza informes incompletos o inconsistentes."""
import sys
from pathlib import Path
import unittest
from tempfile import TemporaryDirectory
from contextlib import contextmanager
from types import SimpleNamespace
from unittest.mock import Mock

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
import product_tck_report


def report(nodeids, *, outcomes=None, summary=None, exitcode=0):
    outcomes = outcomes or ['passed'] * len(nodeids)
    tests = []
    for nodeid, outcome in zip(nodeids, outcomes, strict=True):
        tests.append({
            'nodeid': nodeid,
            'outcome': outcome,
            'setup': {'outcome': 'passed'},
            'call': {'outcome': 'passed' if outcome == 'passed' else outcome},
            'teardown': {'outcome': 'passed'},
        })
    return {
        'exitcode': exitcode,
        'tests': tests,
        'summary': summary or {'passed': len(nodeids), 'total': len(nodeids)},
    }


class ProductTckValidationTests(unittest.TestCase):
    def assert_rejected(self, expected, result, code=0):
        with self.assertRaises(ValueError):
            product_tck_report.validate_profile_result(expected, code, result)

    def test_profile_receipt_partitions_collection_and_preserves_selected_outcomes(self):
        collected = [
            {'nodeid': 'case-a', 'markers': ['bronze']},
            {'nodeid': 'case-b', 'markers': []},
            {'nodeid': 'case-c', 'markers': ['silver']},
        ]
        pytest_tests = report(['case-a', 'case-c'], outcomes=['passed', 'failed'])['tests']

        receipt = product_tck_report.build_profile_receipt(
            collected, {'case-a', 'case-c'}, pytest_tests,
        )

        self.assertEqual(receipt['collected_ids'], ['case-a', 'case-b', 'case-c'])
        self.assertEqual(receipt['selected_ids'], ['case-a', 'case-c'])
        self.assertEqual(receipt['excluded'], [
            {'nodeid': 'case-b', 'reason': 'not_selected_by_profile'},
        ])
        self.assertEqual(receipt['outcomes'], [
            {'nodeid': 'case-a', 'outcome': 'passed'},
            {'nodeid': 'case-c', 'outcome': 'failed'},
        ])
        selected_ids = set(receipt['selected_ids'])
        excluded_ids = {item['nodeid'] for item in receipt['excluded']}
        collected_ids = set(receipt['collected_ids'])
        self.assertFalse(selected_ids & excluded_ids)
        self.assertEqual(selected_ids | excluded_ids, collected_ids)
        self.assertEqual(selected_ids, {item['nodeid'] for item in receipt['outcomes']})

    def test_profile_receipt_rejects_duplicate_collection_and_uncollected_selection(self):
        item = {'nodeid': 'case-a', 'markers': []}
        with self.assertRaisesRegex(ValueError, 'duplicate_collected_nodeid'):
            product_tck_report.build_profile_receipt([item, item], {'case-a'}, [])
        with self.assertRaisesRegex(ValueError, 'selected_nodeid_not_collected'):
            product_tck_report.build_profile_receipt([item], {'case-b'}, [])

    def test_accepts_exact_complete_success_report(self):
        expected = {'case-a', 'case-b'}
        product_tck_report.validate_profile_result(expected, 0, report(sorted(expected)))

    def test_rejects_empty_expected_profile(self):
        self.assert_rejected(set(), report([]))

    def test_rejects_partial_report(self):
        self.assert_rejected({'case-a', 'case-b'}, report(['case-a']))

    def test_rejects_nonzero_process_or_report_exit(self):
        expected = {'case-a'}
        self.assert_rejected(expected, report(['case-a']), code=1)
        self.assert_rejected(expected, report(['case-a'], exitcode=1))

    def test_rejects_duplicate_and_unexpected_node_ids(self):
        expected = {'case-a', 'case-b'}
        self.assert_rejected(expected, report(['case-a', 'case-a']))
        self.assert_rejected(expected, report(['case-a', 'case-c']))

    def test_rejects_nonpassing_test_or_phase(self):
        self.assert_rejected({'case-a'}, report(['case-a'], outcomes=['failed']))
        broken = report(['case-a'])
        broken['tests'][0]['teardown']['outcome'] = 'failed'
        self.assert_rejected({'case-a'}, broken)

    def test_rejects_summary_counts_that_disagree_with_records(self):
        self.assert_rejected({'case-a'}, report(['case-a'], summary={'passed': 1, 'total': 2}))
        self.assert_rejected({'case-a'}, report(['case-a'], summary={
            'passed': 1, 'total': 1, 'failed': 1,
        }))


class ProductTckTransportTests(unittest.TestCase):
    def test_parent_provisions_only_selected_owners_and_cleans_up_on_failure(self):
        from product_tck_transport import CASE_OWNERS, bridge_for_case, profile_connections

        events = []
        selected, unselected = list(CASE_OWNERS)[:2]
        default = SimpleNamespace(url='http://127.0.0.1:8000',
                                  owner_token='default-owner', admin_token='default-admin')

        @contextmanager
        def peer(owner):
            events.append(('start', owner))
            try:
                yield SimpleNamespace(url='http://127.0.0.1:8001',
                                      owner_token='scoped-owner', admin_token='scoped-admin')
            finally:
                events.append(('stop', owner))

        with self.assertRaisesRegex(RuntimeError, 'profile failure'):
            with profile_connections(default, {selected, 'v1/test_other.py::test_case'}, peer) as encoded:
                self.assertEqual(bridge_for_case(encoded, selected)[1], 'scoped-owner')
                self.assertEqual(bridge_for_case(encoded, 'v1/test_other.py::test_case')[1],
                                 'default-owner')
                with self.assertRaisesRegex(KeyError, 'fixture owner'):
                    bridge_for_case(encoded, unselected)
                self.assertNotIn('binary', encoded)
                Mock(side_effect=RuntimeError('profile failure'))()
        self.assertEqual(events, [('start', CASE_OWNERS[selected]), ('stop', CASE_OWNERS[selected])])

    def test_child_rejects_non_loopback_connection(self):
        from product_tck_transport import bridge_for_case

        document = '{"default":["http://example.test:8000","owner","admin"],"scoped":{}}'
        with self.assertRaisesRegex(ValueError, 'loopback'):
            bridge_for_case(document, 'v1/test_other.py::test_case')


class ProductTckProcessTests(unittest.TestCase):
    def test_pytest_writes_to_a_fresh_private_directory_and_parent_publishes(self):
        from product_tck_process import run_profile

        commands = []
        def child(argv, *, cwd, env, stdout, stderr):
            commands.append((argv, cwd))
            self.assertEqual(env, {'FIXTURE': 'local'})
            self.assertIs(stdout, stderr)
            Path(cwd, 'tck-report.json').write_text('{"tests":[]}', encoding='utf-8')
            return SimpleNamespace(returncode=2)

        with TemporaryDirectory() as output:
            report = Path(output, 'host-selected-report.json')
            with report.with_suffix('.log').open('w') as log:
                for _ in range(2):
                    self.assertEqual(run_profile(['python', '-m', 'pytest'], ['case'], report,
                                                 {'FIXTURE': 'local'}, log, child=child), 2)
            self.assertEqual(report.read_text(), '{"tests":[]}')
            self.assertNotEqual(commands[0][1], commands[1][1])
            for argv, cwd in commands:
                self.assertIn('--json-report-file=tck-report.json', argv)
                self.assertNotIn(str(report), ' '.join(argv))
                self.assertFalse(Path(cwd).exists())

    def test_missing_child_report_fails_without_publishing(self):
        from product_tck_process import run_profile

        with TemporaryDirectory() as output:
            report = Path(output, 'missing.json')
            with report.with_suffix('.log').open('w') as log:
                with self.assertRaisesRegex(RuntimeError, 'did not emit'):
                    run_profile(['python', '-m', 'pytest'], ['case'], report, {}, log,
                                child=Mock(return_value=SimpleNamespace(returncode=1)))
            self.assertFalse(report.exists())


if __name__ == '__main__':
    unittest.main()
