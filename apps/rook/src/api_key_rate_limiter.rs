use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rook_core::ApiKeyTier;
use tokio::sync::Mutex;

const MAX_BUCKETS: usize = 100_000;
const IDLE_TTL: Duration = Duration::from_secs(600);
const MAX_RETRY_AFTER: u64 = 3600;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct RateLimitSnapshot {
    pub limit: u64,
    pub remaining: u64,
    pub reset_unix: u64,
    pub retry_after_secs: u64,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct RateLimitExceeded {
    pub retry_after_secs: u64,
    pub limit: u64,
    pub remaining: u64,
    pub reset_unix: u64,
}

#[derive(Debug, Clone)]
pub struct ApiKeyRateLimiter {
    buckets: Arc<Mutex<HashMap<String, TokenBucket>>>,
    default_tier: ApiKeyTier,
    tiers: HashMap<ApiKeyTier, u32>,
}

impl ApiKeyRateLimiter {
    pub fn new(config: &crate::config::RateLimiterConfig) -> Self {
        Self {
            buckets: Arc::new(Mutex::new(HashMap::new())),
            default_tier: config.default_tier,
            tiers: config
                .tiers
                .iter()
                .map(|(tier, config)| (*tier, config.requests_per_minute))
                .collect(),
        }
    }

    pub async fn check(
        &self,
        key_id: &str,
        tier: ApiKeyTier,
    ) -> Result<RateLimitSnapshot, RateLimitExceeded> {
        let requests_per_minute = self
            .tiers
            .get(&tier)
            .or_else(|| self.tiers.get(&self.default_tier))
            .copied()
            .unwrap_or(60);
        let capacity = u64::from(requests_per_minute);
        let refill_per_second = f64::from(requests_per_minute) / 60.0;
        let now = Instant::now();
        let mut buckets = self.buckets.lock().await;

        if !buckets.contains_key(key_id) && buckets.len() >= MAX_BUCKETS {
            buckets.retain(|_, bucket| now.duration_since(bucket.last_refill) < IDLE_TTL);
            if buckets.len() >= MAX_BUCKETS {
                if let Some(oldest_key) = buckets
                    .iter()
                    .min_by_key(|(_, bucket)| bucket.last_refill)
                    .map(|(key, _)| key.clone())
                {
                    buckets.remove(&oldest_key);
                }
            }
        }

        let bucket = buckets
            .entry(key_id.to_owned())
            .or_insert_with(|| TokenBucket::new(capacity));
        if bucket.try_consume(capacity, refill_per_second) {
            Ok(RateLimitSnapshot {
                limit: capacity,
                remaining: bucket.tokens.floor() as u64,
                reset_unix: unix_now().saturating_add(refill_per_second.ceil() as u64),
                retry_after_secs: 0,
            })
        } else {
            let retry_after_secs = bucket.retry_after(refill_per_second).as_secs();
            let reset_unix = unix_now().saturating_add(retry_after_secs);
            Err(RateLimitExceeded {
                retry_after_secs,
                limit: capacity,
                remaining: 0,
                reset_unix,
            })
        }
    }
}

#[derive(Debug, Clone)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(capacity: u64) -> Self {
        Self {
            tokens: capacity as f64,
            last_refill: Instant::now(),
        }
    }

    fn try_consume(&mut self, capacity: u64, refill_per_second: f64) -> bool {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + elapsed * refill_per_second).min(capacity as f64);
        self.last_refill = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    fn retry_after(&self, refill_per_second: f64) -> Duration {
        if self.tokens >= 1.0 {
            Duration::ZERO
        } else {
            let seconds = if refill_per_second > 0.0 {
                ((1.0 - self.tokens) / refill_per_second).ceil() as u64
            } else {
                MAX_RETRY_AFTER
            };
            Duration::from_secs(seconds.clamp(1, MAX_RETRY_AFTER))
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_reports_time_to_next_token_and_respects_the_cap() {
        let bucket = TokenBucket {
            tokens: 0.25,
            last_refill: Instant::now(),
        };

        assert_eq!(bucket.retry_after(0.5), Duration::from_secs(2));
        assert_eq!(bucket.retry_after(10.0), Duration::from_secs(1));
        assert_eq!(
            bucket.retry_after(0.0),
            Duration::from_secs(MAX_RETRY_AFTER)
        );
        assert_eq!(
            bucket.retry_after(0.00001),
            Duration::from_secs(MAX_RETRY_AFTER)
        );
        assert_eq!(TokenBucket::new(1).retry_after(0.5), Duration::ZERO);
    }

    #[tokio::test]
    async fn full_bucket_map_discards_oldest_entry_and_keeps_recent_entries() {
        let limiter = ApiKeyRateLimiter {
            buckets: Arc::new(Mutex::new(HashMap::with_capacity(MAX_BUCKETS))),
            default_tier: ApiKeyTier::Free,
            tiers: HashMap::new(),
        };
        let now = Instant::now();
        {
            let mut buckets = limiter.buckets.lock().await;
            for index in 0..MAX_BUCKETS - 1 {
                buckets.insert(
                    index.to_string(),
                    TokenBucket {
                        tokens: 1.0,
                        last_refill: now,
                    },
                );
            }
            buckets.insert(
                "oldest".to_owned(),
                TokenBucket {
                    tokens: 1.0,
                    last_refill: now - Duration::from_secs(1),
                },
            );
        }

        let snapshot = limiter
            .check("new", ApiKeyTier::Free)
            .await
            .expect("new key can make a request");
        assert_eq!(snapshot.limit, 60);
        assert_eq!(snapshot.remaining, 59);
        let buckets = limiter.buckets.lock().await;
        assert_eq!(buckets.len(), MAX_BUCKETS);
        assert!(!buckets.contains_key("oldest"));
        assert!(buckets.contains_key("new"));
        assert!(buckets.contains_key("0"));
    }
}
