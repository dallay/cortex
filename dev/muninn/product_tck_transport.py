"""Transfer loopback fixture connections to pytest, never executable paths."""

from contextlib import ExitStack, contextmanager
import json
from urllib.parse import urlsplit


# The pinned Platinum tests use different synthetic users. Select the trusted
# identity from the test manifest, never from a request's user_id or parameters.
CASE_OWNERS = {
    'v1/test_platinum.py::TestConversationLifecycle::test_create_conversation_returns_uuid': 'alice',
    'v1/test_platinum.py::TestConversationLifecycle::test_delete_conversation_idempotent': 'tck-delete',
    'v1/test_platinum.py::TestConversationLifecycle::test_bulk_add_messages': 'tck-bulk',
    'v1/test_platinum.py::TestContext::test_get_context_shape': 'tck-ctx',
    'v1/test_platinum.py::TestContext::test_observations_may_be_empty': 'tck-obs',
    'v1/test_platinum.py::TestReasoningProvenance::test_record_step_persists_under_conversation': 'tck-step',
    'v1/test_platinum.py::TestReasoningProvenance::test_get_trace_by_conversation': 'tck-trace',
}



def connection(fixture):
    """Return only the HTTP origin and its two short-lived credentials."""
    return (fixture.url, fixture.owner_token, fixture.admin_token)


@contextmanager
def profile_connections(fixture, selected_cases, start_peer):
    """Have the parent start and stop only the predeclared peers a profile needs."""
    with ExitStack() as stack:
        scoped = {}
        for case, owner in CASE_OWNERS.items():
            if case in selected_cases:
                scoped[case] = connection(stack.enter_context(start_peer(owner)))
        yield json.dumps({'default': connection(fixture), 'scoped': scoped})


def bridge_for_case(encoded, node_id):
    """Resolve the pinned case to its dedicated authenticated loopback origin."""
    connections = json.loads(encoded)
    if node_id in CASE_OWNERS:
        try:
            values = connections['scoped'][node_id]
        except KeyError:
            raise KeyError('Selected TCK case has no fixture owner connection') from None
    else:
        values = connections['default']

    url, owner_token, admin_token = values
    endpoint = urlsplit(url)
    if (endpoint.scheme != 'http' or endpoint.hostname != '127.0.0.1'
            or not endpoint.port or url != f'http://127.0.0.1:{endpoint.port}'):
        raise ValueError('TCK bridge must be a plain loopback HTTP origin')
    if not all(isinstance(token, str) and token for token in (owner_token, admin_token)):
        raise ValueError('TCK bridge requires owner and admin credentials')
    return url, owner_token, admin_token
