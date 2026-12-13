import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { MotionConfig } from 'motion/react';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import axe from 'axe-core';

import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import { GuildContext } from '../context/GuildContext';
import { GuildMetadataProvider } from '../context/GuildMetadataProvider';
import { DossierContext } from '../context/DossierContext';
import {
  SANDBOX_GUILD_ID,
  SANDBOX_USER,
  buildSandboxGuildDescriptor,
  resetSandboxState,
} from '../sandbox';

import PublicPrivacyPolicy from '../pages/PublicPrivacyPolicy';
import PublicPrivacyRequest from '../pages/PublicPrivacyRequest';
import MemberPortal from '../pages/MemberPortal';
import Configuration from '../pages/Configuration';
import RehearsalStudio from '../pages/RehearsalStudio';
import Moderation from '../pages/Moderation';
import PrivacyAdmin from '../pages/PrivacyAdmin';
import AuditLog from '../pages/AuditLog';
import ChannelsStudio from '../pages/ChannelsStudio';
import AutomodShield from '../pages/AutomodShield';
import WelcomeWagon from '../pages/WelcomeWagon';
import DonationsAdmin from '../pages/DonationsAdmin';
import AskAMod from '../pages/AskAMod';
import RolesPermissions from '../pages/RolesPermissions';
import OwnerNetworks from '../pages/OwnerNetworks';
import QuickJumpModal from '../components/QuickJumpModal';
import ConfirmDialog from '../components/ConfirmDialog';
import MySessionsModal from '../components/MySessionsModal';
import StepUpConfirmModal from '../components/StepUpConfirmModal';

const TEST_DIR = path.dirname(fileURLToPath(import.meta.url));
const SRC_DIR = path.resolve(TEST_DIR, '..');

/**
 * Run axe-core WCAG 2.1 Level A & AA checks against a rendered DOM subtree.
 *
 * `color-contrast` is disabled ONLY because jsdom does not resolve CSS custom
 * properties / Tailwind v4 OKLCH rules or paint canvas layout needed by axe's
 * computed-color contrast engine. All Light/Dark OKLCH contrast pairings from
 * `DESIGN.md` and `src/index.css` are enforced deterministically by the OKLCH
 * WCAG AA/AAA token-contrast guardrail suite below.
 */
async function expectNoAxeViolations(target, label, { isModal = false } = {}) {
  const results = await axe.run(target, {
    runOnly: {
      type: 'tag',
      values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'best-practice'],
    },
    rules: {
      'color-contrast': { enabled: false },
      ...(isModal
        ? {
            'landmark-one-main': { enabled: false },
            'page-has-heading-one': { enabled: false },
            region: { enabled: false },
          }
        : {}),
    },
  });

  if (results.violations.length > 0) {
    const formatted = results.violations
      .map((v) => {
        const nodes = v.nodes
          .slice(0, 5)
          .map(
            (n) =>
              `    - target: ${n.target.join(', ')}\n      html: ${n.html}\n      summary: ${n.failureSummary}`
          )
          .join('\n');
        return `  [${v.impact || 'unknown'}] ${v.id}: ${v.help} (${v.helpUrl})\n${nodes}`;
      })
      .join('\n\n');
    throw new Error(`WCAG 2.1 AA axe violations in ${label}:\n${formatted}`);
  }

  expect(results.violations).toEqual([]);
}

// ============================================================================
// 1. OKLCH WCAG 2.1 AA/AAA Token Contrast Guardrails (Light & Twilight Dark)
// ============================================================================

function oklchToRelativeLuminance(L, C, hDeg) {
  const h = (hDeg * Math.PI) / 180;
  const a = C * Math.cos(h);
  const b = C * Math.sin(h);

  const l_ = L + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = L - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = L - 0.0894841775 * a - 1.2914855480 * b;

  const l = l_ * l_ * l_;
  const m = m_ * m_ * m_;
  const s = s_ * s_ * s_;

  const clamp = (v) => Math.min(1, Math.max(0, v));
  const r = clamp(+4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s);
  const g = clamp(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s);
  const bl = clamp(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s);

  return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
}

function contrastRatio(lumA, lumB) {
  const hi = Math.max(lumA, lumB);
  const lo = Math.min(lumA, lumB);
  return (hi + 0.05) / (lo + 0.05);
}

function parseOklchToken(block, tokenName) {
  const escaped = tokenName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = block.match(
    new RegExp(`${escaped}\\s*:\\s*oklch\\(\\s*([0-9.]+)\\s+([0-9.]+)\\s+([0-9.]+)\\s*\\)`)
  );
  if (!match) {
    throw new Error(`Could not find OKLCH token ${tokenName} in theme block`);
  }
  return {
    L: Number.parseFloat(match[1]),
    C: Number.parseFloat(match[2]),
    h: Number.parseFloat(match[3]),
  };
}

function pairContrast(block, fgToken, bgToken) {
  const fg = parseOklchToken(block, fgToken);
  const bg = parseOklchToken(block, bgToken);
  return contrastRatio(
    oklchToRelativeLuminance(fg.L, fg.C, fg.h),
    oklchToRelativeLuminance(bg.L, bg.C, bg.h)
  );
}

function extractThemeBlocks(css) {
  const lightMatch = css.match(/:root,\s*\[data-theme="light"\]\s*\{([\s\S]*?)\n\}/);
  const darkMatch = css.match(/\[data-theme="dark"\]\s*\{([\s\S]*?)\n\}/);
  if (!lightMatch) throw new Error('Light theme block not found in src/index.css');
  if (!darkMatch) throw new Error('Dark theme block not found in src/index.css');
  return { lightBlock: lightMatch[1], darkBlock: darkMatch[1] };
}

describe('DESIGN.md OKLCH Light & Dark WCAG 2.1 AA/AAA contrast guardrails', () => {
  const css = fs.readFileSync(path.join(SRC_DIR, 'index.css'), 'utf8');
  const { lightBlock, darkBlock } = extractThemeBlocks(css);

  const ctaFills = [
    '--accent',
    '--accent-hover',
    '--warning-fill',
    '--warning-fill-hover',
    '--success-fill',
    '--success-fill-hover',
    '--danger-fill',
    '--danger-fill-hover',
  ];

  const semanticTintPairs = [
    ['--success-ink', '--success-bg'],
    ['--warning-ink', '--warning-bg'],
    ['--danger-ink', '--danger-bg'],
    ['--info-ink', '--info-bg'],
    ['--accent-ink', '--accent-soft'],
    ['--sunbeam-ink', '--sunbeam-bg'],
  ];

  const surfaceBandPairs = [
    ['--band-lagoon-ink', '--band-lagoon-bg', 11.0],
    ['--band-lagoon-ink', '--band-lagoon-surface', 7.0],
    ['--band-lagoon-muted', '--band-lagoon-bg', 4.5],
    ['--band-lagoon-accent', '--band-lagoon-bg', 4.5],
    ['--band-apricot-ink', '--band-apricot-bg', 7.0],
    ['--band-apricot-ink', '--band-apricot-surface', 7.0],
    ['--band-apricot-muted', '--band-apricot-bg', 4.5],
    ['--band-apricot-accent', '--band-apricot-bg', 4.5],
    ['--band-sage-ink', '--band-sage-bg', 7.0],
    ['--band-sage-ink', '--band-sage-surface', 7.0],
    ['--band-sage-muted', '--band-sage-bg', 4.5],
    ['--band-sage-accent', '--band-sage-bg', 4.5],
  ];

  it('meets WCAG AA/AAA text & CTA contrast ratios in Warm Paper Light mode', () => {
    for (const surface of ['--surface-canvas', '--surface-card', '--surface-rail', '--surface-inset']) {
      expect(
        pairContrast(lightBlock, '--ink-primary', surface),
        `Light --ink-primary on ${surface}`
      ).toBeGreaterThanOrEqual(7.0);
      expect(
        pairContrast(lightBlock, '--ink-secondary', surface),
        `Light --ink-secondary on ${surface}`
      ).toBeGreaterThanOrEqual(7.0);
      expect(
        pairContrast(lightBlock, '--ink-muted', surface),
        `Light --ink-muted on ${surface}`
      ).toBeGreaterThanOrEqual(4.5);
    }

    for (const fill of ctaFills) {
      expect(
        pairContrast(lightBlock, '--ink-on-accent', fill),
        `Light --ink-on-accent on ${fill}`
      ).toBeGreaterThanOrEqual(4.5);
    }

    for (const [fg, bg] of semanticTintPairs) {
      expect(pairContrast(lightBlock, fg, bg), `Light ${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5);
    }

    for (const [fg, bg, minRatio] of surfaceBandPairs) {
      expect(pairContrast(lightBlock, fg, bg), `Light ${fg} on ${bg}`).toBeGreaterThanOrEqual(
        minRatio
      );
    }
  });

  it('meets WCAG AA/AAA text & Decision 3A CTA contrast ratios in Twilight Dark mode', () => {
    for (const surface of ['--surface-canvas', '--surface-card', '--surface-rail', '--surface-inset']) {
      expect(
        pairContrast(darkBlock, '--ink-primary', surface),
        `Dark --ink-primary on ${surface}`
      ).toBeGreaterThanOrEqual(7.0);
      expect(
        pairContrast(darkBlock, '--ink-secondary', surface),
        `Dark --ink-secondary on ${surface}`
      ).toBeGreaterThanOrEqual(7.0);
      expect(
        pairContrast(darkBlock, '--ink-muted', surface),
        `Dark --ink-muted on ${surface}`
      ).toBeGreaterThanOrEqual(4.5);
    }

    for (const fill of ctaFills) {
      expect(
        pairContrast(darkBlock, '--ink-on-accent', fill),
        `Dark --ink-on-accent on ${fill} (Decision 3A AAA)`
      ).toBeGreaterThanOrEqual(7.0);
    }

    for (const [fg, bg] of semanticTintPairs) {
      expect(pairContrast(darkBlock, fg, bg), `Dark ${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5);
    }

    for (const [fg, bg, minRatio] of surfaceBandPairs) {
      expect(pairContrast(darkBlock, fg, bg), `Dark ${fg} on ${bg}`).toBeGreaterThanOrEqual(
        minRatio
      );
    }
  });
});

// ============================================================================
// 2. Shared Harnesses for Public / Member Hub & Staff Console Views
// ============================================================================

const PUBLIC_GUILD_ID = '111111111111111111';

const SAMPLE_POLICY = {
  organization: 'Wanna Learn More Network',
  version: '2.1',
  effective_date: '2026-01-15',
  summary: 'Plain-English summary of what data the bot stores and how to export or erase it.',
  sections: [
    {
      heading: 'What We Store',
      body: 'We store only the server settings, moderation cases, and optional feature data needed to operate the community safely.',
    },
    {
      heading: 'Your Rights',
      body: 'You can export a copy of your data, opt out of optional features, or request erasure at any time.',
    },
  ],
  opt_out_persistence_notice:
    'Your opt-out preference is stored so the bot continues honoring it until you opt back in.',
};

const SAMPLE_REQUEST_SCHEMA = {
  guild_id: PUBLIC_GUILD_ID,
  guild_name: 'WLMN Primary',
  title: 'Submit a Data Rights Request',
  intro: 'Ask for a copy of your data, request deletion, or update processing preferences.',
  request_types: [
    {
      value: 'access',
      label: 'Get a copy of my data',
      description: 'Receive an export of the personal records linked to your Discord account.',
    },
    {
      value: 'erasure',
      label: 'Delete my data',
      description: 'Request removal or anonymization of eligible records.',
    },
  ],
};

const SAMPLE_MEMBER_PORTAL = {
  guild_id: PUBLIC_GUILD_ID,
  guild_name: 'WLMN Primary',
  network_name: 'WLM Network',
  display_name: 'Alex',
  username: 'alex_wlm',
  avatar_url: null,
  is_guild_member: true,
  public_leaderboard_enabled: true,
  xp: {
    xp_opted_out: false,
    level: 7,
    total_xp: 4200,
    xp_7d: 350,
    xp_30d: 1200,
    all_time_rank: 4,
    rank_7d: 2,
    rank_30d: 3,
    xp_into_level: 300,
    xp_for_next_level: 500,
    effective_multiplier: 1.5,
    xp_to_next_rank: 85,
    next_role_reward: { level: 10, role_name: 'Regular' },
    daily_xp_14d: [
      { date: '2026-12-06', total_xp: 80, message_xp: 50, voice_xp: 20, reaction_xp: 10, bonus_xp: 0 },
      { date: '2026-12-07', total_xp: 120, message_xp: 90, voice_xp: 0, reaction_xp: 30, bonus_xp: 0 },
    ],
  },
  tomato: {
    game_opted_out: false,
    play_mode: 'full',
    player_title: 'Garden Regular',
    shared_across_network: true,
    coins: 640,
    tomatoes_thrown: 40,
    tomatoes_landed: 30,
    tomatoes_dodged: 12,
    perfect_catches: 4,
    best_hit_streak: 5,
    fastest_dodge_ms: 210,
    basil_given: 8,
    basil_received: 6,
    caprese_plated: 3,
    duels_won: 5,
    duels_lost: 2,
    daily_streak: 4,
    best_daily_streak: 9,
    basil_buff_charges: 2,
    splatted_until: null,
    goose_arsenal: [],
    inventory: [
      { name: 'Regular Tomato', quantity: 5 },
      { name: 'Fresh Basil', quantity: 2 },
    ],
  },
  qa: {
    qa_enabled: true,
    qa_opted_out: false,
    total_questions: 2,
    approved_questions: 2,
    pending_questions: 0,
    total_answers: 5,
    recent_questions: [],
  },
  profile: {
    has_profile: true,
    display_name: 'Alex',
    pronouns: 'they/them',
    timezone: 'America/New_York',
    bio_preview: 'Learning something new every day.',
    birthday_set: true,
    birthday_opted_out: false,
  },
  appeals: {
    total_appealable_cases: 0,
    active_appeals_count: 0,
    recent_cases: [],
  },
  supporter_privacy: {
    donations_enabled: true,
    has_supporter_link: true,
    active_restrictions_count: 0,
    active_restriction_labels: [],
    active_consents_count: 1,
  },
};

function renderPublicPage(ui, initialEntry) {
  return render(
    <MotionConfig reducedMotion="always">
      <MemoryRouter initialEntries={[initialEntry]}>
        <PreferencesProvider>
          <ToastProvider>{ui}</ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    </MotionConfig>
  );
}

function renderStaffPage(
  ui,
  initialEntry = `/g/${SANDBOX_GUILD_ID}/dashboard`,
  guildOverrides = {}
) {
  const activeGuild = buildSandboxGuildDescriptor(guildOverrides);
  const guildCtx = {
    activeGuild,
    activeGuildId: SANDBOX_GUILD_ID,
    connectedGuilds: [activeGuild],
    primaryGuildId: SANDBOX_GUILD_ID,
    isBotOwner: false,
    loading: false,
    selectGuild: vi.fn(),
    refreshGuilds: vi.fn(),
    updateActiveGuildLocal: vi.fn(),
  };
  const dossierCtx = {
    openDossier: vi.fn(),
    refreshTick: 0,
  };

  return render(
    <MotionConfig reducedMotion="always">
      <MemoryRouter initialEntries={[initialEntry]}>
        <PreferencesProvider>
          <ToastProvider>
            <GuildContext.Provider value={guildCtx}>
              <GuildMetadataProvider guildId={SANDBOX_GUILD_ID}>
                <DossierContext.Provider value={dossierCtx}>
                  <main id="main-content">{ui}</main>
                </DossierContext.Provider>
              </GuildMetadataProvider>
            </GuildContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    </MotionConfig>
  );
}

// ============================================================================
// 3. Automated WCAG 2.1 AA axe-core Audits Across Key Pages & Modals
// ============================================================================

const AXE_TEST_TIMEOUT_MS = 15_000;

describe('WCAG 2.1 AA axe-core audits: Public & Member Hub pages', () => {
  beforeEach(() => {
    window.localStorage.clear();
    api.setActiveGuildId(null);
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
  });

  it('PublicPrivacyPolicy has zero WCAG 2.1 AA violations', async () => {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (reqPath) => {
      if (reqPath.startsWith('/api/public/privacy/policy')) return SAMPLE_POLICY;
      if (reqPath.startsWith('/api/public/guilds')) {
        return { primary_guild_id: PUBLIC_GUILD_ID, guilds: [{ guild_id: PUBLIC_GUILD_ID, name: 'WLMN Primary', is_primary: true }] };
      }
      return {};
    });

    const { container } = renderPublicPage(<PublicPrivacyPolicy />, '/legal/privacy');
    await screen.findByText('What We Store');
    await expectNoAxeViolations(container, 'PublicPrivacyPolicy');
  }, AXE_TEST_TIMEOUT_MS);

  it('PublicPrivacyRequest has zero WCAG 2.1 AA violations', async () => {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (reqPath) => {
      if (reqPath.startsWith('/api/public/privacy/request')) return SAMPLE_REQUEST_SCHEMA;
      if (reqPath.startsWith('/api/public/guilds')) {
        return { primary_guild_id: PUBLIC_GUILD_ID, guilds: [{ guild_id: PUBLIC_GUILD_ID, name: 'WLMN Primary', is_primary: true }] };
      }
      return {};
    });

    const { container } = renderPublicPage(<PublicPrivacyRequest />, '/privacy/request');
    await screen.findByText('Get a copy of my data');
    await expectNoAxeViolations(container, 'PublicPrivacyRequest');
  }, AXE_TEST_TIMEOUT_MS);

  it('MemberPortal has zero WCAG 2.1 AA violations', async () => {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (reqPath) => {
      if (reqPath.startsWith('/api/member/guilds')) {
        return {
          primary_guild_id: PUBLIC_GUILD_ID,
          guilds: [{ guild_id: PUBLIC_GUILD_ID, name: 'WLMN Primary', is_primary: true, network_name: 'WLM Network' }],
        };
      }
      if (reqPath.startsWith('/api/member/me')) {
        return {
          user_id: '999999999999999999',
          username: 'alex_wlm',
          display_name: 'Alex',
          avatar_url: null,
          is_staff: false,
          is_guild_member: true,
          guild_id: PUBLIC_GUILD_ID,
        };
      }
      if (reqPath.startsWith('/api/member/portal')) return SAMPLE_MEMBER_PORTAL;
      return {};
    });

    const { container } = renderPublicPage(<MemberPortal />, `/portal?guild_id=${PUBLIC_GUILD_ID}`);
    await screen.findByText(/Garden Regular/i);
    await expectNoAxeViolations(container, 'MemberPortal');
  }, AXE_TEST_TIMEOUT_MS);
});

describe('WCAG 2.1 AA axe-core audits: Staff Console pages & QuickJumpModal', () => {
  beforeEach(() => {
    window.localStorage.clear();
    resetSandboxState();
    api.setActiveGuildId(SANDBOX_GUILD_ID);
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
  });

  it('Configuration has zero WCAG 2.1 AA violations', async () => {
    const activeGuild = buildSandboxGuildDescriptor();
    const { container } = renderStaffPage(
      <Configuration
        user={SANDBOX_USER}
        activeGuild={activeGuild}
        onSkipSetup={vi.fn()}
        onDirtyChange={vi.fn()}
        onBeforeNavigate={vi.fn()}
      />,
      `/g/${SANDBOX_GUILD_ID}/configuration`
    );
    await screen.findByRole('heading', { level: 1 });
    await waitFor(() => {
      expect(screen.queryByText(/loading server settings/i)).toBeNull();
      expect(container.querySelectorAll('button, input, select').length).toBeGreaterThan(5);
      expect(screen.getByText(/Portable Server Configuration/i)).toBeInTheDocument();
    });
    await expectNoAxeViolations(container, 'Configuration (with ConfigPortabilityCard)');
  }, AXE_TEST_TIMEOUT_MS);

  it('RehearsalStudio has zero WCAG 2.1 AA violations', async () => {
    const activeGuild = buildSandboxGuildDescriptor();
    const { container } = renderStaffPage(
      <RehearsalStudio user={SANDBOX_USER} activeGuild={activeGuild} />,
      `/g/${SANDBOX_GUILD_ID}/rehearsal`
    );
    await screen.findByRole('heading', { level: 1 });
    await screen.findByText(/Shadow Log/i);
    await waitFor(() => {
      expect(screen.queryByText(/loading rehearsal/i)).toBeNull();
    });
    await expectNoAxeViolations(container, 'RehearsalStudio');
  }, AXE_TEST_TIMEOUT_MS);

  it('Moderation (Flags & Flag Controls tabs) has zero WCAG 2.1 AA violations', async () => {
    const user = userEvent.setup();
    const { container } = renderStaffPage(
      <Moderation user={SANDBOX_USER} />,
      `/g/${SANDBOX_GUILD_ID}/moderation`
    );
    await screen.findByRole('heading', { level: 1 });
    await waitFor(() => {
      expect(container.querySelectorAll('[role="tab"]').length).toBeGreaterThan(2);
    });
    await expectNoAxeViolations(container, 'Moderation (default tab)');

    const flagControlsTab = screen.queryByRole('tab', { name: /Flag Controls/i });
    if (flagControlsTab) {
      await user.click(flagControlsTab);
      await waitFor(() => {
        expect(flagControlsTab).toHaveAttribute('aria-selected', 'true');
      });
      await expectNoAxeViolations(container, 'Moderation (Flag Controls tab)');
    }
  }, AXE_TEST_TIMEOUT_MS);

  it('PrivacyAdmin (Requests & Settings tabs) has zero WCAG 2.1 AA violations', async () => {
    const user = userEvent.setup();
    const { container } = renderStaffPage(
      <PrivacyAdmin user={SANDBOX_USER} />,
      `/g/${SANDBOX_GUILD_ID}/privacy-admin`
    );
    await screen.findByRole('heading', { level: 1 });
    await waitFor(() => {
      expect(screen.queryByText(/loading privacy/i)).toBeNull();
      expect(container.querySelectorAll('[role="tab"]').length).toBeGreaterThan(1);
    });
    await expectNoAxeViolations(container, 'PrivacyAdmin (default tab)');

    const settingsTab = screen.queryByRole('tab', { name: /Settings & Retention/i });
    if (settingsTab) {
      await user.click(settingsTab);
      await waitFor(() => {
        expect(settingsTab).toHaveAttribute('aria-selected', 'true');
      });
      await expectNoAxeViolations(container, 'PrivacyAdmin (Settings & Retention tab)');
    }
  }, AXE_TEST_TIMEOUT_MS);

  it('AuditLog has zero WCAG 2.1 AA violations', async () => {
    const activeGuild = buildSandboxGuildDescriptor();
    const { container } = renderStaffPage(
      <AuditLog user={SANDBOX_USER} activeGuild={activeGuild} />,
      `/g/${SANDBOX_GUILD_ID}/audit-log`
    );
    await screen.findByRole('heading', { level: 1 });
    await waitFor(() => {
      expect(screen.queryByText(/loading audit log/i)).toBeNull();
      expect(container.querySelectorAll('input, select, button').length).toBeGreaterThan(3);
    });
    await expectNoAxeViolations(container, 'AuditLog');
  }, AXE_TEST_TIMEOUT_MS);

  it('ChannelsStudio has zero WCAG 2.1 AA violations', async () => {
    const realApiFetch = api.apiFetch;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (reqPath, options) => {
      if (reqPath === '/api/channels/studio') {
        return {
          bot_connected: true,
          guild_id: SANDBOX_GUILD_ID,
          guild_name: 'Northwind Makers',
          premium_tier: 2,
          guild_max_bitrate: 256000,
          stage_max_bitrate: 64000,
          has_community: true,
          has_news_feature: true,
          bot_is_admin: true,
          bot_can_manage_channels: true,
          bot_can_manage_roles: true,
          actor_can_manage_channels: true,
          actor_can_sync_permissions: true,
          hidden_channel_count: 0,
          total_channel_count: 3,
          max_guild_channels: 500,
          max_category_children: 50,
          guild_emojis: [],
          uncategorized: [
            {
              id: '200000000000000001',
              name: 'rules',
              kind: 'text',
              parent_id: null,
              parent_name: null,
              position: 0,
              topic: 'Community rules and welcome info',
              nsfw: false,
              rate_limit_per_user: 0,
              default_auto_archive_duration: 1440,
              default_thread_rate_limit_per_user: 0,
              bitrate: null,
              user_limit: null,
              rtc_region: null,
              video_quality_mode: null,
              available_tags: [],
              default_sort_order: null,
              default_forum_layout: null,
              default_reaction_emoji: null,
              require_tag: false,
              flags: 0,
              overwrite_count: 1,
              role_overwrite_count: 1,
              member_overwrite_count: 0,
              sync_status: 'uncategorized',
              bot_can_manage: true,
              bot_can_sync_permissions: false,
              actor_can_manage: true,
              actor_can_sync_permissions: false,
              is_discord_system_protected: true,
              lock_status: null,
              usages: [{ key: 'discord_rules', label: 'Discord Rules', tone: 'critical' }],
            },
          ],
          categories: [
            {
              category: {
                id: '300000000000000001',
                name: 'Community Hub',
                kind: 'category',
                parent_id: null,
                parent_name: null,
                position: 0,
                topic: null,
                nsfw: false,
                rate_limit_per_user: 0,
                default_auto_archive_duration: null,
                default_thread_rate_limit_per_user: null,
                bitrate: null,
                user_limit: null,
                rtc_region: null,
                video_quality_mode: null,
                available_tags: [],
                default_sort_order: null,
                default_forum_layout: null,
                default_reaction_emoji: null,
                require_tag: false,
                flags: 0,
                overwrite_count: 2,
                role_overwrite_count: 2,
                member_overwrite_count: 0,
                sync_status: 'category',
                bot_can_manage: true,
                bot_can_sync_permissions: false,
                actor_can_manage: true,
                actor_can_sync_permissions: false,
                is_discord_system_protected: false,
                lock_status: null,
                usages: [],
              },
              channels: [
                {
                  id: '200000000000000010',
                  name: 'general-chat',
                  kind: 'text',
                  parent_id: '300000000000000001',
                  parent_name: 'Community Hub',
                  position: 0,
                  topic: 'Friendly everyday conversation',
                  nsfw: false,
                  rate_limit_per_user: 10,
                  default_auto_archive_duration: 1440,
                  default_thread_rate_limit_per_user: 0,
                  bitrate: null,
                  user_limit: null,
                  rtc_region: null,
                  video_quality_mode: null,
                  available_tags: [],
                  default_sort_order: null,
                  default_forum_layout: null,
                  default_reaction_emoji: null,
                  require_tag: false,
                  flags: 0,
                  overwrite_count: 3,
                  role_overwrite_count: 2,
                  member_overwrite_count: 1,
                  sync_status: 'custom',
                  bot_can_manage: true,
                  bot_can_sync_permissions: true,
                  actor_can_manage: true,
                  actor_can_sync_permissions: true,
                  is_discord_system_protected: false,
                  lock_status: null,
                  usages: [],
                },
              ],
            },
          ],
        };
      }
      return realApiFetch(reqPath, options);
    });

    const user = userEvent.setup();
    const { container } = renderStaffPage(
      <ChannelsStudio user={SANDBOX_USER} onDirtyChange={vi.fn()} />,
      `/g/${SANDBOX_GUILD_ID}/channels`
    );
    await screen.findByRole('heading', { level: 1 });
    const channelBtn = await screen.findByText(/general-chat/i);
    await expectNoAxeViolations(container, 'ChannelsStudio (overview)');

    await user.click(channelBtn);
    await waitFor(() => {
      expect(screen.getByDisplayValue('general-chat')).toBeInTheDocument();
    });
    await expectNoAxeViolations(container, 'ChannelsStudio (channel inspector)');
  }, AXE_TEST_TIMEOUT_MS);

  it('AutomodShield (Rules, Tester & Raid tabs) has zero WCAG 2.1 AA violations', async () => {
    const user = userEvent.setup();
    const { container } = renderStaffPage(
      <AutomodShield user={SANDBOX_USER} />,
      `/g/${SANDBOX_GUILD_ID}/automod`
    );
    await screen.findByRole('heading', { level: 1 });
    await screen.findByText(/External Invite Shield/i);
    await expectNoAxeViolations(container, 'AutomodShield (Rules tab)');

    const testerTab = screen.queryByRole('tab', { name: /Live Rule Tester/i });
    if (testerTab) {
      await user.click(testerTab);
      await waitFor(() => expect(testerTab).toHaveAttribute('aria-selected', 'true'));
      await expectNoAxeViolations(container, 'AutomodShield (Live Rule Tester tab)');
    }

    const raidTab = screen.queryByRole('tab', { name: /Raid Shield/i });
    if (raidTab) {
      await user.click(raidTab);
      await waitFor(() => expect(raidTab).toHaveAttribute('aria-selected', 'true'));
      await expectNoAxeViolations(container, 'AutomodShield (Raid Shield tab)');
    }
  }, AXE_TEST_TIMEOUT_MS);

  it('WelcomeWagon (Queue, Check-Ins & Roles/Census tabs) has zero WCAG 2.1 AA violations', async () => {
    const user = userEvent.setup();
    const { container } = renderStaffPage(
      <WelcomeWagon user={SANDBOX_USER} />,
      `/g/${SANDBOX_GUILD_ID}/welcome-wagon`
    );
    await screen.findByRole('heading', { level: 1 });
    await waitFor(() => {
      expect(screen.queryByText(/loading welcome/i)).toBeNull();
      expect(container.querySelectorAll('[role="tab"]').length).toBeGreaterThan(1);
    });
    await expectNoAxeViolations(container, 'WelcomeWagon (Welcome Queue tab)');

    const checkinsTab = screen.queryByRole('tab', { name: /Check-Ins/i });
    if (checkinsTab) {
      await user.click(checkinsTab);
      await waitFor(() => expect(checkinsTab).toHaveAttribute('aria-selected', 'true'));
      await expectNoAxeViolations(container, 'WelcomeWagon (Check-Ins tab)');
    }

    const rolesCensusTab = screen.queryByRole('tab', { name: /Self-Roles/i });
    if (rolesCensusTab) {
      await user.click(rolesCensusTab);
      await waitFor(() => expect(rolesCensusTab).toHaveAttribute('aria-selected', 'true'));
      await expectNoAxeViolations(container, 'WelcomeWagon (Self-Roles & Census tab)');
    }
  }, AXE_TEST_TIMEOUT_MS);

  it('DonationsAdmin (Links & Settings tabs) has zero WCAG 2.1 AA violations', async () => {
    const user = userEvent.setup();
    const { container } = renderStaffPage(
      <DonationsAdmin user={SANDBOX_USER} />,
      `/g/${SANDBOX_GUILD_ID}/donations`,
      { is_primary: true }
    );
    await screen.findByRole('heading', { level: 1 });
    await waitFor(() => {
      expect(container.querySelectorAll('[role="tab"]').length).toBeGreaterThan(1);
    });
    await expectNoAxeViolations(container, 'DonationsAdmin (Donor Links tab)');

    const settingsTab = screen.queryByRole('tab', { name: /Settings & Setup/i });
    if (settingsTab) {
      await user.click(settingsTab);
      await waitFor(() => expect(settingsTab).toHaveAttribute('aria-selected', 'true'));
      await expectNoAxeViolations(container, 'DonationsAdmin (Settings & Setup tab)');
    }
  }, AXE_TEST_TIMEOUT_MS);

  it('AskAMod (Queue & Settings tabs with SLA reminders) has zero WCAG 2.1 AA violations', async () => {
    const user = userEvent.setup();
    const { container } = renderStaffPage(
      <AskAMod user={SANDBOX_USER} />,
      `/g/${SANDBOX_GUILD_ID}/ask-a-mod`
    );
    await screen.findByRole('heading', { level: 1 });
    await waitFor(() => {
      expect(container.querySelectorAll('[role="tab"]').length).toBeGreaterThan(1);
    });
    await expectNoAxeViolations(container, 'AskAMod (Queue tab)');

    const settingsTab = screen.queryByRole('tab', { name: /Settings/i });
    if (settingsTab) {
      await user.click(settingsTab);
      await waitFor(() => expect(settingsTab).toHaveAttribute('aria-selected', 'true'));
      await expectNoAxeViolations(container, 'AskAMod (Settings tab with SLA controls)');
    }
  }, AXE_TEST_TIMEOUT_MS);

  it('RolesPermissions (Role Studio tab) has zero WCAG 2.1 AA violations', async () => {
    const { container } = renderStaffPage(
      <RolesPermissions user={SANDBOX_USER} onDirtyChange={vi.fn()} />,
      `/g/${SANDBOX_GUILD_ID}/roles`
    );
    await screen.findByRole('heading', { level: 1 });
    await waitFor(() => {
      expect(container.querySelectorAll('[role="tab"]').length).toBeGreaterThan(1);
    });
    await expectNoAxeViolations(container, 'RolesPermissions (Role Studio tab)');
  }, AXE_TEST_TIMEOUT_MS);

  it('OwnerNetworks (with Slash Command Sync Preview) has zero WCAG 2.1 AA violations', async () => {
    const realApiFetch = api.apiFetch;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (reqPath, options) => {
      if (reqPath === '/api/owner/guilds') {
        return {
          guilds: [
            {
              guild_id: SANDBOX_GUILD_ID,
              name: 'Northwind Makers',
              online: true,
              is_primary: true,
              member_count: 2500,
              network_id: null,
            },
          ],
          allowed_guild_ids: [],
        };
      }
      if (reqPath === '/api/owner/networks') {
        return { networks: [] };
      }
      return realApiFetch(reqPath, options);
    });

    const { container } = renderStaffPage(<OwnerNetworks />, '/owner/networks');
    await screen.findByRole('heading', { level: 1 });
    await screen.findByRole('button', { name: /Preview Diff \(Dry Run\)/i });
    await expectNoAxeViolations(container, 'OwnerNetworks (Slash Command Sync Preview)');
  }, AXE_TEST_TIMEOUT_MS);

  it('QuickJumpModal, ConfirmDialog, MySessionsModal & StepUpConfirmModal have zero WCAG 2.1 AA violations', async () => {
    const activeGuild = buildSandboxGuildDescriptor();
    const { unmount } = renderStaffPage(
      <QuickJumpModal
        open
        onClose={vi.fn()}
        guildId={SANDBOX_GUILD_ID}
        activeGuild={activeGuild}
        user={SANDBOX_USER}
        connectedGuilds={[activeGuild]}
        isBotOwner={false}
      />,
      `/g/${SANDBOX_GUILD_ID}/dashboard`
    );
    const quickJump = await screen.findByRole('dialog');
    await expectNoAxeViolations(quickJump, 'QuickJumpModal', { isModal: true });
    unmount();

    const confirmRender = renderStaffPage(
      <ConfirmDialog
        open
        title="Confirm Channel Lock"
        description="Locking this channel pauses member messages until unlocked."
        confirmLabel="Lock Channel"
        variant="danger"
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />
    );
    const confirmDlg = await screen.findByRole('dialog');
    await expectNoAxeViolations(confirmDlg, 'ConfirmDialog', { isModal: true });
    confirmRender.unmount();

    const sessionsRender = renderStaffPage(
      <MySessionsModal open onClose={vi.fn()} onSignedOutEverywhere={vi.fn()} />
    );
    const sessionsDlg = await screen.findByRole('dialog');
    await expectNoAxeViolations(sessionsDlg, 'MySessionsModal', { isModal: true });
    sessionsRender.unmount();

    const stepUpRender = renderStaffPage(
      <StepUpConfirmModal
        open
        actionType="channel_delete"
        targetId="200000000000000010"
        title="Delete #general-chat?"
        description="Deleting this channel permanently removes its messages and clears bot links."
        consequences={[
          'Discord removes #general-chat and its history immediately.',
          'Stored bot settings referencing this channel are cleared.',
        ]}
        confirmLabel="Delete Channel"
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />
    );
    const stepUpDlg = await screen.findByRole('dialog', { name: 'Delete #general-chat?' });
    await screen.findByText('Single-use confirmation ready');
    await expectNoAxeViolations(stepUpDlg, 'StepUpConfirmModal', { isModal: true });
    stepUpRender.unmount();
  }, AXE_TEST_TIMEOUT_MS);
});
