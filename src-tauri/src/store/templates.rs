//! The room templates (`docs/design-m2.md`, sections 4.2 and 10): the table
//! `templates`. It is not a hub table: the commands call these methods
//! directly.
//!
//! Wave 0 (#213) gives stubs that return [`StoreError::NotImplemented`].
//! Issue #215 writes them.

use super::{Store, StoreError, StoreResult};
use crate::model::{NewRoom, RoomTemplate, TemplateId, TemplateSummary};

impl Store {
    /// Each template, in the order of the names.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn templates(&self) -> StoreResult<Vec<TemplateSummary>> {
        Err(StoreError::NotImplemented)
    }

    /// One template. `None` for an unknown ID.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn template(&self, id: &TemplateId) -> StoreResult<Option<RoomTemplate>> {
        let _ = id;
        Err(StoreError::NotImplemented)
    }

    /// Saves a template. The name check folds the case. With `replace:
    /// true`, a template with that name gets the new spec and keeps its ID.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when `replace` is `false` and a
    /// template has the name.
    pub async fn save_template(
        &self,
        name: &str,
        spec: &NewRoom,
        replace: bool,
    ) -> StoreResult<RoomTemplate> {
        let _ = (name, spec, replace);
        Err(StoreError::NotImplemented)
    }

    /// Deletes a template.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] for an unknown ID.
    pub async fn delete_template(&self, id: &TemplateId) -> StoreResult<()> {
        let _ = id;
        Err(StoreError::NotImplemented)
    }
}
