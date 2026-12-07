# Geographic retrieval and session projection

Muninn uses Neo4j Bolt to find geocoded `LOCATION` entities within a radius
or bounding box. Radial results sort by distance in kilometers, with a stable
UUID tie-breaker. The bounding-box API does not calculate distances.

The Rust `MemoryClient` exposes two session-filtered searches:
`search_locations_near_in_session` and
`search_locations_in_bounding_box_in_session`. Pass a `SpatialSession` with
a trusted `OwnerScope` and a session identifier. The query selects matching
locations before applying the limit. It recognizes native Muninn `MENTIONS`
and imported `EXTRACTED_FROM` provenance without duplicating entities.

`get_locations_for_owner` returns the shared locations and conversation UUIDs
visible in the selected owner namespace. Pass a session to select its locations, or omit it to list shared locations
without a session filter. Provenance can refer to any session of that owner,
including where the same location was mentioned in another conversation.
Set `has_coordinates` to `true` for the upstream map projection default;
`false` retains locations that have not been geocoded.
The legacy `get_locations` method still permits ungeocoded results and returns
conversation references from the unowned namespace only. `OwnerScope`
selects data and is not an authentication credential.

The reference is [Agent Memory's pinned spatial SDK contract][reference].
Muninn keeps its Rust result shape and does not reproduce the upstream
global conversation metadata in an owner-scoped response. This change does
not add an HTTP or MCP interface or establish hosted NAMS parity.

## Verification

Run the geographic contract test against an isolated, authenticated fixture:

```sh
just muninn-bolt-parity-target spatial_locations
```

The Rust coverage job also runs this otherwise ignored contract on a dedicated
Neo4j service and includes its LLVM profiles in the LCOV sent to SonarCloud.

[reference]: https://github.com/neo4j-labs/agent-memory/blob/9d45af5529ecb5f2fe352013468a11087f3163d4/src/neo4j_agent_memory/memory/long_term.py#L2730-L2869
