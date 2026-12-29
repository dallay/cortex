-- Equality-first composite indexes for dynamic usage_history read predicates.
--
-- Range-first indexes in V2__usage_history.sql cannot satisfy equality + time-range
-- lookups with a single bounded B-tree seek. These additive equality-first indexes
-- cover active dashboard and provider quota query patterns.
CREATE INDEX IF NOT EXISTS idx_usage_history_provider_timestamp
    ON usage_history (provider, timestamp);

CREATE INDEX IF NOT EXISTS idx_usage_history_api_key_id_timestamp
    ON usage_history (api_key_id, timestamp);

CREATE INDEX IF NOT EXISTS idx_usage_history_connection_id_timestamp
    ON usage_history (connection_id, timestamp);

CREATE INDEX IF NOT EXISTS idx_usage_history_connection_id_status_timestamp
    ON usage_history (connection_id, status, timestamp);

CREATE INDEX IF NOT EXISTS idx_usage_history_status_timestamp
    ON usage_history (status, timestamp);
