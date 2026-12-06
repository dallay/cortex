"""Authenticated transport for the pinned TCK, imported only by its isolated runner."""

import os
from contextlib import contextmanager
from types import SimpleNamespace
from urllib.parse import urlparse

import httpx
import pytest_asyncio
from tck.adapters import http_bridge
from tck.adapters.base_adapter import TCKConversation

from product_chain_fixture import ProductFixture


# The pinned Platinum tests use different synthetic users. Select the trusted
# identity from the test manifest, never from a request's user_id or parameters.
_CASE_OWNERS = {
    'v1/test_platinum.py::TestConversationLifecycle::test_create_conversation_returns_uuid': 'alice',
    'v1/test_platinum.py::TestConversationLifecycle::test_delete_conversation_idempotent': 'tck-delete',
    'v1/test_platinum.py::TestConversationLifecycle::test_bulk_add_messages': 'tck-bulk',
    'v1/test_platinum.py::TestContext::test_get_context_shape': 'tck-ctx',
    'v1/test_platinum.py::TestContext::test_observations_may_be_empty': 'tck-obs',
    'v1/test_platinum.py::TestReasoningProvenance::test_record_step_persists_under_conversation': 'tck-step',
    'v1/test_platinum.py::TestReasoningProvenance::test_get_trace_by_conversation': 'tck-trace',
}


class FixtureAuth(httpx.Auth):
    """Send ephemeral bearer credentials only to the fixture's HTTP origin."""

    def __init__(self, url, owner_token, admin_token):
        self.origin = httpx.URL(url + '/')
        self.owner_token = owner_token
        self.admin_token = admin_token

    def auth_flow(self, request):
        if request.url.copy_with(path='/') != self.origin:
            raise RuntimeError('TCK request must target the isolated bridge')
        token = self.admin_token if request.url.path == '/cypher_query' else self.owner_token
        request.headers['Authorization'] = f'Bearer {token}'
        yield request


@contextmanager
def bridge_for_case(node_id):
    """Use one disposable graph; the parent fixture always owns its teardown."""

    owner = _CASE_OWNERS.get(node_id)
    if owner is None:
        yield (os.environ['MUNINN_TCK_BRIDGE_URL'], os.environ['MUNINN_TCK_OWNER_TOKEN'],
               os.environ['MUNINN_TCK_ADMIN_TOKEN'])
        return

    uri = os.environ['MUNINN_TCK_FIXTURE_URI']
    endpoint = urlparse(uri)
    if endpoint.scheme != 'bolt' or endpoint.hostname != '127.0.0.1' or not endpoint.port:
        raise RuntimeError('TCK Graph must be the disposable loopback Bolt fixture')
    peer = ProductFixture(os.environ['MUNINN_TCK_BINARY'], owner_identifier=owner)
    peer.uri = uri
    peer.password = os.environ['MUNINN_TCK_FIXTURE_PASSWORD']
    try:
        peer.start_bridge()
        yield peer.url, peer.owner_token, peer.admin_token
    finally:
        peer.stop_bridge()


class OwnedConversation(TCKConversation):
    """Platinum conversation response with the owner field absent in the pin."""

    user_id: str | None


class OwnerPreservingBridgeAdapter(http_bridge.HTTPBridgeAdapter):
    """Retain the actual response owner instead of echoing the requested value."""

    async def create_conversation(self, user_id, *, metadata=None):
        response = await self._call('create_conversation', {'user_id': user_id, 'metadata': metadata})
        conversation = http_bridge._conversation_from_dict(response)
        return OwnedConversation(**conversation.model_dump(), user_id=response['user_id'])


@pytest_asyncio.fixture
async def adapter(monkeypatch, request):
    with bridge_for_case(request.node.nodeid) as (url, owner_token, admin_token):
        def client(**kwargs):
            return httpx.AsyncClient(
                **kwargs, auth=FixtureAuth(url, owner_token, admin_token), trust_env=False,
            )

        # The pinned adapter has no credential parameter; preserve its payload,
        # response handling and all test cases while supplying the transport.
        monkeypatch.setattr(http_bridge, 'httpx', SimpleNamespace(AsyncClient=client))
        preserve = os.environ.get('MUNINN_TCK_PRESERVE_CONVERSATION_OWNER') == '1'
        adapter_type = OwnerPreservingBridgeAdapter if preserve else http_bridge.HTTPBridgeAdapter
        adapter = adapter_type(base_url=url)
        await adapter.setup()
        await adapter.clear_all_data()
        try:
            yield adapter
        finally:
            await adapter.clear_all_data()
            await adapter.teardown()
