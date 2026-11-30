-- Migration 0011: Persistent temporary SPLATTED status and configurable 🍅 Splatted Discord role

ALTER TABLE tomato_stats ADD COLUMN splatted_until TEXT;
ALTER TABLE guild_settings ADD COLUMN tomato_splatted_role_id INTEGER;
