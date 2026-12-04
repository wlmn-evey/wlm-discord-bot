-- =============================================================================
-- Migration 0018: Per-Guild Bot Nickname (Server Identity)
-- =============================================================================
-- Stores each server's customized bot nickname (NULL = default global name,
-- WLMNOP). Synced both from the Staff Dashboard Setup UI and live Discord
-- GUILD_MEMBER_UPDATE / GUILD_CREATE events.

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS bot_nickname TEXT;
