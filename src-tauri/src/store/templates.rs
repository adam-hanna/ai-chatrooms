//! The room templates (`docs/design-m2.md`, sections 4.2 and 10): the table
//! `templates`. It is not a hub table: the commands call these methods
//! directly.
//!
//! A template name is unique with the case folded. The column has
//! `COLLATE NOCASE`, which folds only the ASCII case. `save_template` also
//! compares the names with the full case folded ([`fold_case`]), in the
//! transaction of the insert.

use sqlx::sqlite::SqliteRow;

use super::rows;
use super::{Store, StoreError, StoreResult};
use crate::model::{NewRoom, RoomTemplate, TemplateId, TemplateSummary};

impl Store {
    /// Each template, in the order of the names (with the case folded).
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn templates(&self) -> StoreResult<Vec<TemplateSummary>> {
        let rows = sqlx::query("SELECT id, name, spec_json FROM templates")
            .fetch_all(&self.reader)
            .await?;
        let mut templates = rows
            .iter()
            .map(template_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        templates.sort_by_cached_key(|template| (fold_case(&template.name), template.id.clone()));
        Ok(templates
            .iter()
            .map(TemplateSummary::from_template)
            .collect())
    }

    /// One template. `None` for an unknown ID.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn template(&self, id: &TemplateId) -> StoreResult<Option<RoomTemplate>> {
        let row = sqlx::query("SELECT id, name, spec_json FROM templates WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(template_from_row).transpose()
    }

    /// Saves a template. The name check folds the full case, in the
    /// transaction of the write. With `replace: true`, the template with
    /// that name gets the new name and the new spec, and keeps its ID.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when `replace` is `false` and a
    /// template has the name. Then nothing changes.
    pub async fn save_template(
        &self,
        name: &str,
        spec: &NewRoom,
        replace: bool,
    ) -> StoreResult<RoomTemplate> {
        let spec_json = rows::to_json(spec, "spec_json")?;
        let folded = fold_case(name);
        let now = rows::now_millis();
        let mut tx = rows::begin_write(&self.writer).await?;
        let names: Vec<(String, String)> = sqlx::query_as("SELECT id, name FROM templates")
            .fetch_all(&mut *tx)
            .await?;
        let existing = names
            .into_iter()
            .find(|(_, other)| fold_case(other) == folded);
        let id = match existing {
            Some((_, other)) if !replace => {
                return Err(StoreError::Conflict(format!(
                    "a template with the name {other:?} exists"
                )));
            }
            Some((id, _)) => {
                sqlx::query(
                    "UPDATE templates SET name = ?, spec_json = ?, updated_at = ? WHERE id = ?",
                )
                .bind(name)
                .bind(&spec_json)
                .bind(now)
                .bind(&id)
                .execute(&mut *tx)
                .await?;
                TemplateId(id)
            }
            None => {
                let id = TemplateId::new_v7();
                sqlx::query(
                    "INSERT INTO templates (id, name, spec_json, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?)",
                )
                .bind(id.as_str())
                .bind(name)
                .bind(&spec_json)
                .bind(now)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(|error| {
                    rows::write_error(
                        error,
                        || format!("a template with the name {name:?} exists"),
                        || format!("template {name:?}: a row that it refers to does not exist"),
                    )
                })?;
                id
            }
        };
        tx.commit().await?;
        Ok(RoomTemplate {
            id,
            name: name.to_owned(),
            spec: spec.clone(),
        })
    }

    /// Deletes a template.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown ID.
    pub async fn delete_template(&self, id: &TemplateId) -> StoreResult<()> {
        let result = sqlx::query("DELETE FROM templates WHERE id = ?")
            .bind(id.as_str())
            .execute(&self.writer)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("template {id}")));
        }
        Ok(())
    }
}

/// The name with the full case folded: two names that differ only in the
/// case give the same text. The upper case first maps a letter such as `ß`
/// to `SS`, and the lower case then gives `ss`, as Unicode case folding does.
fn fold_case(name: &str) -> String {
    name.to_uppercase().to_lowercase()
}

/// A row of `templates` (`id, name, spec_json`).
fn template_from_row(row: &SqliteRow) -> StoreResult<RoomTemplate> {
    Ok(RoomTemplate {
        id: TemplateId(rows::get_text(row, "id")?),
        name: rows::get_text(row, "name")?,
        spec: rows::parse_json(&rows::get_text(row, "spec_json")?, "spec_json")?,
    })
}

#[cfg(test)]
mod tests {
    use super::super::hub::testing::open;
    use super::*;
    use crate::model::{NewAgent, ProviderId, RoomSettings};

    fn spec(brief: &str, agents: usize) -> NewRoom {
        NewRoom {
            full_auto: false,
            name: "billing".to_owned(),
            brief: brief.to_owned(),
            repo_path: "/work/repo".to_owned(),
            base_branch: Some("main".to_owned()),
            // Issue #447: a template keeps a limit with no value.
            settings: RoomSettings {
                depth_cap: Some(7),
                turns_per_agent_per_hour: None,
                ..RoomSettings::default()
            },
            agents: (0..agents)
                .map(|n| NewAgent {
                    about: String::new(),
                    name: format!("agent-{n}"),
                    role: "builder".to_owned(),
                    provider: ProviderId::from("fake"),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    is_moderator: n == 0,
                    worktree: true,
                    permission_preset: crate::model::PermissionPreset::FullAuto,
                    context_policy: None,
                    compact_threshold: None,
                })
                .collect(),
            moderator: None,
        }
    }

    #[tokio::test]
    async fn save_list_get_replace_and_delete_a_template() {
        let (_dir, store, _writer) = open().await;
        assert_eq!(store.templates().await.unwrap(), vec![]);

        let review = store
            .save_template("Review", &spec("check it", 2), false)
            .await
            .unwrap();
        let build = store
            .save_template("build", &spec("make it", 3), false)
            .await
            .unwrap();
        assert_eq!(
            store.template(&review.id).await.unwrap(),
            Some(review.clone())
        );
        assert_eq!(
            store.template(&TemplateId::from("none")).await.unwrap(),
            None
        );
        // In the order of the names, with the case folded.
        assert_eq!(
            store.templates().await.unwrap(),
            vec![
                TemplateSummary::from_template(&build),
                TemplateSummary::from_template(&review),
            ]
        );

        // Replace: the same ID, the new name and the new spec.
        let replaced = store
            .save_template("REVIEW", &spec("check it again", 1), true)
            .await
            .unwrap();
        assert_eq!(replaced.id, review.id);
        assert_eq!(replaced.name, "REVIEW");
        assert_eq!(store.template(&review.id).await.unwrap(), Some(replaced));
        assert_eq!(store.templates().await.unwrap().len(), 2);

        // `replace: true` with a new name inserts.
        let fresh = store
            .save_template("fresh", &spec("new", 1), true)
            .await
            .unwrap();
        assert_ne!(fresh.id, review.id);
        assert_eq!(store.templates().await.unwrap().len(), 3);

        store.delete_template(&build.id).await.unwrap();
        assert_eq!(store.template(&build.id).await.unwrap(), None);
        let error = store.delete_template(&build.id).await.unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    }

    #[tokio::test]
    async fn a_name_that_differs_only_in_the_case_is_a_conflict_with_no_replace() {
        let (_dir, store, _writer) = open().await;
        let first = store
            .save_template("Straße Ölmühle", &spec("one", 1), false)
            .await
            .unwrap();
        // The ASCII case, a non-ASCII case, and `ß` against `SS`.
        for name in ["straße ölmühle", "Straße ÖLMÜHLE", "STRASSE ÖLMÜHLE"] {
            let error = store
                .save_template(name, &spec("two", 2), false)
                .await
                .unwrap_err();
            assert!(
                matches!(error, StoreError::Conflict(_)),
                "{name}: {error:?}"
            );
        }
        assert_eq!(
            store.templates().await.unwrap(),
            vec![TemplateSummary::from_template(&first)]
        );
        assert_eq!(store.template(&first.id).await.unwrap(), Some(first));
    }

    #[test]
    fn fold_case_folds_the_full_case() {
        assert_eq!(fold_case("Review"), fold_case("rEVIEW"));
        assert_eq!(fold_case("ÄRGER"), fold_case("ärger"));
        assert_eq!(fold_case("Maß"), fold_case("MASS"));
        assert_ne!(fold_case("review"), fold_case("reviews"));
    }
}
