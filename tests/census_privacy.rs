mod common;

use sqlx::PgPool;
use wlm_discord_bot::db::{networks, onboarding::census, privacy};

const A: u64 = 100_000_000_000_000_001;
const B: u64 = 100_000_000_000_000_002;
const C: u64 = 100_000_000_000_000_003;
const MEMBER: u64 = 200_000_000_000_000_001;
const ROLE: i64 = 300_000_000_000_000_001;

async fn shared_servers(pool: &PgPool) -> String {
    let network_id: i64 = sqlx::query_scalar(
        "INSERT INTO community_networks(slug, name, share_privacy_preferences)
         VALUES ('test-servers', 'Test servers', TRUE) RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO guilds(guild_id, network_id) VALUES ($1,$4),($2,$4),($3,NULL)")
        .bind(A as i64)
        .bind(B as i64)
        .bind(C as i64)
        .bind(network_id)
        .execute(pool)
        .await
        .unwrap();
    networks::network_scope_key(network_id)
}

async fn question(pool: &PgPool, guild: u64, label: &str, role: i64) -> (i64, i64) {
    let cat: i64 = sqlx::query_scalar(
        "INSERT INTO onboarding_census_categories (guild_id,name) VALUES ($1,$2) RETURNING id",
    )
    .bind(guild as i64)
    .bind(label)
    .fetch_one(pool)
    .await
    .unwrap();
    let opt = sqlx::query_scalar(
        "INSERT INTO onboarding_census_options(guild_id,category_id,label,role_id)
         VALUES ($1,$2,'Example',$3) RETURNING id",
    )
    .bind(guild as i64)
    .bind(cat)
    .bind(role)
    .fetch_one(pool)
    .await
    .unwrap();
    (cat, opt)
}

async fn save(pool: &PgPool, guild: u64, label: &str, role: i64) -> (i64, i64) {
    let (cat, opt) = question(pool, guild, label, role).await;
    census::replace_member_category_responses(pool, guild, MEMBER, cat, &[opt])
        .await
        .unwrap();
    (cat, opt)
}

async fn mark_assigned(pool: &PgPool, guild: u64, role: i64) {
    sqlx::query(
        "INSERT INTO onboarding_census_role_grants(guild_id,user_id,role_id,state)
         VALUES ($1,$2,$3,'owned')",
    )
    .bind(guild as i64)
    .bind(MEMBER as i64)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
}

async fn pending(pool: &PgPool, guild: u64) -> i64 {
    census::pending_role_cleanup_count(pool, guild, MEMBER)
        .await
        .unwrap()
}

#[tokio::test]
async fn shared_withdrawal_removes_answers_and_queues_only_owned_roles() {
    let pool = common::test_pool().await;
    let net = shared_servers(&pool).await;
    for (gid, role) in [(A, ROLE), (B, ROLE + 1), (C, ROLE + 2)] {
        save(&pool, gid, "First", role).await;
        mark_assigned(&pool, gid, role).await;
    }
    // A preexisting or historical assignment has no ownership marker.
    save(&pool, A, "Already held", ROLE + 3).await;
    assert!(
        privacy::revoke_consent_for_guild(&pool, A, MEMBER, "census_data")
            .await
            .unwrap()
    );
    assert!(
        privacy::is_restricted(&pool, &net, MEMBER, "census_data")
            .await
            .unwrap()
    );
    for gid in [A, B] {
        assert!(
            census::get_member_selected_option_ids(&pool, gid, MEMBER)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(pending(&pool, gid).await, 2);
        assert!(
            privacy::list_active_restrictions(&pool, &networks::guild_scope_key(gid), MEMBER)
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(pending(&pool, C).await, 0);
    assert_eq!(
        census::get_member_selected_option_ids(&pool, C, MEMBER)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        !privacy::revoke_consent_for_guild(&pool, B, MEMBER, "census_data")
            .await
            .unwrap()
    );
    assert_eq!(pending(&pool, A).await, 2);
}

#[tokio::test]
async fn racing_save_cannot_lift_pause_or_leave_consent_or_answers() {
    let pool = common::test_pool().await;
    let net = shared_servers(&pool).await;
    let (cat, opt) = save(&pool, A, "First", ROLE).await;
    let selection = [opt];
    let (result, pause) = tokio::join!(
        census::replace_member_category_responses(&pool, A, MEMBER, cat, &selection),
        privacy::add_restriction_for_guild(&pool, B, MEMBER, "census_data", None),
    );
    assert!(pause.unwrap().1);
    assert!(matches!(
        result,
        Ok(_)
            | Err(wlm_discord_bot::db::onboarding::OnboardingError::Conflict(
                _
            ))
    ));
    assert!(
        census::replace_member_category_responses(&pool, A, MEMBER, cat, &selection)
            .await
            .is_err()
    );
    assert!(
        privacy::grant_consent_for_guild(&pool, A, MEMBER, "census_data", "onboarding")
            .await
            .is_err()
    );
    assert!(
        privacy::is_restricted(&pool, &net, MEMBER, "census_data")
            .await
            .unwrap()
    );
    assert!(
        privacy::list_active_consents(&pool, &net, MEMBER)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        census::get_member_selected_option_ids(&pool, A, MEMBER)
            .await
            .unwrap()
            .is_empty()
    );
    privacy::grant_consent_for_guild(&pool, B, MEMBER, "census_data", "web_dashboard")
        .await
        .unwrap();
    census::replace_member_category_responses(&pool, A, MEMBER, cat, &selection)
        .await
        .unwrap();
}

#[tokio::test]
async fn shared_role_survives_until_last_choice_is_gone_and_mapping_changes_are_rechecked() {
    let pool = common::test_pool().await;
    let (first, _) = save(&pool, A, "First", ROLE).await;
    let (_, second_opt) = save(&pool, A, "Second", ROLE).await;
    mark_assigned(&pool, A, ROLE).await;
    census::replace_member_category_responses(&pool, A, MEMBER, first, &[])
        .await
        .unwrap();
    assert_eq!(pending(&pool, A).await, 0);
    census::delete_option(&pool, A, second_opt).await.unwrap();
    assert_eq!(pending(&pool, A).await, 1);
}

#[tokio::test]
async fn erasure_queues_owned_and_interrupted_roles_without_response_payloads() {
    let pool = common::test_pool().await;
    save(&pool, A, "First", ROLE).await;
    mark_assigned(&pool, A, ROLE).await;
    save(&pool, A, "Second", ROLE + 1).await;
    sqlx::query(
        "INSERT INTO onboarding_census_role_grants(guild_id,user_id,role_id,state)
         VALUES ($1,$2,$3,'granting')",
    )
    .bind(A as i64)
    .bind(MEMBER as i64)
    .bind(ROLE + 1)
    .execute(&pool)
    .await
    .unwrap();
    privacy::execute_member_erasure(&pool, MEMBER)
        .await
        .unwrap();
    assert_eq!(pending(&pool, A).await, 2);
    assert!(
        census::get_member_selected_option_ids(&pool, A, MEMBER)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_failed_scope_read_cannot_write_a_local_preference() {
    let pool = common::test_pool().await;
    shared_servers(&pool).await;
    // Isolated per-test database. Make the network query fail while preference
    // writes would still work if the code fell back to a guild key.
    sqlx::query("ALTER TABLE community_networks RENAME COLUMN share_privacy_preferences TO temporarily_unavailable")
        .execute(&pool).await.unwrap();
    assert!(
        privacy::add_restriction_for_guild(&pool, A, MEMBER, "census_data", None)
            .await
            .is_err()
    );
    assert!(
        privacy::list_active_restrictions(&pool, &networks::guild_scope_key(A), MEMBER)
            .await
            .unwrap()
            .is_empty()
    );
}

#[test]
fn withdrawal_notices_explain_the_census_exception() {
    assert!(privacy::OPT_OUT_PERSISTENCE_NOTICE.contains("census"));
    assert!(privacy::opt_out_persistence_notice(" Census_Data ").contains("permanently deletes"));
    assert_eq!(
        privacy::opt_out_persistence_notice("profile_data"),
        privacy::OPT_OUT_PERSISTENCE_NOTICE
    );
}

#[tokio::test]
async fn later_manual_reassignment_does_not_inherit_census_ownership() {
    let pool = common::test_pool().await;
    save(&pool, A, "First", ROLE).await;
    save(&pool, A, "Second", ROLE + 1).await;
    mark_assigned(&pool, A, ROLE).await;
    mark_assigned(&pool, A, ROLE + 1).await;
    census::forget_removed_roles(&pool, A, MEMBER, Some(&[ROLE]))
        .await
        .unwrap();
    privacy::revoke_consent_for_guild(&pool, A, MEMBER, "census_data")
        .await
        .unwrap();
    assert_eq!(pending(&pool, A).await, 1);
    census::forget_removed_roles(&pool, A, MEMBER, None)
        .await
        .unwrap();
    assert_eq!(pending(&pool, A).await, 0);
}

#[tokio::test]
async fn reactivation_does_not_reauthorize_old_pickers() {
    let pool = common::test_pool().await;
    shared_servers(&pool).await;
    let (cat, opt) = save(&pool, A, "First", ROLE).await;
    let (_, revision) = census::picker_snapshot(&pool, A, MEMBER).await.unwrap();
    privacy::revoke_consent_for_guild(&pool, B, MEMBER, "census_data")
        .await
        .unwrap();
    privacy::grant_consent_for_guild(&pool, B, MEMBER, "census_data", "bot_command")
        .await
        .unwrap();
    assert!(
        census::replace_responses_at_revision(&pool, A, MEMBER, cat, &[opt], Some(revision))
            .await
            .is_err()
    );
    let (selected, fresh) = census::picker_snapshot(&pool, A, MEMBER).await.unwrap();
    assert!(selected.is_empty());
    census::replace_responses_at_revision(&pool, A, MEMBER, cat, &[opt], Some(fresh))
        .await
        .unwrap();
}
