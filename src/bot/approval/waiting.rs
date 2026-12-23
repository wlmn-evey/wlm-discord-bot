//! Who is waiting to be let into the server. Everything that lists or counts them asks here, so
//! that the numbers agree.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use serenity::{Guild, GuildId, GuildMemberFlags, Member, RoleId};
use tracing::warn;

use crate::db::guilds::ResolvedGuildConfig;
use crate::state::AppState;

use super::{
    ExistingMemberPolicy, is_member_stranded_roleless, is_restricted_role, is_staff_member,
    load_effective_grandfather_cutoff, member_joined_at_utc,
};

/// Decides who is waiting to be let in, by the server's settings at the moment it was loaded.
pub(crate) struct WaitingRule<'a> {
    state: &'a AppState,
    gcfg: Arc<ResolvedGuildConfig>,
    joined_before_approval: Option<DateTime<Utc>>,
}

/// Someone who is waiting to be let in.
pub(crate) struct Waiting {
    /// They have no roles at all, so the bot must have missed them when they joined.
    pub(crate) stranded: bool,
}

/// Why someone isn't waiting to be let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotWaiting {
    /// The server doesn't use approval.
    NotUsed,
    Bot,
    Owner,
    /// They haven't accepted the server's rules in Discord yet.
    StillScreening,
    /// They only have temporary access.
    Guest,
    AlreadyIn,
    /// Moderators are holding them back, for example with a "Muted" role.
    Restricted,
    /// They have other roles, are on the team, or joined before approval was switched on.
    NotInWaitingRoom,
}

impl<'a> WaitingRule<'a> {
    pub(crate) async fn load(state: &'a AppState, guild_id: GuildId) -> sqlx::Result<Self> {
        let gcfg = state.try_guild_config(guild_id.get()).await?;
        let joined_before_approval =
            load_effective_grandfather_cutoff(&state.pool, guild_id.get(), &gcfg).await?;
        Ok(Self {
            state,
            gcfg,
            joined_before_approval,
        })
    }

    /// Takes in what has changed in the settings. If they can't be read right now, the ones from
    /// before stay in use.
    pub(crate) async fn refresh(&mut self) {
        let guild_id = GuildId::new(self.gcfg.guild_id);
        match Self::load(self.state, guild_id).await {
            Ok(rule) => *self = rule,
            Err(err) => {
                warn!(%guild_id, error = %err, "Couldn't check the approval settings again")
            }
        }
    }

    /// The server's settings that this goes by.
    pub(crate) fn settings(&self) -> &Arc<ResolvedGuildConfig> {
        &self.gcfg
    }

    /// Someone who can't get in yet is waiting, also if the bot can't let them in at the moment
    /// because the waiting room's channel or a role isn't set anymore.
    pub(crate) fn check(&self, guild: &Guild, member: &Member) -> Result<Waiting, NotWaiting> {
        if !self.gcfg.approval_enabled {
            return Err(NotWaiting::NotUsed);
        }
        if member.user.bot() {
            return Err(NotWaiting::Bot);
        }
        if member.user.id == guild.owner_id {
            return Err(NotWaiting::Owner);
        }
        if member.pending() {
            return Err(NotWaiting::StillScreening);
        }
        if member.flags.contains(GuildMemberFlags::IS_GUEST) {
            return Err(NotWaiting::Guest);
        }

        let has =
            |role: Option<u64>| role.is_some_and(|id| member.roles.contains(&RoleId::new(id)));
        let has_unapproved_role = has(self.gcfg.approval_unapproved_role_id);
        let has_member_role = has(self.gcfg.approval_member_role_id);
        if has_member_role && !has_unapproved_role {
            return Err(NotWaiting::AlreadyIn);
        }
        let is_restricted = member.roles.iter().any(|role| {
            let name = guild.roles.get(role).map(|role| role.name.as_str());
            is_restricted_role(role.get(), name, &self.gcfg)
        });
        if is_restricted {
            return Err(NotWaiting::Restricted);
        }
        if has_unapproved_role {
            return Ok(Waiting { stranded: false });
        }

        let is_staff = is_staff_member(
            &self.state.config,
            &self.gcfg,
            member.user.id.get(),
            &member.roles,
            guild.member_permissions(member),
        );
        let is_stranded = self.gcfg.approval_member_role_id.is_some()
            && is_member_stranded_roleless(
                has_unapproved_role,
                has_member_role,
                member.roles.is_empty(),
                is_staff,
                is_restricted,
                member_joined_at_utc(member),
                ExistingMemberPolicy::from_config(&self.gcfg.approval_existing_member_policy),
                self.joined_before_approval,
            );
        if is_stranded {
            Ok(Waiting { stranded: true })
        } else {
            Err(NotWaiting::NotInWaitingRoom)
        }
    }
}
