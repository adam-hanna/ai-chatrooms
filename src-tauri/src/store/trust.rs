//! The trust records of the repositories (issue #370; `docs/design-m4.md`,
//! section 20): the table `trusted_repos`. A row means "trusted". The key is
//! the root that `crate::worktree::trust::trust_root` gives; the caller
//! makes it.

use super::{Store, StoreResult};

impl Store {
    /// `true` when the user trusted the repository with this root in the
    /// app. No row: not trusted.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`](super::StoreError).
    pub async fn repo_trusted(&self, root: &str) -> StoreResult<bool> {
        let row: Option<i64> = sqlx::query_scalar("SELECT 1 FROM trusted_repos WHERE root = ?")
            .bind(root)
            .fetch_optional(&self.reader)
            .await?;
        Ok(row.is_some())
    }

    /// Writes the trust of the repository with this root. `false` removes
    /// the row. A second write of the same value changes nothing but the
    /// time of a `true`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`](super::StoreError).
    pub async fn set_repo_trust(&self, root: &str, trusted: bool) -> StoreResult<()> {
        if trusted {
            sqlx::query(
                "INSERT INTO trusted_repos (root, trusted_at) VALUES (?, ?) \
                 ON CONFLICT (root) DO UPDATE SET trusted_at = excluded.trusted_at",
            )
            .bind(root)
            .bind(self.clock.now())
            .execute(&self.writer)
            .await?;
        } else {
            sqlx::query("DELETE FROM trusted_repos WHERE root = ?")
                .bind(root)
                .execute(&self.writer)
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::store::Store;

    #[tokio::test]
    async fn a_repository_is_not_trusted_until_the_user_trusts_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).await.unwrap();
        assert!(!store.repo_trusted("/a").await.unwrap());
        store.set_repo_trust("/a", true).await.unwrap();
        assert!(store.repo_trusted("/a").await.unwrap());
        // The key is exact: another root, a parent or a child is not trusted.
        for other in ["/b", "/", "/a/b", "/a/", "/A"] {
            assert!(!store.repo_trusted(other).await.unwrap(), "{other}");
        }
        // A second write keeps one row.
        store.set_repo_trust("/a", true).await.unwrap();
        assert!(store.repo_trusted("/a").await.unwrap());
        store.set_repo_trust("/a", false).await.unwrap();
        assert!(!store.repo_trusted("/a").await.unwrap());
        // A remove of a missing row is no error.
        store.set_repo_trust("/a", false).await.unwrap();
    }

    #[tokio::test]
    async fn the_record_stays_over_a_new_open_of_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let store = Store::open(&path).await.unwrap();
        store.set_repo_trust("/repo", true).await.unwrap();
        store.close().await;
        let store = Store::open(&path).await.unwrap();
        assert!(store.repo_trusted("/repo").await.unwrap());
    }
}
