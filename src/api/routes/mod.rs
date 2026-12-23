mod admin;
mod announcements;
mod ask_mod;
pub mod audit_log;
mod automod;
mod channels_studio;
mod community;
mod config;
mod config_regex;
mod donations;
mod entities;
mod flag_abuse;
mod flags;
mod goose;
mod member_actions;
mod member_approval;
mod member_bulk;
mod member_directory;
mod member_portal;
mod member_removals;
mod member_roles;
mod member_tomato;
mod members;
mod moderation;
mod moderation_extended;
mod onboarding;
mod onboarding_setup;
mod overview;
mod owner;
mod privacy;
mod public_leaderboard;
mod public_qa;
mod qa;
mod rehearsal;
mod roles;
mod roles_audit;
mod roles_member;
mod roles_studio;
mod sam;
pub mod step_up;
mod suggestions;
mod waiting;
mod warnings;
mod welcome_wagon;
mod welcome_wagon_actions;
mod xp_admin;

use axum::http::StatusCode;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Timelike, Utc};
use serenity::model::Permissions;
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId};
use tracing::error;

use crate::api::auth::ApiError;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

pub use admin::{
    ActionResultResponse, SetupWaitingRoomRequest, action_setup_waiting_room, action_sync_commands,
    download_sqlite_backup,
};
pub use announcements::{
    AdminProfileDetailResponse, AdminProfilesListResponse, AdminProfilesQuery,
    AnnouncementSettingsResponse, CreateScheduledMessageRequest, MemberProfileSelfResponse,
    PaginationDto, ScheduledListQuery, ScheduledMessageDto, ScheduledMessageMutationResponse,
    ScheduledMessagesListResponse, UpdateAnnouncementSettingsRequest, UpsertMemberProfileRequest,
    cancel_scheduled_message_api, create_scheduled_message_api, delete_my_profile,
    get_admin_member_profile_detail, get_announcement_settings, get_my_profile,
    list_admin_member_profiles, list_scheduled_messages_api, run_birthdays_now_api,
    update_announcement_settings, update_scheduled_message_api, upsert_my_profile,
};
pub use ask_mod::{
    AskModInquiriesListResponse, AskModInquiryDetailResponse, AskModListQuery, AskModMessageDto,
    AskModSettingsResponse, ClaimAskModRequest, CloseAskModRequest, ReplyAskModRequest,
    SetupAskModPanelRequest, StaffAskModInquiryDto, UpdateAskModNoteRequest,
    UpdateAskModSettingsRequest, action_setup_ask_mod_panel, claim_ask_mod_inquiry,
    close_ask_mod_inquiry, get_ask_mod_inquiry_detail, get_ask_mod_settings,
    list_ask_mod_inquiries, reopen_ask_mod_inquiry, reply_ask_mod_inquiry, update_ask_mod_note,
    update_ask_mod_settings,
};
pub use audit_log::{
    AdminAuditDetailResponse, AdminAuditEntryDto, AdminAuditExportQuery, AdminAuditLogListResponse,
    AdminAuditLogQuery, AdminAuditSummaryDto, AuditCategoryMetaDto, OwnerAuditLogQuery,
    export_audit_log_csv, get_audit_log_entry, list_audit_log, list_owner_audit_log,
};
pub use automod::{
    ActivateRaidModeRequest, ApproveAutomodProposalResponse, AutomodEligibleRuleDto,
    AutomodProposalDto, AutomodProposalMutationResponse, AutomodProposalsListResponse,
    AutomodRuleDto, AutomodRulesListResponse, CreateAutomodProposalRequest,
    DeactivateRaidModeRequest, EscalationTiersListResponse, ListAutomodProposalsQuery,
    ReviewAutomodProposalRequest, TestAutomodRequest, TestAutomodResponse,
    UpsertAutomodRuleRequest, UpsertEscalationTierRequest, activate_raid_mode_api,
    approve_automod_proposal, create_automod_proposal, create_automod_rule,
    create_escalation_tier_api, deactivate_raid_mode_api, delete_automod_rule,
    delete_escalation_tier_api, get_raid_mode_api, get_user_escalation_preview,
    list_automod_proposals, list_automod_rules, list_escalation_tiers_api, promote_automod_rule,
    reject_automod_proposal, test_automod_rules, update_automod_rule, update_escalation_tier_api,
    withdraw_automod_proposal,
};
pub use channels_studio::{
    BulkChannelFailureDto, BulkChannelSkipDto, BulkChannelUpdateRequest, BulkChannelUpdateResponse,
    ChannelPositionUpdateItem, ChannelStudioResponse, ChannelUsageBadgeDto, CloneChannelRequest,
    CloneChannelResponse, CreateChannelRequest, CreateChannelResponse, DeleteChannelQuery,
    DeleteChannelResponse, GuildSystemChannelRefs, StudioCategoryGroupDto, StudioChannelDto,
    StudioChannelLockDto, StudioEmojiDto, StudioForumEmojiDto, StudioForumTagDto,
    SyncChannelPermissionsResponse, UpdateChannelPositionsRequest, UpdateChannelPositionsResponse,
    UpdateChannelRequest, UpdateChannelResponse, ValidatedBulkAction, ValidatedCreateChannel,
    ValidatedForumEmoji, ValidatedForumTag, ValidatedPositionItem, bulk_update_channels_api,
    clone_channel_api, collect_guild_channel_usages, compute_channel_sync_status,
    compute_guild_max_bitrate, create_channel_api, delete_channel_api,
    evaluate_channel_studio_actor_access, get_channels_studio, sync_channel_permissions_api,
    update_channel_api, update_channel_positions_api, validate_bulk_action,
    validate_create_channel, validate_edit_channel, validate_position_updates,
};
pub use community::{
    AdjustXpRequest, AdjustXpResponse, CommunityQuery, CommunityStatsResponse, LevelLeaderDto,
    TomatoLeaderDto, adjust_member_xp, get_community_stats,
};
pub use config::{
    BotNicknameResponse, ConfigFieldChange, ConfigImportApplyResponse, ConfigImportPreviewResponse,
    ConfigResponse, ConfigUpdateRequest, DiscordReferenceNames, MissingDiscordRef,
    MissingRefPolicy, PORTABLE_CONFIG_FORMAT, PatchField, PortableAskModSettings,
    PortableAutomodRule, PortableAutomodSection, PortableBirthdaySettings, PortableCensusCategory,
    PortableCensusOption, PortableCensusSection, PortableCensusSettings, PortableCheckinSettings,
    PortableEscalationTier, PortableGooseSettings, PortableGuildConfigV1, PortableGuildSettings,
    PortableLevelReward, PortablePublicLeaderboardSettings, PortableQaSettings,
    PortableRoleMultiplier, PortableSafetyFlagSettings, PortableSelfRoleGroup,
    PortableSelfRoleOption, PortableSuggestionSettings, PortableXpSection, PortableXpSettings,
    UpdateBotNicknameRequest, apply_guild_config_import, export_guild_config, get_config,
    preview_guild_config_import, update_bot_nickname, update_config, validate_bot_nickname,
};
pub use config_regex::{
    SampleRegexCheck, TestPronounRegexRequest, TestPronounRegexResponse, test_pronoun_regex,
};
pub use donations::{
    AdminDonationOverviewResponse, AdminDonationRecordDto, AdminDonorLinkDto,
    AdminDonorLinkMutationResponse, AdminDonorLinksListResponse, AdminDonorLinksQuery,
    AdminReconciliationOverviewResponse, AdminWebhookEventsResponse, CreateAdminDonorLinkRequest,
    DonationSettingsDto, DonationsPaginationQuery, MemberClaimRequestPayload,
    MemberClaimRequestResponse, MemberClaimVerifyPayload, MemberClaimVerifyResponse,
    MemberDonationStatusResponse, MemberDonorLinkDto, MemberUnlinkResponse,
    RevokeAdminDonorLinkRequest, UpdateDonationSettingsRequest, WebhookReceiveResponse,
    create_admin_donor_link, get_admin_donation_overview, get_admin_donation_reconciliation,
    get_admin_donation_settings, get_member_donation_status, list_admin_donation_webhooks,
    list_admin_donor_links, receive_givebutter_webhook, request_member_donation_claim,
    revoke_admin_donor_link, run_admin_donation_reconciliation, unlink_my_donor_link,
    update_admin_donation_settings, verify_admin_donor_link, verify_member_donation_claim,
};
pub use entities::{ModerationLogDto, WarningDto};
pub use flag_abuse::{
    CreateFlagRestrictionRequest, CreateFlagRestrictionResponse, FlagAbuseEventDto,
    FlagAbuseEventsListResponse, FlagAbuseEventsQuery, FlagRestrictionDto,
    FlagRestrictionsListResponse, FlagRestrictionsQuery, LiftFlagRestrictionRequest,
    LiftFlagRestrictionResponse, SafetyFlagSettingsDto, create_flag_restriction,
    get_flag_abuse_settings, lift_flag_restriction, list_flag_abuse_events, list_flag_restrictions,
    update_flag_abuse_settings,
};
pub use flags::{
    FlagMutationResponse, FlagsQuery, FlagsResponse, ResolveFlagRequest, delete_flag, get_flags,
    reopen_flag, resolve_flag,
};
pub use goose::{
    ForceEndRequest, ForceEndResponse, ForceSpawnRequest, ForceSpawnResponse, GooseActionDto,
    GooseActiveResponse, GooseArsenalItemDto, GooseHistoryResponse, GooseMemberArsenalResponse,
    GoosePaginationQuery, GooseRampageDetailResponse, GooseRampageDto, UpdateGooseSettingsRequest,
    force_end_goose_api, force_spawn_goose_api, get_goose_active, get_goose_member_arsenal_api,
    get_goose_rampage_detail_api, get_goose_settings_api, list_goose_history_api,
    update_goose_settings_api,
};
pub use member_actions::{
    TimeoutMemberRequest, TimeoutMemberResponse, UntimeoutMemberRequest, UntimeoutMemberResponse,
    timeout_member, untimeout_member,
};
pub use member_approval::{ApproveMemberRequest, ApproveMemberResponse, approve_member_api};
pub use member_bulk::{
    BulkMemberRoleFailureDto, BulkMemberRoleRequest, BulkMemberRoleResponse,
    bulk_update_member_roles,
};
pub use member_directory::{
    EngagementBreakdownDto, MemberDirectoryEntryDto, MemberDirectoryQuery, MemberDirectoryResponse,
    MemberModerationStatsDto, MemberStatsResponse, OnboardingBreakdownDto, PresenceBreakdownDto,
    StaffBreakdownDto, StatBucketDto, TopRoleStatDto, classify_directory_staff_membership,
    export_member_directory_csv, get_member_directory, get_member_stats,
};
pub use member_portal::{
    MemberPortalOverviewResponse, PortalAppealCaseBriefDto, PortalAppealsSummaryDto,
    PortalGooseAmmoDto, PortalInventoryItemDto, PortalNextRewardDto, PortalProfileSummaryDto,
    PortalQaRecentQuestionDto, PortalQaSummaryDto, PortalSupporterPrivacyDto,
    PortalTomatoSummaryDto, PortalXpSummaryDto, get_member_portal,
};
pub use member_removals::{
    BanMemberRequest, BanMemberResponse, BansListQuery, GuildBanDto, GuildBansResponse,
    KickMemberRequest, KickMemberResponse, UnbanMemberRequest, UnbanMemberResponse, ban_member,
    kick_member, list_guild_bans, unban_member,
};
pub use member_roles::{
    PromoteMemberRequest, PromoteMemberResponse, UpdateMemberRolesRequest,
    UpdateMemberRolesResponse, promote_member, update_member_roles,
};
pub use member_tomato::{
    MemberTomatoDossierDto, MemberTomatoItemDto, TomatoAdminAction, TomatoAdminRequest,
    TomatoAdminResponse, manage_member_tomato,
};
pub use members::{
    CreateNoteRequest, DossierActorPermissionsDto, ManageableRoleDto, MemberBanInfoDto,
    MemberDossierResponse, MemberSearchQuery, MemberSearchResponse, MemberSummaryDto,
    PromotionTargetDto, add_member_note, delete_member_note, get_member_dossier, search_members,
};
pub use moderation::{
    ChannelLockDto, ChannelLocksResponse, ModLogsQuery, ModerationLogsResponse,
    UnlockChannelRequest, UnlockChannelResponse, get_channel_locks, get_moderation_logs,
    unlock_channel,
};
pub use moderation_extended::{
    AddCaseCommentRequest, AppealsListQuery, CaseCommentDto, CaseDetailResponse,
    LiftTempBanResponse, MemberAppealCaseDto, MemberAppealDto, MemberAppealsOverviewResponse,
    MemberSubmitAppealRequest, ModerationTemplatesListResponse, ResolveAppealRequest,
    ResolveAppealResponse, StaffAppealDto, StaffAppealsListResponse, TempBanDto,
    TempBansListResponse, UpsertTemplateRequest, VoidCaseRequest, VoidCaseResponse,
    add_moderation_case_comment, create_moderation_template, delete_moderation_template,
    get_moderation_case_detail, lift_temp_ban_early, list_active_temp_bans_api,
    list_moderation_templates, list_my_appeals, list_staff_appeals, resolve_staff_appeal,
    submit_my_appeal, update_moderation_template, void_moderation_case,
};
pub use onboarding::{
    CensusOverviewResponse, CheckinDeliveryDto, CheckinOverviewResponse, ClaimWelcomeItemRequest,
    EscalateWelcomeItemRequest, FallingOffRunResponse, ResolveEscalationRequest,
    SelfRolesListResponse, SetupCensusPanelRequest, SetupRolesPanelRequest,
    UpdateCensusSettingsRequest, UpdateCheckinSettingsRequest, UpdateWelcomeNoteRequest,
    UpsertCensusCategoryRequest, UpsertCensusOptionRequest, UpsertSelfRoleGroupRequest,
    UpsertSelfRoleOptionRequest, WelcomeQueueCountsDto, WelcomeQueueEntryDto, WelcomeQueueQuery,
    WelcomeQueueResponse, action_setup_census_panel, action_setup_roles_panel,
    add_census_option_api, add_self_role_option_api, claim_welcome_queue_item_api,
    create_census_category_api, create_self_role_group_api, delete_census_category_api,
    delete_census_option_api, delete_self_role_group_api, delete_self_role_option_api,
    engage_welcome_queue_item_api, escalate_welcome_queue_item_api, get_census_overview_api,
    get_checkin_overview_api, get_welcome_queue_api, list_self_roles_api,
    resolve_welcome_escalation_api, revert_welcome_queue_item_api, run_falling_off_sweep_api,
    unclaim_welcome_queue_item_api, update_census_category_api, update_census_option_api,
    update_census_settings_api, update_checkin_settings_api, update_self_role_group_api,
    update_self_role_option_api, update_welcome_queue_note_api,
};
pub use onboarding_setup::{
    BindSettingParam, CancelGrandfatherJobResponse, CompleteOnboardingRequest,
    CompleteOnboardingResponse, CreateParentCategorySpec, CurrentSettingBindings,
    DiscoveryChannelInput, DiscoveryRoleInput, GrandfatherExecuteRequest,
    GrandfatherExecuteResponse, GrandfatherPreviewRequest, GrandfatherPreviewResponse,
    GrandfatherSampleMemberDto, MemberImpactDto, OnboardingDiscoveryResponse,
    OnboardingModuleReadinessDto, OnboardingPreflightDto, ProvisionChannelRequest,
    ProvisionChannelResponse, ProvisionRoleRequest, ProvisionRoleResponse, SuggestionCandidate,
    SuggestionSlot, build_channel_provision_overwrites, cancel_onboarding_grandfather_job_api,
    classify_guild_size, complete_onboarding_setup_api, compute_discovery_suggestions,
    compute_missing_recommended_permissions, execute_onboarding_grandfather_api,
    get_onboarding_discovery, get_onboarding_grandfather_job_api, normalize_entity_slug,
    preview_onboarding_grandfather_api, provision_channel_api, provision_role_api,
    spawn_onboarding_backfill_worker,
};
pub use overview::{
    BotPermissionsMeta, GuildChannelMeta, GuildMetadataQuery, GuildMetadataResponse, GuildRoleMeta,
    OverviewResponse, ScheduledJobStatusDto, get_guild_metadata, get_overview,
};
pub use owner::{
    DeleteNetworkQuery, DeleteNetworkResponse, NetworkPrivacyEraseQuery,
    NetworkPrivacyEraseResponse, OwnerCommandDiffResponse, OwnerGuildDto, OwnerGuildsResponse,
    OwnerNetworkDto, OwnerNetworksResponse, SetGuildNetworkRequest, SetGuildNetworkResponse,
    SetPrimaryGuildResponse, action_owner_sync_commands, create_owner_network,
    delete_owner_network, execute_owner_network_privacy_erasure, get_owner_command_diff,
    list_owner_guilds, list_owner_networks, set_owner_guild_network, set_owner_primary_guild,
    update_owner_network,
};
pub use privacy::{
    AdminDsrArchiveResponse, AdminDsrDetailResponse, AdminDsrListItemDto, AdminDsrListQuery,
    AdminDsrListResponse, ExecuteDsrErasureResponse, ExecuteErasureQuery, ExportFormatQuery,
    MemberConsentRequest, MemberPrivacyStateResponse, MemberRestrictionMutationResponse,
    MemberRestrictionRequest, MemberSelfDeleteRequest, MemberSelfDeleteResponse, PrivacyOptionDto,
    PublicDsrSchemaResponse, PublicDsrSubmitRequest, PublicDsrSubmitResponse,
    PublicDsrTypeOptionDto, PublicPrivacyPolicyQuery, PublicPrivacyPolicyResponse,
    PublicPrivacyPolicySection, UpdateAdminDsrRequest, UpdatePrivacySettingsRequest,
    add_my_restriction, delete_my_data, execute_admin_dsr_erasure, export_admin_dsr_data,
    export_my_data, get_admin_dsr_detail, get_admin_privacy_settings, get_member_privacy_state,
    get_public_dsr_schema, get_public_privacy_policy, grant_my_consent, lift_my_restriction,
    list_admin_dsr_archive, list_admin_dsrs, revoke_my_consent, run_admin_privacy_retention,
    submit_public_dsr, update_admin_dsr, update_admin_privacy_settings, verify_admin_dsr_identity,
};
pub use public_leaderboard::{
    PublicLeaderboardGuildDto, PublicLeaderboardGuildsResponse, PublicLeaderboardMetaResponse,
    PublicTomatoLeaderDto, PublicTomatoLeaderboardQuery, PublicTomatoLeaderboardResponse,
    PublicTomatoMyStandingDto, PublicXpLeaderDto, PublicXpLeaderboardQuery,
    PublicXpLeaderboardResponse, PublicXpMyStandingDto, UpdatePublicLeaderboardSettingsRequest,
    get_public_leaderboard_meta, get_public_leaderboard_settings_api,
    get_public_tomato_leaderboard, get_public_xp_leaderboard, list_public_leaderboard_guilds,
    update_public_leaderboard_settings_api,
};
pub use public_qa::{
    MyQaListQuery, MyQaQuestionDto, MyQaQuestionsListResponse, PublicAskQuestionRequest,
    PublicEditQuestionRequest, PublicQaAcceptResponse, PublicQaAnswerDto,
    PublicQaAnswerSubmittedResponse, PublicQaCategoriesResponse, PublicQaCategoryDto,
    PublicQaDetailQuery, PublicQaListQuery, PublicQaMetaResponse, PublicQaQuestionDetailResponse,
    PublicQaQuestionDto, PublicQaQuestionTagDto, PublicQaQuestionsListResponse, PublicQaTagDto,
    PublicQaTagsResponse, PublicQaVoteResponse, PublicSubmitAnswerRequest, PublicVoteRequest,
    accept_public_qa_answer, create_public_qa_answer, create_public_qa_question,
    edit_public_qa_question, get_public_qa_meta, get_public_qa_question_detail,
    list_my_qa_questions, list_public_qa_categories, list_public_qa_questions, list_public_qa_tags,
    vote_public_qa,
};
pub use qa::{
    CloseQuestionRequest, CreateCategoryRequest, CreateTagRequest, DeleteQaAnswerRequest,
    DeleteQaAnswerResponse, ModerateQaRequest, QaCategoriesResponse, QaListQuery, QaPendingQuery,
    QaPendingResponse, QaQuestionDetailResponse, QaQuestionsListResponse, QaTagsResponse,
    SetupQaPanelRequest, StaffAnswerDto, StaffPendingAnswerDto, StaffQuestionDto,
    UpdateCategoryRequest, UpdateQaSettingsRequest, UpdateQuestionTagsRequest,
    action_setup_qa_panel, close_qa_question, create_qa_category, create_qa_tag, delete_qa_answer,
    delete_qa_category, delete_qa_tag, get_qa_pending, get_qa_question_detail, get_qa_settings,
    list_qa_categories, list_qa_questions, list_qa_tags, moderate_qa_answer, moderate_qa_question,
    sync_all_qa_forum_replies, sync_qa_question_forum, update_qa_category, update_qa_question_tags,
    update_qa_settings,
};
pub use rehearsal::{
    CommandAccessSimDto, CreateStagedActionRequest, CreateStagedActionResponse,
    CustomSimMemberInput, DeleteRehearsalResponse, GoLiveRequest, GoLiveResponse,
    GoLiveStepResultDto, MissedJoinReconcileSimDto, PronounEnforcementSimDto, ReadinessCheckDto,
    RehearsalEventsQuery, RehearsalEventsResponse, RehearsalReadinessDto, RehearsalStatusResponse,
    SetRehearsalModeRequest, SetRehearsalModeResponse, SimulateMemberRequest,
    SimulateMemberResponse, SimulateSweepsRequest, SimulateSweepsResponse,
    SimulatedDiscordPreviewDto, SimulatedStepDto, SimulatedSubjectDto, StagedActionsListResponse,
    StagedChannelPreview, StagedRolePreview, SweepMemberSampleDto, WelcomeWagonSampleDto,
    WelcomeWagonSimDto, build_channel_permission_summary, clear_rehearsal_events_api,
    clear_rehearsal_staged_api, create_rehearsal_staged_api, delete_rehearsal_staged_item_api,
    execute_rehearsal_go_live_api, get_rehearsal_status, list_rehearsal_events_api,
    list_rehearsal_staged_api, set_rehearsal_mode_api, simulate_rehearsal_member_api,
    simulate_rehearsal_sweeps_api,
};
pub use roles::{
    ChannelRoleAccessDto, MatrixChannelDto, MatrixRoleDto, RoleMatrixResponse, RolePositionUpdate,
    UpdateChannelOverwriteRequest, UpdateChannelOverwriteResponse, UpdateRolePositionsRequest,
    UpdateRolePositionsResponse, compute_role_channel_access, delete_channel_role_overwrite,
    get_roles_matrix, update_channel_role_overwrite, update_role_positions,
    validate_channel_overwrite_bits, validate_role_position_updates,
};
pub use roles_audit::{
    AuditContext, ConflictFixDto, MultiRoleCascadeResult, PermissionConflictDto, RoleComboDto,
    audit_roles_and_permissions, compute_multi_role_channel_cascade, summarize_member_role_combos,
};
pub use roles_member::{
    MemberAuditContext, MemberAuditReport, MemberChannelAuditInput, MemberChannelCascadeResult,
    MemberChannelPermissionDto, MemberPermissionsProfileDto, MemberPermissionsResponse,
    RoleMemberLookupDto, RoleMemberSearchQuery, RoleMemberSearchResponse,
    compute_member_channel_cascade, evaluate_and_audit_member, get_member_permissions,
    search_roles_members, timeout_stripped_permissions,
};
pub use roles_studio::{
    CloneOverwriteFailureDto, CloneRoleRequest, CloneRoleResponse, CreateRoleRequest,
    CreateRoleResponse, DANGEROUS_ROLE_PERMS, DeleteRoleQuery, DeleteRoleResponse,
    LiveActorRoleAccess, MAX_AUDIT_PERM_NAMES, MAX_CLONE_OVERWRITE_CHANNELS,
    MAX_DISCORD_GUILD_ROLES, RoleBotUsageDto, RoleGuardSnapshot, RolePermGroupSummaryDto,
    RoleSummaryDto, UpdateRoleRequest, UpdateRoleResponse, ValidatedCloneRole, ValidatedCreateRole,
    ValidatedUpdateRole, bounded_permission_names, check_permission_ceiling,
    classify_managed_source, clone_role, collect_guild_role_usages, create_role,
    default_clone_name, delete_role, evaluate_actor_role_access, extract_dangerous_perms,
    format_role_color_hex, parse_strict_permissions, summarize_permission_groups, update_role,
    validate_clone_role_guard, validate_create_role_guard, validate_delete_role_guard,
    validate_guild_role_limit, validate_role_color, validate_role_name, validate_target_position,
    validate_update_role_guard,
};
pub use sam::{
    SamChannelHistoryResponse, SamChannelReportDto, SamHistoryQuery, SamHistoryResponse,
    SamRefreshResponse, SamReportsResponse, export_sam_reports_csv, get_sam_channel_history,
    get_sam_history, get_sam_reports, refresh_sam_reports,
};
pub use step_up::{
    RequestStepUpRequest, RequestStepUpResponse, STEP_UP_TOKEN_HEADER,
    STEP_UP_TOKEN_HEADER_DISPLAY, extract_step_up_token_from_headers,
    extract_step_up_token_from_headers_or_body, request_step_up_challenge,
    require_and_consume_step_up_token,
};
pub use suggestions::{
    ModerateSuggestionRequest, SetupSuggestionPanelRequest, StaffSuggestionDto,
    SuggestionsListQuery, SuggestionsListResponse, UpdateSuggestionNoteRequest,
    UpdateSuggestionSettingsRequest, UpdateSuggestionStatusRequest, action_setup_suggestion_panel,
    delete_suggestion, get_suggestion_detail, get_suggestion_settings, list_suggestions,
    moderate_suggestion, update_suggestion_note, update_suggestion_settings,
    update_suggestion_status,
};
pub use waiting::get_waiting;
pub use warnings::{CreateWarningRequest, CreateWarningResponse, create_warning};
pub use welcome_wagon::{
    QueuedGraduationDto, SendReportResponse, WaitingRoomMemberDto, WaitingRoomResponse,
    WelcomeListQuery, WelcomeWagonMemberDto, WelcomeWagonResponse, cancel_queued_graduation,
    get_graduation_history, get_new_members, get_waiting_room_members, send_graduation_report,
};
pub use welcome_wagon_actions::{
    BatchGraduateRequest, BatchGraduateResponse, GraduateMemberRequest, GraduateResponse,
    UngraduateResponse, graduate_member, graduate_members_batch, ungraduate_member,
};
pub use xp_admin::{
    DeleteRoleMultiplierResponse, DeleteXpLevelRewardResponse, ExecuteGuildResetRequest,
    ExportXpCsvQuery, MemberXpDetailResponse, MemberXpQuery, UpdateXpSettingsRequest,
    UpsertRoleMultiplierRequest, UpsertXpLevelRewardRequest, UpsertXpLevelRewardResponse,
    XpLedgerEntryDto, XpLedgerListResponse, XpLedgerQuery, XpLevelRewardDto,
    XpLevelRewardsListResponse, XpRoleMultiplierDto, XpSettingsResponse,
    delete_xp_level_reward_api, delete_xp_multiplier_api, execute_guild_xp_reset_api,
    export_xp_leaderboard_csv_api, get_member_xp_detail_api, get_xp_settings_api,
    list_xp_ledger_api, list_xp_level_rewards_api, preview_guild_xp_reset_api,
    update_xp_settings_api, upsert_xp_level_reward_api, upsert_xp_multiplier_api,
};

pub(super) fn default_true() -> bool {
    true
}

pub(super) fn internal_db_error(context: &str, err: impl std::fmt::Display) -> ApiError {
    error!(context, error = %err, "Internal database error");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "An internal database error occurred.",
    )
}

pub(super) fn parse_optional_snowflake(
    raw: Option<&str>,
    label: &str,
) -> Result<Option<u64>, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(val) => parse_snowflake(val)
            .map(|nz| Some(nz.get()))
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("{label}: {msg}"))),
        None => Ok(None),
    }
}

/// Parse an optional date/timestamp boundary (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM:SS`, or RFC 3339)
/// and normalize it into canonical UTC `YYYY-MM-DDTHH:MM:SSZ` format.
pub(super) fn parse_date_bound(
    raw: Option<&str>,
    label: &str,
    is_upper: bool,
) -> Result<Option<(DateTime<Utc>, String)>, ApiError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };

    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let raw_utc = dt.with_timezone(&Utc);
        let mut bound_utc = raw_utc.with_nanosecond(0).unwrap_or(raw_utc);
        if !is_upper && raw_utc.nanosecond() > 0 {
            bound_utc += Duration::seconds(1);
        }
        let formatted = bound_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((raw_utc, formatted)));
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        let utc = naive.and_utc();
        let formatted = utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((utc, formatted)));
    }

    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        let naive = if is_upper {
            date.and_hms_opt(23, 59, 59)
        } else {
            date.and_hms_opt(0, 0, 0)
        }
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid {label} date boundary."),
            )
        })?;
        let utc = naive.and_utc();
        let formatted = utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((utc, formatted)));
    }

    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        format!("Invalid {label} timestamp (use YYYY-MM-DD or RFC 3339 UTC)."),
    ))
}

pub(super) fn validate_snowflake_vec(
    list: &[String],
    label: &str,
) -> Result<Vec<String>, ApiError> {
    const MAX_SNOWFLAKE_VEC_ITEMS: usize = 200;
    if list.len() > MAX_SNOWFLAKE_VEC_ITEMS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{label}: at most {MAX_SNOWFLAKE_VEC_ITEMS} IDs are allowed"),
        ));
    }
    let mut out = Vec::with_capacity(list.len());
    for raw in list {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let nz = parse_snowflake(trimmed)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("{label}: {msg}")))?;
        out.push(nz.get().to_string());
    }
    Ok(out)
}

/// Batch-load active (non-deleted) warning counts for a set of users in `guild_id`
/// using a single `ANY($2)` PostgreSQL query (avoids per-row N+1 queries on list endpoints).
pub(super) async fn batch_active_warning_counts(
    pool: &sqlx::PgPool,
    guild_id: u64,
    user_ids: &[u64],
) -> std::collections::HashMap<u64, i64> {
    if user_ids.is_empty() {
        return std::collections::HashMap::new();
    }
    let mut ids: Vec<i64> = user_ids.iter().map(|&u| u as i64).collect();
    ids.sort_unstable();
    ids.dedup();
    match sqlx::query_as::<_, (i64, i64)>(
        r#"
        SELECT user_id, COUNT(*)::bigint
        FROM warnings
        WHERE guild_id = $1
          AND user_id = ANY($2)
          AND is_active = TRUE
          AND deleted_at IS NULL
        GROUP BY user_id
        "#,
    )
    .bind(guild_id as i64)
    .bind(&ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|(uid, count)| {
                crate::serde_snowflake::from_db_id(uid).map(|nz| (nz.get(), count))
            })
            .collect(),
        Err(err) => {
            tracing::warn!(guild_id, error = %err, "Failed to batch-load active warning counts");
            std::collections::HashMap::new()
        }
    }
}

pub(super) async fn resolve_graduation_threshold(state: &AppState, guild_id: u64) -> i64 {
    state
        .guild_config(guild_id)
        .await
        .welcome_graduation_threshold
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AllowedChannelKinds {
    TextOrNews,
    TextNewsOrForum,
    ForumOnly,
}

impl AllowedChannelKinds {
    fn matches(self, kind: ChannelType) -> bool {
        match self {
            Self::TextOrNews => matches!(kind, ChannelType::Text | ChannelType::News),
            Self::TextNewsOrForum => {
                matches!(
                    kind,
                    ChannelType::Text | ChannelType::News | ChannelType::Forum
                )
            }
            Self::ForumOnly => matches!(kind, ChannelType::Forum),
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::TextOrNews => "a Text or Announcement channel",
            Self::TextNewsOrForum => "a Text, Announcement, or Forum channel",
            Self::ForumOnly => "a Forum channel",
        }
    }
}

/// Strictly verify that `channel_id` belongs to `guild_id`, is viewable by the bot, matches
/// `allowed_kinds`, and (when `require_send_permissions` is `true`) that the bot holds
/// `VIEW_CHANNEL | SEND_MESSAGES`.
///
/// - When `require_live_cache` is `true` (all live Discord action endpoints), ALWAYS fails closed
///   with `503 Service Unavailable` if the bot is offline or the guild cache is not ready.
/// - When `require_live_cache` is `false` (settings / scheduled announcement mutations):
///   - If the Discord client is connected, ALWAYS fails closed (`503` if guild cache misses; `400`
///     if the channel does not belong to `guild_id`, is unviewable, or has the wrong type).
///   - If the Discord client is disconnected AND `DISCORD_BOT_TOKEN` is configured (any real bot
///     deployment), ALWAYS fails closed with `503 Service Unavailable` to block offline cross-guild
///     channel injection.
///   - Only when `discord_handle` is `None` AND `discord_bot_token` is `None` (headless API-only
///     test harness that can never connect to Discord) does validation return `Ok(None)`.
pub(super) async fn validate_guild_channel_strict(
    state: &AppState,
    guild_id: u64,
    channel_id: u64,
    label: &str,
    allowed_kinds: AllowedChannelKinds,
    require_send_permissions: bool,
    require_live_cache: bool,
) -> Result<Option<(String, String)>, ApiError> {
    let handle = state.discord_handle().await;
    let Some(handle) = handle else {
        if require_live_cache || state.config.discord_bot_token.is_some() {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "Discord bot is currently offline; reconnect the bot before validating {label}."
                ),
            ));
        }
        return Ok(None);
    };

    let bot_id = handle.cache.current_user().id;
    let cid = ChannelId::new(channel_id);
    let cached_check = handle.cache.guild(GuildId::new(guild_id)).map(|guild| {
        let guild_name = guild.name.to_string();
        if let Some(ch) = guild.viewable_channels.get(&cid) {
            let can_send = guild.members.get(&bot_id).is_some_and(|bot_member| {
                guild
                    .user_permissions_in(ch, bot_member)
                    .contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES)
            });
            return Ok(Some((
                guild_name,
                ch.base.name.to_string(),
                ch.base.kind,
                can_send,
            )));
        }
        let was_obfuscated = guild.obfuscated_channels.contains_key(&cid);
        let owner_id = guild.owner_id;
        let bot_roles = guild
            .members
            .get(&bot_id)
            .map(|bm| bm.roles.to_vec())
            .unwrap_or_default();
        let roles_map: std::collections::HashMap<
            serenity::model::id::RoleId,
            serenity::model::guild::Role,
        > = guild.roles.iter().map(|r| (r.id, r.clone())).collect();
        Err((guild_name, was_obfuscated, owner_id, bot_roles, roles_map))
    });

    let Some(cached_check) = cached_check else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server channel cache is not ready yet. Try again in a moment.",
        ));
    };

    let (guild_name, ch_name, ch_kind, can_send) = match cached_check {
        Ok(Some(found)) => found,
        Ok(None) => unreachable!(),
        Err((guild_name, was_obfuscated, owner_id, bot_roles, roles_map)) => {
            // Single Discord REST fallback on cache miss so newly created channels bind without TOCTOU 400.
            match GuildId::new(guild_id).channels(&handle.http).await {
                Ok(live_channels) => {
                    if let Some(ch) = live_channels.iter().find(|ch| ch.id == cid) {
                        let perms = overview::compute_channel_permissions_for_member(
                            guild_id, owner_id, bot_id, &bot_roles, &roles_map, ch,
                        );
                        if !perms.contains(Permissions::VIEW_CHANNEL) {
                            return Err(ApiError::new(
                                StatusCode::BAD_REQUEST,
                                format!(
                                    "The bot cannot view {label} (`{channel_id}`). Grant View Channel permission first."
                                ),
                            ));
                        }
                        let can_send =
                            perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES);
                        (guild_name, ch.base.name.to_string(), ch.base.kind, can_send)
                    } else {
                        let msg = if was_obfuscated {
                            format!(
                                "The bot cannot view {label} (`{channel_id}`). Grant View Channel permission first."
                            )
                        } else {
                            format!(
                                "{label} (`{channel_id}`) was not found in this Discord server."
                            )
                        };
                        return Err(ApiError::new(StatusCode::BAD_REQUEST, msg));
                    }
                }
                Err(_) => {
                    let msg = if was_obfuscated {
                        format!(
                            "The bot cannot view {label} (`{channel_id}`). Grant View Channel permission first."
                        )
                    } else {
                        format!("{label} (`{channel_id}`) was not found in this Discord server.")
                    };
                    return Err(ApiError::new(StatusCode::BAD_REQUEST, msg));
                }
            }
        }
    };

    if !allowed_kinds.matches(ch_kind) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "{label} (`#{ch_name}`) must be {}.",
                allowed_kinds.description()
            ),
        ));
    }

    if require_send_permissions && !can_send {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "The bot needs View Channel and Send Messages in `#{ch_name}` before posting there."
            ),
        ));
    }

    Ok(Some((guild_name, format!("#{ch_name}"))))
}

/// Check before issuing member mutations or any associated Discord notification.
async fn require_live_member_actions(
    state: &crate::state::AppState,
    gid: u64,
) -> Result<(), ApiError> {
    // A dashboard mutation must see a mode change made by any instance,
    // including while this instance still has a cached live configuration.
    let rehearsing = crate::db::rehearsal::guild_is_rehearsing(&state.pool, gid)
        .await
        .map_err(|err| {
                tracing::warn!(guild_id = gid, error = %err, "Could not verify rehearsal mode before a member action");
                ApiError::with_code(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "live_member_actions_paused",
                    "Live member actions are paused until this server's rehearsal mode can be verified.",
                )
            })?;
    if rehearsing {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "live_member_actions_paused",
            "Live member actions are paused. Verify the server is out of rehearsal before trying again.",
        ));
    }
    Ok(())
}
