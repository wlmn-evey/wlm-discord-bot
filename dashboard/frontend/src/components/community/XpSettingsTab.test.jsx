import React from 'react';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../../api';
import { GuildMetadataContext } from '../../context/GuildMetadataContext';
import { ToastProvider } from '../../context/ToastProvider';
import XpSettingsTab from './XpSettingsTab';

const MOCK_XP_SETTINGS = {
  settings: {
    message_xp_enabled: true,
    message_xp_min: 10,
    message_xp_max: 25,
    message_cooldown_seconds: 60,
    message_min_length: 5,
    message_daily_cap: 0,
    voice_xp_enabled: false,
    voice_xp_per_interval: 10,
    voice_interval_minutes: 5,
    voice_daily_cap: 0,
    voice_min_channel_members: 2,
    reaction_xp_enabled: false,
    reaction_xp_min: 2,
    reaction_xp_max: 5,
    reaction_cooldown_seconds: 30,
    reaction_daily_cap: 0,
    admin_daily_award_cap: 5000,
  },
  excluded_role_ids: [],
  multipliers: [],
};

const MOCK_ROLES = [
  {
    id: '401',
    name: 'Level 5 Star',
    position: 4,
    managed: false,
    bot_can_manage: true,
    cosmetic_eligible: true,
    color: 0xf59e0b,
  },
];

function renderXpTab() {
  const metaValue = {
    guildId: '555111222333444555',
    guildName: 'Oakridge Makers',
    botConnected: true,
    botPermissions: { manage_roles: true, manage_channels: true },
    botTopPosition: 10,
    botTopRoleId: '900',
    botCeilingCompressed: false,
    hasCommunity: true,
    hasNewsFeature: true,
    channels: [],
    textChannels: [],
    forumChannels: [],
    categories: [],
    roles: MOCK_ROLES,
    getRole: (id) => MOCK_ROLES.find((r) => r.id === String(id)) || null,
    upsertChannel: vi.fn(),
    upsertRole: vi.fn(),
    refreshMetadata: vi.fn(),
  };

  return render(
    <ToastProvider>
      <GuildMetadataContext.Provider value={metaValue}>
        <XpSettingsTab refreshKey={0} />
      </GuildMetadataContext.Provider>
    </ToastProvider>
  );
}

describe('XpSettingsTab level milestone reward validation', () => {
  beforeEach(() => {
    api.setActiveGuildId('555111222333444555');
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
  });

  it('requires a selected role and clamps level to 2..=rewardsRes.max_level', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/xp/settings') return MOCK_XP_SETTINGS;
      if (path === '/api/config') {
        return {
          xp_excluded_channel_ids: [],
          xp_excluded_category_ids: [],
        };
      }
      return {};
    });
    vi.spyOn(api, 'getXpLevelRewards').mockResolvedValue({
      rewards: [],
      max_level: 386,
    });
    const saveSpy = vi.spyOn(api, 'saveXpLevelReward').mockResolvedValue({
      ok: true,
      reward: {
        level: 10,
        role_id: '401',
        role_name: 'Level 5 Star',
        bonus_coins: 50,
      },
    });

    renderXpTab();

    const saveBtn = await screen.findByRole('button', { name: /Save Reward/i });
    const levelInput = screen.getByLabelText(/Level \(2-386\)/i);
    const coinsInput = screen.getByLabelText(/Bonus Coins/i);

    expect(levelInput).toHaveAttribute('min', '2');
    expect(levelInput).toHaveAttribute('max', '386');

    // Without a selected role, Save Reward stays disabled even when bonus coins > 0
    await user.clear(coinsInput);
    await user.type(coinsInput, '50');
    expect(saveBtn).toBeDisabled();

    // Select a role -> Save Reward becomes enabled
    await user.click(screen.getByRole('combobox', { name: 'Reward Role' }));
    await user.click(screen.getByRole('option', { name: /@Level 5 Star/i }));
    expect(saveBtn).not.toBeDisabled();

    // Level 1 is rejected client-side without calling API
    fireEvent.change(levelInput, { target: { value: '1' } });
    fireEvent.submit(saveBtn.closest('form'));
    expect(await screen.findByText(/between 2 and 386/i)).toBeInTheDocument();
    expect(saveSpy).not.toHaveBeenCalled();

    // Level 387 (> max_level) is rejected client-side without calling API
    fireEvent.change(levelInput, { target: { value: '387' } });
    fireEvent.submit(saveBtn.closest('form'));
    expect(saveSpy).not.toHaveBeenCalled();

    // Valid level 10 submits non-null role_id
    fireEvent.change(levelInput, { target: { value: '10' } });
    fireEvent.submit(saveBtn.closest('form'));
    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledWith({
        level: 10,
        role_id: '401',
        bonus_coins: 50,
      });
    });
  });
});
