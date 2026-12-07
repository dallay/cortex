#!/bin/sh
# Compose file secrets work without storing the password in the Compose environment.
set -eu

if ! auth="$(cat /run/secrets/neo4j_auth)"; then
    printf '%s\n' 'Cannot read the Neo4j auth secret.' >&2
    exit 1
fi

case "$auth" in
    neo4j/?*) export NAM_NEO4J__PASSWORD="${auth#neo4j/}" ;;
    *) printf '%s\n' 'Neo4j auth secret must contain neo4j/<password>.' >&2; exit 1 ;;
esac
unset auth

exec /usr/local/bin/muninn "$@"
