-- Migration 0010: Basil cozy mode, Fresh Basil garnish buffs, and Caprese salad stats

ALTER TABLE tomato_stats ADD COLUMN basil_only INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN basil_given INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN basil_received INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN basil_buff_charges INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN caprese_plated INTEGER NOT NULL DEFAULT 0;
