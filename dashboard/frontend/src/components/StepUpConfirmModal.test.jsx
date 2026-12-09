import React from 'react';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import StepUpConfirmModal from './StepUpConfirmModal';

describe('StepUpConfirmModal', () => {
  let apiFetchSpy;

  beforeEach(() => {
    apiFetchSpy = vi.spyOn(api, 'apiFetch');
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('portals into document.body, requests a challenge, never exposes the raw token in DOM, and forwards it to onConfirm', async () => {
    const user = userEvent.setup();
    const secretToken = 'a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2';
    apiFetchSpy.mockResolvedValueOnce({
      confirmation_token: secretToken,
      action_type: 'channel_delete',
      target_id: '200000000000000020',
      expires_at: new Date(Date.now() + 300_000).toISOString(),
      ttl_seconds: 300,
      header_name: 'X-WLM-Step-Up-Token',
    });

    const onConfirm = vi.fn().mockResolvedValue(undefined);
    const onCancel = vi.fn();

    const { container } = render(
      <div data-testid="clipped-parent" style={{ overflow: 'hidden' }}>
        <StepUpConfirmModal
          open
          actionType="channel_delete"
          targetId="200000000000000020"
          title="Delete #mod-log?"
          description="Deleting this channel permanently removes its messages and clears bot links."
          consequences={[
            'Discord removes #mod-log and its history immediately.',
            'Stored bot settings referencing this channel are cleared.',
          ]}
          confirmLabel="Delete Channel"
          onConfirm={onConfirm}
          onCancel={onCancel}
        />
      </div>
    );

    const dialog = await screen.findByRole('dialog', { name: 'Delete #mod-log?' });
    expect(container.contains(dialog)).toBe(false);
    expect(document.body.contains(dialog)).toBe(true);

    // Must request challenge bound to action_type & target_id
    await waitFor(() => {
      expect(apiFetchSpy).toHaveBeenCalledWith(
        '/api/admin/step-up/request',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            action_type: 'channel_delete',
            target_id: '200000000000000020',
          }),
        })
      );
    });

    // Shows clear non-color status text & countdown
    expect(await screen.findByText('Single-use confirmation ready')).toBeInTheDocument();
    expect(screen.getByText(/What happens when you confirm:/i)).toBeInTheDocument();

    // Never expose raw secret token in DOM and never use em/en dashes in UI copy
    expect(document.body.textContent).not.toContain(secretToken);
    expect(document.body.textContent).not.toMatch(/[—–]/);

    const confirmBtn = screen.getByRole('button', { name: 'Delete Channel' });
    expect(confirmBtn).toBeEnabled();
    await user.click(confirmBtn);

    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onConfirm).toHaveBeenCalledWith(secretToken);
  });

  it('enforces optional typed phrase matching before enabling confirm', async () => {
    const user = userEvent.setup();
    apiFetchSpy.mockResolvedValueOnce({
      confirmation_token: 'tok-typed-phrase-1234',
      action_type: 'role_delete',
      target_id: '100000000000000001',
      expires_at: new Date(Date.now() + 300_000).toISOString(),
      ttl_seconds: 300,
    });
    const onConfirm = vi.fn().mockResolvedValue(undefined);

    render(
      <StepUpConfirmModal
        open
        actionType="role_delete"
        targetId="100000000000000001"
        title="Delete @Moderators?"
        description="Removes @Moderators from every member."
        requireTypedPhrase="Moderators"
        confirmLabel="Delete Role"
        onConfirm={onConfirm}
        onCancel={vi.fn()}
      />
    );

    await screen.findByText('Single-use confirmation ready');
    const confirmBtn = screen.getByRole('button', { name: 'Delete Role' });
    expect(confirmBtn).toBeDisabled();

    await user.type(screen.getByPlaceholderText('Moderators'), 'Moderators');
    expect(confirmBtn).toBeEnabled();

    await user.click(confirmBtn);
    expect(onConfirm).toHaveBeenCalledWith('tok-typed-phrase-1234');
  });

  it('disables confirm upon challenge expiry and lets the admin request a fresh token', async () => {
    vi.useFakeTimers();

    apiFetchSpy
      .mockResolvedValueOnce({
        confirmation_token: 'short-lived-token-1',
        action_type: 'session_revoke',
        target_id: '5002',
        expires_at: new Date(Date.now() + 2_000).toISOString(),
        ttl_seconds: 2,
      })
      .mockResolvedValueOnce({
        confirmation_token: 'fresh-token-2',
        action_type: 'session_revoke',
        target_id: '5002',
        expires_at: new Date(Date.now() + 300_000).toISOString(),
        ttl_seconds: 300,
      });

    const onConfirm = vi.fn().mockResolvedValue(undefined);

    render(
      <StepUpConfirmModal
        open
        actionType="session_revoke"
        targetId="5002"
        title="Force sign out Jordan?"
        description="Ends every active dashboard session for Jordan."
        confirmLabel="Force Sign Out"
        onConfirm={onConfirm}
        onCancel={vi.fn()}
      />
    );

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(screen.getByText('Confirmation expiring soon')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Force Sign Out' })).toBeEnabled();

    // Advance past 2-second TTL
    await act(async () => {
      vi.advanceTimersByTime(3_000);
    });

    expect(screen.getByText('Confirmation expired')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Force Sign Out' })).toBeDisabled();

    // Click Request Fresh Confirmation
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Request Fresh Confirmation' }));
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(screen.getByText('Single-use confirmation ready')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Force Sign Out' })).toBeEnabled();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Force Sign Out' }));
      await Promise.resolve();
    });

    expect(onConfirm).toHaveBeenCalledWith('fresh-token-2');
  });

  it('shows retry UI on request failure and recovers cleanly when retrying', async () => {
    const user = userEvent.setup();
    apiFetchSpy
      .mockRejectedValueOnce(new api.ApiError('Rate limited. Try again shortly.', { status: 429 }))
      .mockResolvedValueOnce({
        confirmation_token: 'recovered-token-99',
        action_type: 'privacy_erasure',
        target_id: '7',
        expires_at: new Date(Date.now() + 300_000).toISOString(),
        ttl_seconds: 300,
      });

    const onConfirm = vi.fn().mockResolvedValue(undefined);

    render(
      <StepUpConfirmModal
        open
        actionType="privacy_erasure"
        targetId="7"
        title="Execute Permanent Personal Data Erasure?"
        description="Permanently deletes member personal data."
        confirmLabel="Execute Erasure"
        onConfirm={onConfirm}
        onCancel={vi.fn()}
      />
    );

    expect(await screen.findByText('Confirmation unavailable')).toBeInTheDocument();
    expect(screen.getByText(/Rate limited/i)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Execute Erasure' })).toBeDisabled();

    await user.click(screen.getByRole('button', { name: 'Retry Confirmation' }));
    expect(await screen.findByText('Single-use confirmation ready')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Execute Erasure' }));
    expect(onConfirm).toHaveBeenCalledWith('recovered-token-99');
  });

  it('closes on Escape key when not busy and prompts refresh when onConfirm rejects with step_up_invalid', async () => {
    const user = userEvent.setup();
    apiFetchSpy.mockResolvedValueOnce({
      confirmation_token: 'stale-token-1',
      action_type: 'role_grant_administrator',
      target_id: 'create:Lead Steward',
      expires_at: new Date(Date.now() + 300_000).toISOString(),
      ttl_seconds: 300,
    });

    const onCancel = vi.fn();
    const onConfirm = vi.fn().mockRejectedValueOnce(
      new api.ApiError('Step-up confirmation token is invalid, expired, or has already been used.', {
        status: 409,
        code: 'step_up_invalid',
      })
    );

    render(
      <StepUpConfirmModal
        open
        actionType="role_grant_administrator"
        targetId="create:Lead Steward"
        title="Grant full Administrator access?"
        description="Grants full Administrator permissions."
        confirmLabel="Confirm & Grant Administrator"
        onConfirm={onConfirm}
        onCancel={onCancel}
      />
    );

    await screen.findByText('Single-use confirmation ready');
    await user.click(screen.getByRole('button', { name: 'Confirm & Grant Administrator' }));

    expect(await screen.findByText('Confirmation unavailable')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Retry Confirmation' })).toBeInTheDocument();

    await user.keyboard('{Escape}');
    expect(onCancel).toHaveBeenCalledTimes(1);
  });
});
