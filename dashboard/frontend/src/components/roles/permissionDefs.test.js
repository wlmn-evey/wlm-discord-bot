import { describe, expect, it } from 'vitest';
import {
  DANGEROUS_PERM_KEYS,
  DISCORD_PERMS,
  ROLE_COLOR_PRESETS,
  ROLE_KIND_META,
  ROLE_PERMISSION_GROUPS,
  STANDARD_MEMBER_PERMS_BITFIELD,
  TEXT_OVERWRITE_PERMS,
  VOICE_OVERWRITE_PERMS,
  compareRolesDesc,
  parseBitfield,
  parseRoleColorHex,
  roleColorHex,
  wcagContrastLabel,
  wcagContrastRatio,
} from './permissionDefs';

describe('permissionDefs Role Studio catalog', () => {
  it('defines all 52 unique Serenity Discord permission bits with bit 47 unassigned', () => {
    const entries = Object.entries(DISCORD_PERMS);
    expect(entries).toHaveLength(52);

    const bits = new Set(entries.map(([, bit]) => bit));
    expect(bits.size).toBe(52);
    expect(bits.has(1n << 47n)).toBe(false);
    expect(DISCORD_PERMS.BYPASS_SLOWMODE).toBe(1n << 52n);
  });

  it('partitions all 52 permissions across 6 groups without duplicates or gaps', () => {
    expect(ROLE_PERMISSION_GROUPS.map((g) => [g.id, g.permissions.length])).toEqual([
      ['general', 10],
      ['membership', 4],
      ['text', 15],
      ['voice', 13],
      ['moderation', 8],
      ['events', 2],
    ]);

    const seenKeys = new Set();
    const seenBits = new Set();
    for (const group of ROLE_PERMISSION_GROUPS) {
      for (const perm of group.permissions) {
        expect(seenKeys.has(perm.key)).toBe(false);
        expect(seenBits.has(perm.bit)).toBe(false);
        expect(DISCORD_PERMS[perm.key]).toBe(perm.bit);
        seenKeys.add(perm.key);
        seenBits.add(perm.bit);
      }
    }
    expect(seenKeys.size).toBe(52);
    expect(seenBits.size).toBe(52);
  });

  it('marks the exact 7 dangerous permission flags', () => {
    expect(DANGEROUS_PERM_KEYS).toEqual([
      'ADMINISTRATOR',
      'MANAGE_GUILD',
      'MANAGE_ROLES',
      'MANAGE_CHANNELS',
      'BAN_MEMBERS',
      'KICK_MEMBERS',
      'MANAGE_WEBHOOKS',
    ]);

    const flagged = ROLE_PERMISSION_GROUPS.flatMap((g) =>
      g.permissions.filter((p) => p.dangerous).map((p) => p.key)
    );
    expect(new Set(flagged)).toEqual(new Set(DANGEROUS_PERM_KEYS));
    expect(flagged).toHaveLength(7);
  });

  it('provides 12 curated color presets and accurate WCAG contrast helpers', () => {
    expect(ROLE_COLOR_PRESETS).toHaveLength(12);
    for (const preset of ROLE_COLOR_PRESETS) {
      expect(preset.hex).toMatch(/^#[0-9a-f]{6}$/);
      expect(preset.hex).not.toBe('#000000');
      expect(preset.hex).not.toBe('#ffffff');
      expect(parseRoleColorHex(preset.hex)).toBe(preset.int);
      expect(roleColorHex(preset.int)).toBe(preset.hex);
    }

    expect(parseRoleColorHex('')).toBe(0);
    expect(parseRoleColorHex('invalid')).toBeNull();
    expect(roleColorHex(0)).toBeNull();

    const maxContrast = wcagContrastRatio('#ffffff', '#000000');
    expect(maxContrast).toBeCloseTo(21, 1);
    expect(wcagContrastLabel(maxContrast)).toBe('AAA');

    const sameColor = wcagContrastRatio('#1f7a82', '#1f7a82');
    expect(sameColor).toBeCloseTo(1, 3);
    expect(wcagContrastLabel(sameColor)).toBe('Low');

    const midContrast = wcagContrastRatio('#1f7a82', '#f2f3f5');
    expect(midContrast).toBeGreaterThan(4.5);
    expect(wcagContrastLabel(midContrast)).toBe('AA');
    expect(wcagContrastRatio('bad', '#ffffff')).toBeNull();
  });

  it('preserves existing overwrite definitions, bitfield parser, and role comparator', () => {
    expect(TEXT_OVERWRITE_PERMS.length).toBeGreaterThan(0);
    expect(VOICE_OVERWRITE_PERMS.length).toBeGreaterThan(0);
    expect(ROLE_KIND_META.staff.label).toBe('Staff');
    expect(STANDARD_MEMBER_PERMS_BITFIELD & DISCORD_PERMS.VIEW_CHANNEL).toBe(
      DISCORD_PERMS.VIEW_CHANNEL
    );
    expect(parseBitfield('3072')).toBe(3072n);
    expect(parseBitfield('bad')).toBe(0n);

    const ordered = [
      { id: '300', position: 5 },
      { id: '100', position: 5 },
      { id: '200', position: 8 },
    ].sort(compareRolesDesc);
    expect(ordered.map((r) => r.id)).toEqual(['200', '100', '300']);
  });
});
