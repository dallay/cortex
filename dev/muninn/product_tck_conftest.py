"""Authenticated transport for the pinned TCK, imported only by its isolated runner."""

import os
from types import SimpleNamespace

import httpx
import pytest_asyncio
from tck.adapters import http_bridge
from tck.adapters.base_adapter import TCKConversation

from product_tck_transport import bridge_for_case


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
    url, owner_token, admin_token = bridge_for_case(
        os.environ['MUNINN_TCK_CONNECTIONS'], request.node.nodeid,
    )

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
