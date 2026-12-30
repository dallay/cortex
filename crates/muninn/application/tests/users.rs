//! `UserMemory` (agent-memory 0.9.0 `memory/users.py`) over a fake store.
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use muninn_application::UserMemory;
use muninn_core::model::{Metadata, User};
use muninn_core::ports::UserStore;
use muninn_core::{MemoryError, MemoryResult};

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
