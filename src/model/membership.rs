//! Project membership, roles and invitations.
//!
//! Every project has exactly one owner (its creator) and any number of editors. Editors can do
//! everything with the project's content; only the owner manages people and deletes the project.
//! To an account that is not a member, the project and everything in it does not exist.

use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, Set,
};

use super::entity::{account, invitation, project, project_member};
use super::{Clock, ModelError, ModelResult};

/// A member's role in one project.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// Created the project; manages members and may delete it.
    Owner,
    /// Edits, builds and restores.
    Editor,
}

impl Role {
    /// Stored value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Editor => "editor",
        }
    }

    /// Parses a stored value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "owner" => Some(Self::Owner),
            "editor" => Some(Self::Editor),
            _ => None,
        }
    }
}

/// A member with their account.
#[derive(Debug, Clone)]
pub struct Member {
    /// The account.
    pub account: account::Model,
    /// The role in the project.
    pub role: Role,
}

/// A pending invitation as the owner sees it.
#[derive(Debug, Clone)]
pub struct SentInvitation {
    /// The invitation.
    pub invitation: invitation::Model,
    /// Who is invited.
    pub invitee: account::Model,
}

/// A pending invitation as the invitee sees it.
#[derive(Debug, Clone)]
pub struct ReceivedInvitation {
    /// The invitation.
    pub invitation: invitation::Model,
    /// The project.
    pub project: project::Model,
    /// Who sent it.
    pub inviter: account::Model,
}

async fn membership<C: ConnectionTrait>(
    db: &C,
    project_id: i64,
    account_id: i64,
) -> ModelResult<Option<project_member::Model>> {
    Ok(project_member::Entity::find_by_id((project_id, account_id))
        .one(db)
        .await?)
}

/// The role of `account_id` in `project_id`.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] (`project`) when the account is not a member, so a
/// non-member cannot tell whether the project exists.
pub async fn require<C: ConnectionTrait>(
    db: &C,
    project_id: i64,
    account_id: i64,
) -> ModelResult<Role> {
    membership(db, project_id, account_id)
        .await?
        .and_then(|m| Role::parse(&m.role))
        .ok_or(ModelError::NotFound("project"))
}

/// Like [`require`], and additionally demands the owner role.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] for non-members and [`ModelError::Forbidden`] for editors.
pub async fn require_owner<C: ConnectionTrait>(
    db: &C,
    project_id: i64,
    account_id: i64,
    action: &str,
) -> ModelResult<()> {
    match require(db, project_id, account_id).await? {
        Role::Owner => Ok(()),
        Role::Editor => Err(ModelError::Forbidden(format!(
            "Only the project owner can {action}."
        ))),
    }
}

/// Makes `account_id` the owner of a new project, inside the caller's transaction.
pub(crate) async fn add_owner_in<C: ConnectionTrait>(
    txn: &C,
    project_id: i64,
    account_id: i64,
    now: DateTime<Utc>,
) -> ModelResult<()> {
    project_member::ActiveModel {
        project_id: Set(project_id),
        account_id: Set(account_id),
        role: Set(Role::Owner.as_str().to_owned()),
        joined_at: Set(now),
    }
    .insert(txn)
    .await?;
    Ok(())
}

/// Ids of the projects `account_id` belongs to, with the role in each.
///
/// # Errors
///
/// Returns a database error.
pub async fn projects_of<C: ConnectionTrait>(
    db: &C,
    account_id: i64,
) -> ModelResult<Vec<(i64, Role)>> {
    Ok(project_member::Entity::find()
        .filter(project_member::Column::AccountId.eq(account_id))
        .all(db)
        .await?
        .into_iter()
        .filter_map(|m| Role::parse(&m.role).map(|role| (m.project_id, role)))
        .collect())
}

/// The members of a project: the owner first, then editors in joining order.
///
/// # Errors
///
/// Returns a database error.
pub async fn members<C: ConnectionTrait>(db: &C, project_id: i64) -> ModelResult<Vec<Member>> {
    let rows = project_member::Entity::find()
        .filter(project_member::Column::ProjectId.eq(project_id))
        .order_by_asc(project_member::Column::JoinedAt)
        .all(db)
        .await?;
    let mut members = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(role) = Role::parse(&row.role) else {
            continue;
        };
        let account = super::account::get(db, row.account_id).await?;
        members.push(Member { account, role });
    }
    members.sort_by_key(|m| m.role != Role::Owner);
    Ok(members)
}

/// Pending invitations of a project.
///
/// # Errors
///
/// Returns a database error.
pub async fn sent_invitations<C: ConnectionTrait>(
    db: &C,
    project_id: i64,
) -> ModelResult<Vec<SentInvitation>> {
    let rows = invitation::Entity::find()
        .filter(invitation::Column::ProjectId.eq(project_id))
        .order_by_asc(invitation::Column::Id)
        .all(db)
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for invitation in rows {
        let invitee = super::account::get(db, invitation.invitee_id).await?;
        out.push(SentInvitation {
            invitation,
            invitee,
        });
    }
    Ok(out)
}

/// Pending invitations addressed to `account_id`.
///
/// # Errors
///
/// Returns a database error.
pub async fn received_invitations<C: ConnectionTrait>(
    db: &C,
    account_id: i64,
) -> ModelResult<Vec<ReceivedInvitation>> {
    let rows = invitation::Entity::find()
        .filter(invitation::Column::InviteeId.eq(account_id))
        .order_by_desc(invitation::Column::Id)
        .all(db)
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for invitation in rows {
        let project = super::project::get(db, invitation.project_id).await?;
        let inviter = super::account::get(db, invitation.inviter_id).await?;
        out.push(ReceivedInvitation {
            invitation,
            project,
            inviter,
        });
    }
    Ok(out)
}

/// The owner invites an existing account by username.
///
/// # Errors
///
/// Returns [`ModelError::Forbidden`] for non-owners and [`ModelError::Invalid`] or
/// [`ModelError::Conflict`] for an unknown, own, member or already-invited username.
pub async fn invite(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    inviter_id: i64,
    raw_username: &str,
    clock: &dyn Clock,
) -> ModelResult<invitation::Model> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        require_owner(txn, project_id, inviter_id, "invite people").await?;
        let Some(invitee) = super::account::find_by_username(txn, raw_username).await? else {
            return Err(ModelError::invalid(format!(
                "There is no account named `{}`.",
                raw_username.trim()
            )));
        };
        if invitee.id == inviter_id {
            return Err(ModelError::invalid("You are already the owner."));
        }
        if membership(txn, project_id, invitee.id).await?.is_some() {
            return Err(ModelError::Conflict(format!(
                "{} is already a member.",
                invitee.username
            )));
        }
        let pending = invitation::Entity::find()
            .filter(invitation::Column::ProjectId.eq(project_id))
            .filter(invitation::Column::InviteeId.eq(invitee.id))
            .one(txn)
            .await?;
        if pending.is_some() {
            return Err(ModelError::Conflict(format!(
                "{} has already been invited.",
                invitee.username
            )));
        }
        Ok(invitation::ActiveModel {
            project_id: Set(project_id),
            invitee_id: Set(invitee.id),
            inviter_id: Set(inviter_id),
            created_at: Set(super::now(clock)?),
            ..Default::default()
        }
        .insert(txn)
        .await?)
    })
    .await
}

async fn invitation_for<C: ConnectionTrait>(
    txn: &C,
    invitation_id: i64,
    invitee_id: i64,
) -> ModelResult<invitation::Model> {
    invitation::Entity::find_by_id(invitation_id)
        .one(txn)
        .await?
        .filter(|i| i.invitee_id == invitee_id)
        .ok_or(ModelError::NotFound("invitation"))
}

/// The invitee accepts and becomes an editor. Returns the project id.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] when the invitation is not addressed to `account_id`.
pub async fn accept(
    db: &sea_orm::DatabaseConnection,
    invitation_id: i64,
    account_id: i64,
    clock: &dyn Clock,
) -> ModelResult<i64> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let invitation = invitation_for(txn, invitation_id, account_id).await?;
        if membership(txn, invitation.project_id, account_id)
            .await?
            .is_none()
        {
            project_member::ActiveModel {
                project_id: Set(invitation.project_id),
                account_id: Set(account_id),
                role: Set(Role::Editor.as_str().to_owned()),
                joined_at: Set(super::now(clock)?),
            }
            .insert(txn)
            .await?;
        }
        invitation::Entity::delete_by_id(invitation.id)
            .exec(txn)
            .await?;
        Ok(invitation.project_id)
    })
    .await
}

/// The invitee declines.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] when the invitation is not addressed to `account_id`.
pub async fn decline(
    db: &sea_orm::DatabaseConnection,
    invitation_id: i64,
    account_id: i64,
) -> ModelResult<()> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        let invitation = invitation_for(txn, invitation_id, account_id).await?;
        invitation::Entity::delete_by_id(invitation.id)
            .exec(txn)
            .await?;
        Ok(())
    })
    .await
}

/// The owner withdraws a pending invitation.
///
/// # Errors
///
/// Returns [`ModelError::Forbidden`] for non-owners or [`ModelError::NotFound`].
pub async fn revoke(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    invitation_id: i64,
    actor_id: i64,
) -> ModelResult<()> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        require_owner(txn, project_id, actor_id, "withdraw invitations").await?;
        let deleted = invitation::Entity::delete_many()
            .filter(invitation::Column::Id.eq(invitation_id))
            .filter(invitation::Column::ProjectId.eq(project_id))
            .exec(txn)
            .await?;
        if deleted.rows_affected == 0 {
            return Err(ModelError::NotFound("invitation"));
        }
        Ok(())
    })
    .await
}

/// The owner removes an editor.
///
/// # Errors
///
/// Returns [`ModelError::Forbidden`] for non-owners, [`ModelError::Invalid`] for the owner, or
/// [`ModelError::NotFound`].
pub async fn remove(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    actor_id: i64,
    account_id: i64,
) -> ModelResult<()> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        require_owner(txn, project_id, actor_id, "remove members").await?;
        match require(txn, project_id, account_id).await {
            Ok(Role::Owner) => Err(ModelError::invalid(
                "The owner cannot be removed. Delete the project instead.",
            )),
            Ok(Role::Editor) => {
                project_member::Entity::delete_by_id((project_id, account_id))
                    .exec(txn)
                    .await?;
                Ok(())
            }
            Err(ModelError::NotFound(_)) => Err(ModelError::NotFound("member")),
            Err(other) => Err(other),
        }
    })
    .await
}

/// An editor leaves a project.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] for the owner, or [`ModelError::NotFound`] for non-members.
pub async fn leave(
    db: &sea_orm::DatabaseConnection,
    project_id: i64,
    account_id: i64,
) -> ModelResult<()> {
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        match require(txn, project_id, account_id).await? {
            Role::Owner => Err(ModelError::invalid(
                "The owner cannot leave the project. Delete it instead.",
            )),
            Role::Editor => {
                project_member::Entity::delete_by_id((project_id, account_id))
                    .exec(txn)
                    .await?;
                Ok(())
            }
        }
    })
    .await
}
