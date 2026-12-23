'use strict';

// Docker Registry V2 auth returns the intersection of requested and granted
// actions. Inspect that response over TLS without using the bearer token for
// a registry operation. Never log the credentials, response body or bearer.
const endpoint = new URL('https://auth.docker.io/token');
endpoint.searchParams.set('service', 'registry.docker.io');
endpoint.searchParams.set('scope', 'repository:dallay/rook:pull,push');

async function verify(username, credential, fetchToken = fetch) {
  if (!username || !credential) throw new Error('missing registry credentials');

  let response;
  try {
    response = await fetchToken(endpoint, {
      method: 'GET',
      redirect: 'error',
      signal: AbortSignal.timeout(15000),
      headers: {Authorization: 'Basic ' + Buffer.from(`${username}:${credential}`).toString('base64')},
    });
  } catch {
    throw new Error('registry authentication request failed');
  }
  if (response.status !== 200) throw new Error(`registry authentication failed (HTTP ${response.status})`);

  let claims;
  try {
    const result = await response.json();
    const parts = (result.token ?? result.access_token).split('.');
    if (parts.length !== 3 || parts.some(part => !part)) throw new Error();
    claims = JSON.parse(Buffer.from(parts[1], 'base64url').toString('utf8'));
    if (claims.aud !== 'registry.docker.io' || !Number.isFinite(claims.exp) ||
        claims.exp <= Math.floor(Date.now() / 1000) || !Array.isArray(claims.access)) throw new Error();
  } catch {
    throw new Error('invalid registry response');
  }
  if (!claims.access.some(entry => entry?.type === 'repository' && entry.name === 'dallay/rook' &&
      Array.isArray(entry.actions) && entry.actions.includes('pull') && entry.actions.includes('push'))) {
    throw new Error('missing required registry grants');
  }
}

if (require.main === module) {
  verify(process.env.DOCKERHUB_USERNAME, process.env.DOCKERHUB_TOKEN)
      .then(() => console.log('Docker Hub granted pull and push for dallay/rook; no registry write performed.'))
      .catch(error => {
        // Only verifier-owned errors are emitted; no HTTP body or token.
        console.error(error.message);
        process.exitCode = 1;
      });
}

module.exports = {verify};
