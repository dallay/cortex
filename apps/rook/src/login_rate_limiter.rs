use std::{collections::HashMap, net::IpAddr, sync::Arc, time::Instant};

use tokio::sync::Mutex;

const CAPACITY: f64 = 5.0;
const REFILL_PER_SECOND: f64 = 1.0 / 12.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitExceeded {
    pub retry_after_secs: u64,
}

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    last_refill: Instant,
}

impl Bucket {
    fn new(now: Instant) -> Self {
        Self {
            tokens: CAPACITY,
            last_refill: now,
        }
    }

    fn try_consume(&mut self, now: Instant) -> Result<(), RateLimitExceeded> {
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + elapsed * REFILL_PER_SECOND).min(CAPACITY);
        self.last_refill = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            return Ok(());
        }
        let retry_after_secs = ((1.0 - self.tokens) / REFILL_PER_SECOND).ceil().max(1.0) as u64;
        Err(RateLimitExceeded { retry_after_secs })
    }
}

#[derive(Debug, Clone, Default)]
pub struct LoginRateLimiter {
    buckets: Arc<Mutex<HashMap<IpAddr, Bucket>>>,
}

impl LoginRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn check(&self, ip: IpAddr) -> Result<(), RateLimitExceeded> {
        let now = Instant::now();
        let mut buckets = self.buckets.lock().await;
        buckets
            .entry(ip)
            .or_insert_with(|| Bucket::new(now))
            .try_consume(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn limits_each_ip_to_five_login_attempts() {
        let limiter = LoginRateLimiter::new();
        let local = IpAddr::from([127, 0, 0, 1]);

        for _ in 0..5 {
            assert!(limiter.check(local).await.is_ok());
        }
        let exceeded = limiter
            .check(local)
            .await
            .expect_err("sixth attempt is limited");
        assert!(exceeded.retry_after_secs >= 1);
        assert!(limiter.check(IpAddr::from([127, 0, 0, 2])).await.is_ok());
    }
}
