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

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Users(Mutex<Vec<User>>);

    #[async_trait]
    impl UserStore for Users {
        async fn upsert_user(
            &self,
            identifier: &str,
            attributes: Option<&Metadata>,
        ) -> MemoryResult<User> {
            let mut users = self.0.lock().unwrap();
            if let Some(user) = users.iter_mut().find(|u| u.identifier == identifier) {
                if let Some(attributes) = attributes {
                    user.attributes = attributes.clone();
                }
                return Ok(user.clone());
            }
            let user = User {
                id: format!("id-{identifier}"),
                identifier: identifier.to_owned(),
                attributes: attributes.cloned().unwrap_or_default(),
            };
            users.insert(0, user.clone());
            Ok(user)
        }

        async fn get_user(&self, identifier: &str) -> MemoryResult<Option<User>> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .find(|u| u.identifier == identifier)
                .cloned())
        }

        async fn list_users(&self, limit: i64) -> MemoryResult<Vec<User>> {
            let users = self.0.lock().unwrap();
            Ok(users.iter().take(limit as usize).cloned().collect())
        }
    }

    fn memory(multi_tenant: bool) -> UserMemory {
        UserMemory::new(Arc::new(Users::default()), multi_tenant)
    }

    fn attrs(plan: &str) -> Metadata {
        Metadata::from_iter([("plan".to_owned(), serde_json::Value::from(plan))])
    }

    #[tokio::test]
    async fn single_tenant_upsert_is_idempotent_and_lists_everyone() {
        let users = memory(false);
        let first = users
            .upsert_user("alice", Some(&attrs("pro")), None)
            .await
            .unwrap();
        let again = users.upsert_user("alice", None, None).await.unwrap();
        assert_eq!(first.id, again.id);
        assert_eq!(again.attributes, attrs("pro"));
        users.upsert_user("bob", None, None).await.unwrap();
        let listed: Vec<String> = users
            .list_users(None, None)
            .await
            .unwrap()
            .into_iter()
            .map(|u| u.identifier)
            .collect();
        assert_eq!(listed, ["bob", "alice"]);
        assert!(users.get_user("bob", None).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn multi_tenant_callers_only_reach_their_own_user() {
        let users = memory(true);
        users
            .upsert_user("alice", None, Some("alice"))
            .await
            .unwrap();
        users.upsert_user("bob", None, Some("bob")).await.unwrap();

        let listed = users.list_users(None, Some("alice")).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].identifier, "alice");

        for refused in [
            users.get_user("bob", Some("alice")).await.err(),
            users.list_users(None, None).await.err(),
            users.upsert_user("bob", None, Some("alice")).await.err(),
            users.get_user("alice", Some("  ")).await.err(),
        ] {
            assert!(
                matches!(refused, Some(MemoryError::InvalidInput(_))),
                "{refused:?}"
            );
        }
    }

    #[tokio::test]
    async fn blank_identifiers_and_limits_are_rejected() {
        let users = memory(false);
        assert!(users.upsert_user(" ", None, None).await.is_err());
        assert!(users.list_users(Some(0), None).await.is_err());
    }
}
