//! User memory (`memory/users.py`): upsert, lookup and listing of `:User`
//! nodes for multi-tenant deployments.
//!
//! In multi-tenant mode every call names the calling user, and a caller only
//! reaches its own user record. Upstream lists every user regardless, which
//! would let one tenant enumerate the others; that divergence is deliberate.

use std::sync::Arc;

use muninn_core::model::{Metadata, User};
use muninn_core::ports::UserStore;
use muninn_core::{MemoryError, MemoryResult};

/// Default `list_users` bound (upstream `limit=100`).
pub const DEFAULT_USER_LIMIT: i64 = 100;

pub struct UserMemory {
    store: Arc<dyn UserStore>,
    multi_tenant: bool,
}

impl UserMemory {
    pub fn new(store: Arc<dyn UserStore>, multi_tenant: bool) -> Self {
        Self {
            store,
            multi_tenant,
        }
    }

    /// Create the user if missing; otherwise replace its attributes when
    /// given. Idempotent.
    pub async fn upsert_user(
        &self,
        identifier: &str,
        attributes: Option<&Metadata>,
        user_identifier: Option<&str>,
    ) -> MemoryResult<User> {
        self.authorize(identifier, user_identifier)?;
        self.store.upsert_user(identifier, attributes).await
    }

    pub async fn get_user(
        &self,
        identifier: &str,
        user_identifier: Option<&str>,
    ) -> MemoryResult<Option<User>> {
        self.authorize(identifier, user_identifier)?;
        self.store.get_user(identifier).await
    }

    /// Users, newest first. In multi-tenant mode only the caller's own user.
    pub async fn list_users(
        &self,
        limit: Option<i64>,
        user_identifier: Option<&str>,
    ) -> MemoryResult<Vec<User>> {
        let limit = limit.unwrap_or(DEFAULT_USER_LIMIT);
        if limit <= 0 {
            return Err(MemoryError::invalid("list_users limit must be positive"));
        }
        if self.multi_tenant {
            let caller = caller(user_identifier)?;
            return Ok(self.store.get_user(caller).await?.into_iter().collect());
        }
        self.store.list_users(limit).await
    }

    fn authorize(&self, identifier: &str, user_identifier: Option<&str>) -> MemoryResult<()> {
        if identifier.trim().is_empty() {
            return Err(MemoryError::invalid("user identifier must not be blank"));
        }
        if self.multi_tenant && caller(user_identifier)? != identifier {
            return Err(MemoryError::invalid(
                "multi_tenant callers may only access their own user",
            ));
        }
        Ok(())
    }
}

fn caller(user_identifier: Option<&str>) -> MemoryResult<&str> {
    match user_identifier {
        Some(owner) if !owner.trim().is_empty() => Ok(owner),
        Some(_) => Err(MemoryError::invalid("user_identifier must not be blank")),
        None => Err(MemoryError::invalid(
            "multi_tenant is enabled but no user_identifier was supplied",
        )),
    }
}
