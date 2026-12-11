//! The reads and writes of `approvals` (`docs/design-m3.md`, sections 4.1,
//! 4.2 and 7; PRD 4 F6, 10).
//!
//! `approvals` is a supervisor table: the member actors write it through
//! [`SupervisorStore`]. `revoke_rule` is the one write of a command: no other
//! code writes a rule after its answer, and the actor reads the rules again
//! on `RulesChanged` (section 7.2).
//!
//! Wave 0 (#270) gives the signatures. Each method returns
//! [`StoreError::NotImplemented`] until issue #273 writes it.

use super::{Store, StoreError, StoreResult, SupervisorStore};
use crate::model::{Approval, ApprovalId, ApprovalState, MemberId, NewApproval, PermissionId};

impl SupervisorStore {
    /// Writes a new request in the state `open`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn open_approval(&self, approval: &NewApproval) -> StoreResult<Approval> {
        let _ = approval;
        Err(StoreError::NotImplemented)
    }

    /// `open` -> `allowed` or `denied`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the row is not open (an answer
    /// after a close), and [`StoreError::NotFound`] when it does not exist.
    pub async fn answer_approval(
        &self,
        id: &ApprovalId,
        state: ApprovalState,
        remember: bool,
        reason: Option<&str>,
    ) -> StoreResult<Approval> {
        let _ = (id, state, remember, reason);
        Err(StoreError::NotImplemented)
    }

    /// `open` -> `closed` for one request of the member, or for each open
    /// request of the member (`None`). Returns the closed rows.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn close_approvals(
        &self,
        member: &MemberId,
        permission: Option<&PermissionId>,
    ) -> StoreResult<Vec<Approval>> {
        let _ = (member, permission);
        Err(StoreError::NotImplemented)
    }

    /// Startup: each open row -> `closed`. No process of an earlier core
    /// lives (`docs/design.md`, section 4.5). Returns the closed rows.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn close_all_open_approvals(&self) -> StoreResult<Vec<Approval>> {
        Err(StoreError::NotImplemented)
    }
}

impl Store {
    /// The open requests of all rooms, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn open_approvals(&self) -> StoreResult<Vec<Approval>> {
        Err(StoreError::NotImplemented)
    }

    /// One row of `approvals`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn approval(&self, id: &ApprovalId) -> StoreResult<Option<Approval>> {
        let _ = id;
        Err(StoreError::NotImplemented)
    }

    /// The "Always allow" rules of a member that are not revoked.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn approval_rules(&self, member: &MemberId) -> StoreResult<Vec<Approval>> {
        let _ = member;
        Err(StoreError::NotImplemented)
    }

    /// Writes `revoked_at` of a rule. Rules only.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the row is not a rule that is
    /// not revoked.
    pub async fn revoke_rule(&self, id: &ApprovalId) -> StoreResult<()> {
        let _ = id;
        Err(StoreError::NotImplemented)
    }
}
