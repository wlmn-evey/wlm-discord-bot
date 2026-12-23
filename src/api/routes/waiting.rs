use axum::Json;
use axum::extract::State;
use serenity::model::id::{GuildId, UserId};

use crate::api::auth::{ApiError, StaffAuth};
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;
use crate::waiting::{self, Viewer, WaitingList};

/// `GET /api/waiting`: everything that is waiting for someone on the team, as far as this person may
/// see it.
pub async fn get_waiting(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<WaitingList>, ApiError> {
    let guild_id = GuildId::new(staff.require_guild_id()?);
    let viewer = Viewer {
        user_id: parse_snowflake(&staff.user_id)
            .ok()
            .map(|id| UserId::new(id.get())),
        can: staff.capabilities,
    };
    Ok(Json(waiting::load(&state, guild_id, viewer).await))
}
