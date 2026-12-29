-- =============================================================================
-- usage_history composite index for batched quota rollup queries
-- Speeds up per-connection time-windowed aggregations without full table scans.
-- =============================================================================
CREATE INDEX IF NOT EXISTS idx_usage_history_connection_id_timestamp
    ON usage_history (connection_id, timestamp);
