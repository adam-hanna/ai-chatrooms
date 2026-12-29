//! The reads and writes of `approvals` (`docs/design-m3.md`, sections 4.1,
//! 4.2 and 7; PRD 4 F6, 10).
//!
//! `approvals` is a supervisor table: the member actors write it through
//! [`SupervisorStore`]. `revoke_rule` is the one write of a command: no other
//! code writes a rule after its answer, and the actor reads the rules again
//! on `RulesChanged` (section 7.2).
//!
//! The partial indexes of section 4.1 hold literals (`state = 'open'`,
//! `remember = 1 AND revoked_at IS NULL`). SQLite uses a partial index only
//! when the query has the same terms, so the queries here hold the same
//! literals and do not bind them. A test checks each query plan.

use super::rows::{self, approval_columns};
use super::{Store, StoreError, StoreResult, SupervisorStore};
use crate::model::{
    Approval, ApprovalId, ApprovalOwner, ApprovalState, MemberId, NewApproval, NewRule,
    PermissionId,
};

/// The open requests of all rooms, oldest first. It uses `approvals_open`.
pub(super) const OPEN_APPROVALS: &str = concat!(
    "SELECT ",
    approval_columns!(),
    " FROM approvals INDEXED BY approvals_open WHERE state = 'open' \
     ORDER BY created_at, rowid"
);

/// Closes the open requests of one member. `?3` is the permission ID, or
/// `NULL` for each open request. It uses `approvals_open`.
pub(super) const CLOSE_APPROVALS: &str = concat!(
    "UPDATE approvals SET state = ?1 \
     WHERE member_id = ?2 AND state = 'open' AND (?3 IS NULL OR permission_id = ?3) \
     RETURNING ",
    approval_columns!()
);

/// The rules of one member. It uses `approval_rules`.
pub(super) const APPROVAL_RULES: &str = concat!(
    "SELECT ",
    approval_columns!(),
    " FROM approvals WHERE member_id = ? AND remember = 1 AND revoked_at IS NULL \
     ORDER BY created_at, rowid"
);

/// Sorts rows of `RETURNING` (SQLite gives no order) oldest first.
fn oldest_first(mut approvals: Vec<Approval>) -> Vec<Approval> {
    approvals.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    approvals
}

impl SupervisorStore {
    /// Writes a new request in the state `open`, with a new ID.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the member does not exist, and
    /// [`StoreError::Conflict`] when the member is not a member of the room
    /// of the request, or is removed.
    pub async fn open_approval(&self, approval: &NewApproval) -> StoreResult<Approval> {
        let member = &approval.member_id;
        let mut tx = rows::begin_write(&self.writer).await?;
        let found: Option<(String, Option<i64>)> =
            sqlx::query_as("SELECT room_id, removed_at FROM members WHERE id = ?")
                .bind(member.as_str())
                .fetch_optional(&mut *tx)
                .await?;
        match found {
            None => return Err(StoreError::NotFound(format!("member {member}"))),
            Some((room, _)) if room != approval.room_id.as_str() => {
                return Err(StoreError::Conflict(format!(
                    "member {member} is not a member of room {}",
                    approval.room_id
                )));
            }
            Some((_, Some(at))) => {
                return Err(StoreError::Conflict(format!(
                    "member {member} is removed since {at}"
                )));
            }
            Some(_) => {}
        }
        let row = sqlx::query(concat!(
            "INSERT INTO approvals (id, member_id, room_id, turn_id, permission_id, tool, \
               input_json, match_key, note, state, remember, created_at, shell_line, \
               unsandboxed) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?) RETURNING ",
            approval_columns!()
        ))
        .bind(ApprovalId::new_v7().as_str())
        .bind(member.as_str())
        .bind(approval.room_id.as_str())
        .bind(approval.turn_id.as_ref().map(|turn| turn.as_str()))
        .bind(approval.permission_id.as_str())
        .bind(&approval.tool)
        .bind(&approval.input_json)
        .bind(&approval.match_key)
        .bind(approval.note.as_deref())
        .bind(ApprovalState::Open.as_str())
        .bind(self.clock.now())
        .bind(approval.shell_line.as_deref())
        .bind(approval.unsandboxed)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| {
            rows::write_error(
                error,
                || format!("an approval of member {member} has the same ID"),
                || {
                    format!(
                        "member {member} or room {} does not exist",
                        approval.room_id
                    )
                },
            )
        })?;
        let approval = rows::approval_from_row(&row)?;
        tx.commit().await?;
        Ok(approval)
    }

    /// `open` -> `allowed` or `denied`, with `answered_at`. `rule` makes the
    /// row an "Always allow" rule (`remember = 1`); only `allowed` can have
    /// it. #499: a prefix rule also writes its starts to `rule_starts`; an
    /// exact rule leaves `rule_starts` `NULL`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Conflict`] when the row is not open (an answer
    /// after a close), when `state` is not `allowed` or `denied`, when a rule
    /// comes with `denied`, or when a prefix rule has no start or an empty
    /// start. Returns [`StoreError::NotFound`] when the row does not exist.
    pub async fn answer_approval(
        &self,
        id: &ApprovalId,
        state: ApprovalState,
        rule: Option<&NewRule>,
        reason: Option<&str>,
    ) -> StoreResult<Approval> {
        let remember = rule.is_some();
        let starts = match rule.and_then(NewRule::starts) {
            Some(starts) if starts.is_empty() || starts.iter().any(Vec::is_empty) => {
                return Err(StoreError::Conflict(
                    "a prefix rule needs a start of at least one word for each command".to_owned(),
                ));
            }
            Some(starts) => Some(rows::to_json(starts, "rule_starts")?),
            None => None,
        };
        match state {
            ApprovalState::Allowed => {}
            ApprovalState::Denied if !remember => {}
            ApprovalState::Denied => {
                return Err(StoreError::Conflict(
                    "only an allowed request can be a rule".to_owned(),
                ));
            }
            other => {
                return Err(StoreError::Conflict(format!(
                    "{other} is not an answer to a request"
                )));
            }
        }
        let mut tx = rows::begin_write(&self.writer).await?;
        let row = sqlx::query(concat!(
            "UPDATE approvals SET state = ?, remember = ?, reason = ?, answered_at = ?, \
               rule_starts = ? \
             WHERE id = ? AND state = 'open' RETURNING ",
            approval_columns!()
        ))
        .bind(state.as_str())
        .bind(remember)
        .bind(reason)
        .bind(self.clock.now())
        .bind(starts)
        .bind(id.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            let current: Option<String> =
                sqlx::query_scalar("SELECT state FROM approvals WHERE id = ?")
                    .bind(id.as_str())
                    .fetch_optional(&mut *tx)
                    .await?;
            return Err(match current {
                None => StoreError::NotFound(format!("approval {id}")),
                Some(current) => {
                    StoreError::Conflict(format!("approval {id} is {current}, not open"))
                }
            });
        };
        let approval = rows::approval_from_row(&row)?;
        tx.commit().await?;
        Ok(approval)
    }

    /// `open` -> `closed` for one request of the member, or for each open
    /// request of the member (`None`). Returns the closed rows, oldest
    /// first. A request that is not open does not change.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn close_approvals(
        &self,
        member: &MemberId,
        permission: Option<&PermissionId>,
    ) -> StoreResult<Vec<Approval>> {
        let rows = sqlx::query(CLOSE_APPROVALS)
            .bind(ApprovalState::Closed.as_str())
            .bind(member.as_str())
            .bind(permission.map(|permission| permission.as_str()))
            .fetch_all(&self.writer)
            .await?;
        let closed = rows
            .iter()
            .map(rows::approval_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        Ok(oldest_first(closed))
    }

    /// Startup: each open row -> `closed`. No process of an earlier core
    /// lives (`docs/design.md`, section 4.5). Returns the closed rows, oldest
    /// first.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn close_all_open_approvals(&self) -> StoreResult<Vec<Approval>> {
        let rows = sqlx::query(concat!(
            "UPDATE approvals SET state = ? WHERE state = 'open' RETURNING ",
            approval_columns!()
        ))
        .bind(ApprovalState::Closed.as_str())
        .fetch_all(&self.writer)
        .await?;
        let closed = rows
            .iter()
            .map(rows::approval_from_row)
            .collect::<StoreResult<Vec<_>>>()?;
        Ok(oldest_first(closed))
    }
}

impl Store {
    /// The open requests of all rooms, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn open_approvals(&self) -> StoreResult<Vec<Approval>> {
        let rows = sqlx::query(OPEN_APPROVALS).fetch_all(&self.reader).await?;
        rows.iter().map(rows::approval_from_row).collect()
    }

    /// The facts of the member of a request that the tray shows: the name of
    /// the member, the name of its room and its working directory, in one
    /// read (review round 1 of PR #298). `None` when the member is missing.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn approval_owner(&self, member: &MemberId) -> StoreResult<Option<ApprovalOwner>> {
        let row: Option<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT members.name, rooms.name, members.cwd FROM members \
             JOIN rooms ON rooms.id = members.room_id WHERE members.id = ?",
        )
        .bind(member.as_str())
        .fetch_optional(&self.reader)
        .await?;
        Ok(row.map(|(member_name, room_name, cwd)| ApprovalOwner {
            member_name,
            room_name,
            cwd,
        }))
    }

    /// One row of `approvals`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn approval(&self, id: &ApprovalId) -> StoreResult<Option<Approval>> {
        let row = sqlx::query(concat!(
            "SELECT ",
            approval_columns!(),
            " FROM approvals WHERE id = ?"
        ))
        .bind(id.as_str())
        .fetch_optional(&self.reader)
        .await?;
        row.as_ref().map(rows::approval_from_row).transpose()
    }

    /// The "Always allow" rules of a member that are not revoked, oldest
    /// first.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn approval_rules(&self, member: &MemberId) -> StoreResult<Vec<Approval>> {
        let rows = sqlx::query(APPROVAL_RULES)
            .bind(member.as_str())
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(rows::approval_from_row).collect()
    }

    /// Writes `revoked_at` of a rule. Rules only.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the row is not a rule that is
    /// not revoked.
    pub async fn revoke_rule(&self, id: &ApprovalId) -> StoreResult<()> {
        let result = sqlx::query(
            "UPDATE approvals SET revoked_at = ? \
             WHERE id = ? AND remember = 1 AND revoked_at IS NULL",
        )
        .bind(self.clock.now())
        .bind(id.as_str())
        .execute(&self.writer)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("rule {id}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::HubWriter;
    use super::super::hub::testing::{agent, human, open, room};
    use super::*;
    use crate::model::{Member, Room, TurnId};

    /// A store with two rooms: `alpha` with the agents `a` and `b`, `beta`
    /// with the agent `c`.
    async fn setup() -> (tempfile::TempDir, Store, HubWriter, Room, [Member; 3]) {
        let (dir, store, mut writer) = open().await;
        let (alpha, beta) = (room("alpha"), room("beta"));
        let (a, b, c) = (agent(&alpha, "a"), agent(&alpha, "b"), agent(&beta, "c"));
        writer
            .create_room(&alpha, &[human(&alpha), a.clone(), b.clone()])
            .await
            .unwrap();
        writer
            .create_room(&beta, &[human(&beta), c.clone()])
            .await
            .unwrap();
        (dir, store, writer, alpha, [a, b, c])
    }

    fn request(member: &Member, permission: &str) -> NewApproval {
        NewApproval {
            member_id: member.id.clone(),
            room_id: member.room_id.clone(),
            turn_id: Some(TurnId::from("turn")),
            permission_id: PermissionId::from(permission),
            tool: "Bash".to_owned(),
            input_json: r#"{"command":"touch x"}"#.to_owned(),
            match_key: format!(r#"{{"command":"touch x","tool":"Bash","p":"{permission}"}}"#),
            note: Some("a note".to_owned()),
            shell_line: Some("touch x".to_owned()),
            unsandboxed: false,
        }
    }

    #[tokio::test]
    async fn open_approval_writes_an_open_row_that_the_reads_give() {
        let (_dir, store, _writer, _alpha, [a, _b, c]) = setup().await;
        let supervisor = store.supervisor();
        let first = supervisor.open_approval(&request(&a, "p1")).await.unwrap();
        let second = supervisor.open_approval(&request(&c, "p2")).await.unwrap();
        assert_eq!(first.state, ApprovalState::Open);
        assert_eq!(first.permission_id, PermissionId::from("p1"));
        assert_eq!(first.input_json, request(&a, "p1").input_json);
        assert_eq!(first.note.as_deref(), Some("a note"));
        assert!(!first.remember);
        assert_eq!((first.answered_at, first.revoked_at), (None, None));
        assert_ne!(first.id, second.id);
        assert_eq!(
            store.approval(&first.id).await.unwrap(),
            Some(first.clone())
        );
        assert_eq!(
            store.approval(&ApprovalId::from("none")).await.unwrap(),
            None
        );
        // All rooms, oldest first.
        assert_eq!(store.open_approvals().await.unwrap(), [first, second]);
    }

    #[tokio::test]
    async fn approval_owner_gives_the_names_of_the_member_and_its_room() {
        let (_dir, store, _writer, alpha, [a, _b, c]) = setup().await;
        assert_eq!(
            store.approval_owner(&a.id).await.unwrap(),
            Some(ApprovalOwner {
                member_name: a.name.clone(),
                room_name: alpha.name.clone(),
                cwd: a.cwd.clone(),
            })
        );
        let owner = store.approval_owner(&c.id).await.unwrap().unwrap();
        assert_eq!(
            (owner.member_name, owner.room_name),
            ("c".to_owned(), "beta".to_owned())
        );
        assert_eq!(
            store.approval_owner(&MemberId::from("none")).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn open_approval_refuses_a_member_that_is_missing_removed_or_of_another_room() {
        let (_dir, store, mut writer, alpha, [a, b, c]) = setup().await;
        let supervisor = store.supervisor();
        let mut missing = request(&a, "p1");
        missing.member_id = MemberId::from("none");
        assert!(matches!(
            supervisor.open_approval(&missing).await,
            Err(StoreError::NotFound(_))
        ));
        let mut other_room = request(&c, "p1");
        other_room.room_id = alpha.id.clone();
        assert!(matches!(
            supervisor.open_approval(&other_room).await,
            Err(StoreError::Conflict(_))
        ));
        writer.remove_member(&b.id, 5).await.unwrap();
        assert!(matches!(
            supervisor.open_approval(&request(&b, "p1")).await,
            Err(StoreError::Conflict(_))
        ));
        assert!(store.open_approvals().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn answer_approval_moves_an_open_row_once() {
        let (_dir, store, _writer, _alpha, [a, _b, _c]) = setup().await;
        let supervisor = store.supervisor();
        let once = supervisor.open_approval(&request(&a, "p1")).await.unwrap();
        let rule = supervisor.open_approval(&request(&a, "p2")).await.unwrap();
        let denied = supervisor.open_approval(&request(&a, "p3")).await.unwrap();

        let allowed = supervisor
            .answer_approval(&once.id, ApprovalState::Allowed, None, None)
            .await
            .unwrap();
        assert_eq!(allowed.state, ApprovalState::Allowed);
        assert!(!allowed.remember);
        assert!(allowed.answered_at.is_some());
        let kept = supervisor
            .answer_approval(
                &rule.id,
                ApprovalState::Allowed,
                Some(&NewRule::Exact),
                None,
            )
            .await
            .unwrap();
        assert!(kept.remember);
        let refused = supervisor
            .answer_approval(&denied.id, ApprovalState::Denied, None, Some("no"))
            .await
            .unwrap();
        assert_eq!(refused.state, ApprovalState::Denied);
        assert_eq!(refused.reason.as_deref(), Some("no"));
        assert_eq!(store.approval(&denied.id).await.unwrap(), Some(refused));

        // A second answer, an unknown row, and answers that are not valid.
        assert!(matches!(
            supervisor
                .answer_approval(&once.id, ApprovalState::Denied, None, None)
                .await,
            Err(StoreError::Conflict(_))
        ));
        assert!(matches!(
            supervisor
                .answer_approval(
                    &ApprovalId::from("none"),
                    ApprovalState::Allowed,
                    None,
                    None
                )
                .await,
            Err(StoreError::NotFound(_))
        ));
        let open = supervisor.open_approval(&request(&a, "p4")).await.unwrap();
        let empty = NewRule::Prefix(Vec::new());
        let empty_start = NewRule::Prefix(vec![Vec::new()]);
        for (state, rule) in [
            (ApprovalState::Open, None),
            (ApprovalState::Closed, None),
            (ApprovalState::Denied, Some(&NewRule::Exact)),
            (ApprovalState::Allowed, Some(&empty)),
            (ApprovalState::Allowed, Some(&empty_start)),
        ] {
            assert!(
                matches!(
                    supervisor
                        .answer_approval(&open.id, state, rule, None)
                        .await,
                    Err(StoreError::Conflict(_))
                ),
                "{state} {rule:?}"
            );
        }
        assert_eq!(store.open_approvals().await.unwrap(), [open]);
        assert_eq!(store.approval_rules(&a.id).await.unwrap(), [kept]);
    }

    #[tokio::test]
    async fn close_approvals_closes_one_request_or_each_open_request_of_the_member() {
        let (_dir, store, _writer, _alpha, [a, b, c]) = setup().await;
        let supervisor = store.supervisor();
        let p1 = supervisor.open_approval(&request(&a, "p1")).await.unwrap();
        let p2 = supervisor.open_approval(&request(&a, "p2")).await.unwrap();
        let p3 = supervisor.open_approval(&request(&a, "p3")).await.unwrap();
        let other = supervisor.open_approval(&request(&b, "p2")).await.unwrap();
        let answered = supervisor.open_approval(&request(&a, "p4")).await.unwrap();
        supervisor
            .answer_approval(&answered.id, ApprovalState::Allowed, None, None)
            .await
            .unwrap();

        let closed = supervisor
            .close_approvals(&a.id, Some(&PermissionId::from("p2")))
            .await
            .unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].id, p2.id);
        assert_eq!(closed[0].state, ApprovalState::Closed);
        // An answer after the close.
        assert!(matches!(
            supervisor
                .answer_approval(&p2.id, ApprovalState::Allowed, None, None)
                .await,
            Err(StoreError::Conflict(_))
        ));
        // A request that is not open does not change.
        assert!(
            supervisor
                .close_approvals(&a.id, Some(&PermissionId::from("p4")))
                .await
                .unwrap()
                .is_empty()
        );

        let closed = supervisor.close_approvals(&a.id, None).await.unwrap();
        let ids: Vec<_> = closed.iter().map(|row| row.id.clone()).collect();
        assert_eq!(ids, [p1.id, p3.id]);
        assert_eq!(
            store.approval(&answered.id).await.unwrap().unwrap().state,
            ApprovalState::Allowed
        );
        assert_eq!(
            store.open_approvals().await.unwrap(),
            std::slice::from_ref(&other)
        );

        let late = supervisor.open_approval(&request(&c, "p9")).await.unwrap();
        let closed = supervisor.close_all_open_approvals().await.unwrap();
        let ids: Vec<_> = closed.iter().map(|row| row.id.clone()).collect();
        assert_eq!(ids, [other.id, late.id]);
        assert!(store.open_approvals().await.unwrap().is_empty());
        assert!(
            supervisor
                .close_all_open_approvals()
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn revoke_rule_removes_a_rule_and_only_a_rule() {
        let (_dir, store, _writer, _alpha, [a, b, _c]) = setup().await;
        let supervisor = store.supervisor();
        let mut rules = Vec::new();
        for (member, permission) in [(&a, "p1"), (&a, "p2"), (&b, "p3")] {
            let row = supervisor
                .open_approval(&request(member, permission))
                .await
                .unwrap();
            rules.push(
                supervisor
                    .answer_approval(&row.id, ApprovalState::Allowed, Some(&NewRule::Exact), None)
                    .await
                    .unwrap(),
            );
        }
        let once = supervisor.open_approval(&request(&a, "p4")).await.unwrap();
        supervisor
            .answer_approval(&once.id, ApprovalState::Allowed, None, None)
            .await
            .unwrap();
        assert_eq!(
            store.approval_rules(&a.id).await.unwrap(),
            rules[..2].to_vec()
        );

        store.revoke_rule(&rules[0].id).await.unwrap();
        assert_eq!(
            store.approval_rules(&a.id).await.unwrap(),
            rules[1..2].to_vec()
        );
        assert!(
            store
                .approval(&rules[0].id)
                .await
                .unwrap()
                .unwrap()
                .revoked_at
                .is_some()
        );
        for id in [&rules[0].id, &once.id, &ApprovalId::from("none")] {
            assert!(matches!(
                store.revoke_rule(id).await,
                Err(StoreError::NotFound(_))
            ));
        }
        assert_eq!(
            store.approval_rules(&b.id).await.unwrap(),
            [rules[2].clone()]
        );
    }

    /// #499: a prefix rule keeps its starts, its shell line and its sandbox
    /// fact; an exact rule keeps no starts.
    #[tokio::test]
    async fn a_prefix_rule_keeps_its_starts_and_an_exact_rule_keeps_none() {
        let (_dir, store, _writer, _alpha, [a, _b, _c]) = setup().await;
        let supervisor = store.supervisor();
        let mut new = request(&a, "p1");
        new.unsandboxed = true;
        let row = supervisor.open_approval(&new).await.unwrap();
        assert_eq!(row.shell_line.as_deref(), Some("touch x"));
        assert!(row.unsandboxed);
        assert_eq!(row.rule_starts, None);
        let starts = vec![vec!["git".to_owned(), "commit".to_owned()]];
        let prefix = supervisor
            .answer_approval(
                &row.id,
                ApprovalState::Allowed,
                Some(&NewRule::Prefix(starts.clone())),
                None,
            )
            .await
            .unwrap();
        assert!(prefix.remember);
        assert_eq!(prefix.rule_starts, Some(starts.clone()));
        let exact = supervisor.open_approval(&request(&a, "p2")).await.unwrap();
        let exact = supervisor
            .answer_approval(
                &exact.id,
                ApprovalState::Allowed,
                Some(&NewRule::Exact),
                None,
            )
            .await
            .unwrap();
        assert_eq!(exact.rule_starts, None);
        let rules = store.approval_rules(&a.id).await.unwrap();
        assert_eq!(rules, [prefix, exact]);
        let view = crate::model::ApprovalRuleView::from_approval(&rules[0]);
        assert_eq!(view.kind, crate::model::RuleKind::Prefix);
        assert_eq!(view.starts, starts);
        assert!(view.unsandboxed);
        let view = crate::model::ApprovalRuleView::from_approval(&rules[1]);
        assert_eq!(view.kind, crate::model::RuleKind::Exact);
        assert!(view.starts.is_empty());
    }

    /// #499: a rule of `v0.1.0`, written before the migration, reads as an
    /// exact rule with no shell line after it.
    /// The query plan of `query`, with `binds` as its parameters.
    async fn plan_of(store: &Store, query: &str, binds: &[&str]) -> Vec<String> {
        let mut plan = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {query}")));
        for bind in binds {
            plan = plan.bind(*bind);
        }
        plan.fetch_all(&store.writer)
            .await
            .unwrap()
            .iter()
            .map(|row| rows::get_text(row, "detail").unwrap())
            .collect()
    }

    #[tokio::test]
    async fn the_approval_queries_use_their_indexes() {
        let (_dir, store, _writer) = open().await;
        for (query, binds, index) in [
            (OPEN_APPROVALS, &[][..], "approvals_open"),
            (CLOSE_APPROVALS, &["closed", "m", "p"][..], "approvals_open"),
            (APPROVAL_RULES, &["m"][..], "approval_rules"),
        ] {
            let plan = plan_of(&store, query, binds).await;
            let text = plan.join("\n");
            assert!(
                plan.iter().any(|step| step.contains(index)),
                "{query}: {text}"
            );
            assert!(
                !plan
                    .iter()
                    .any(|step| step.starts_with("SCAN approvals") && !step.contains(index)),
                "{query}: {text}"
            );
        }
        // The literal of the partial index is the text of the enum.
        let open = format!("state = '{}'", ApprovalState::Open);
        assert!(OPEN_APPROVALS.contains(&open) && CLOSE_APPROVALS.contains(&open));
    }
}
