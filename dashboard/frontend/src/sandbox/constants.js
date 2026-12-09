/**
 * Reserved synthetic identifiers and metadata for the built-in 2,500-member
 * interactive Sandbox server ("Northwind Makers").
 *
 * Kept dependency-free so both `api.js` and `context/*` can import it without
 * circular references.
 */

export const SANDBOX_GUILD_ID = '999999999999999900';
export const SANDBOX_STORAGE_KEY = 'wlm_sandbox_state_v1';
export const SANDBOX_GUILD_NAME = 'Northwind Makers';
export const SANDBOX_BOT_NAME = 'Community Bot';
export const SANDBOX_BOT_USER_ID = '999999999999999902';

export const SANDBOX_USER = Object.freeze({
  user_id: '999999999999999901',
  username: 'sandbox_admin',
  global_name: 'Community Admin (Sandbox)',
  display_name: 'Community Admin (Sandbox)',
  avatar_url: null,
  is_admin: true,
  is_mod: true,
  is_welcome_wagon: true,
  is_bot_owner: false,
  is_sandbox: true,
  capabilities: Object.freeze({
    is_admin: true,
    is_moderator: true,
    is_welcome_wagon: true,
  }),
});

/**
 * Return true when `guildId` matches the reserved Sandbox synthetic snowflake.
 */
export function isSandboxGuildId(guildId) {
  if (guildId === null || guildId === undefined) return false;
  return String(guildId).trim() === SANDBOX_GUILD_ID;
}

/**
 * Build a connected-guild descriptor shaped identically to `/api/auth/guilds`
 * entries so `GuildProvider`, `Sidebar`, `Header`, and `Configuration` treat
 * the Sandbox as a first-class server.
 */
export function buildSandboxGuildDescriptor(overrides = {}) {
  return {
    guild_id: SANDBOX_GUILD_ID,
    name: SANDBOX_GUILD_NAME,
    icon_url: null,
    is_primary: false,
    setup_completed: false,
    onboarding_mode: 'existing_server',
    rehearsal_mode: true,
    rehearsal_started_at: null,
    network_name: null,
    share_tomato_economy: false,
    share_privacy_preferences: false,
    share_givebutter_supporters: true,
    is_sandbox: true,
    member_count: 2500,
    capabilities: {
      is_admin: true,
      is_moderator: true,
      is_welcome_wagon: true,
    },
    ...overrides,
  };
}
