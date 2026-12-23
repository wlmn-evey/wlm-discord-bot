import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as api from '../../api';
import { PreferencesProvider } from '../../context/PreferencesProvider';
import { ToastProvider } from '../../context/ToastProvider';
import { AppealsQueueTab } from './ModerationExtendedTabs';
import CaseDetailModal from './CaseDetailModal';

const FREE = { turn_down: null, accept: null, lift: null };
const NOT_YOURS = 'You gave this penalty, so someone else has to decide.';
const TOO_LOW = 'A colleague gave this penalty. Someone with a higher role has to accept the appeal.';

const appealRow = (more) => ({
  id: 5, case_id: 42, action: 'timeout', status: 'pending', result: 'waiting',
  appellant_id: '900000000000000099', appellant_name: 'Kai', original_moderator_name: 'Taylor',
  case_reason: 'Kept posting links', reason: 'I had been asked to share it.', reviewer_reason: null, reviewer_name: null,
  timeout_at: '2099-12-23T00:00:00Z', cannot: FREE, ...more,
});

function inConsole(children) {
  return render(
    <MemoryRouter>
      <PreferencesProvider>
        <ToastProvider>{children}</ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

function showList(appeal) {
  const onResolved = vi.fn();
  inConsole(
    <AppealsQueueTab
      appealsData={{ appeals: [appeal], total: 1 }}
      statusFilter="pending"
      onStatusFilterChange={vi.fn()}
      onOpenDossier={vi.fn()}
      onInspectCase={vi.fn()}
      onResolved={onResolved}
    />
  );
  return onResolved;
}

/** The server's answer to a decision, and what was sent to it. */
function decides(answer) {
  return vi.spyOn(api, 'apiFetch').mockImplementation(async () => {
    if (answer instanceof Error) throw answer;
    return { dm_sent: true, penalty_now: null, reversal_status: null, ...answer };
  });
}

const sentTo = (fetch) => [fetch.mock.calls[0][0], JSON.parse(fetch.mock.calls[0][1].body)];

async function openAppeal(user, button = 'Review') {
  await user.click(screen.getByRole('button', { name: `${button} appeal #5` }));
  return within(await screen.findByRole('dialog', { name: 'Review Appeal #5' }));
}

describe('Deciding about an appeal', () => {
  afterEach(() => vi.restoreAllMocks());

  it('starts without a decision, and sends the one that was made', async () => {
    const user = userEvent.setup();
    const fetch = decides({
      appeal: { result: 'accepted' }, penalty_now: 'lifted', reversal_status: 'The timeout was lifted.',
    });
    const onResolved = showList(appealRow());
    const dialog = await openAppeal(user);

    for (const choice of dialog.getAllByRole('radio')) {
      expect(choice).not.toBeChecked();
      expect(choice).toBeRequired();
    }
    expect(dialog.queryByLabelText('Lift the timeout on Discord too')).toBeNull();
    await user.click(dialog.getByRole('radio', { name: /^Accept/ }));
    expect(dialog.getByLabelText('Lift the timeout on Discord too')).toBeChecked();
    await user.type(dialog.getByLabelText(/^Why/), '  Taylor confirmed it.  ');
    await user.click(dialog.getByRole('button', { name: 'Save Decision' }));

    expect(await screen.findByRole('status')).toHaveTextContent('Appeal #5: Accepted. The timeout was lifted.');
    expect(sentTo(fetch)).toEqual(['/api/moderation/appeals/5/resolve', {
      status: 'overturned', reason: 'Taylor confirmed it.', reverse_action: true, dm_user: true,
    }]);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(onResolved).toHaveBeenCalledOnce();
  });

  it.each([
    [/^Partly accept/, 'reduced', 'partly_accepted', 'Partly accepted'],
    [/^Turn down/, 'upheld', 'turned_down', 'Turned down'],
  ])('says what a decision means: %s', async (choice, status, result, label) => {
    const user = userEvent.setup();
    const fetch = decides({ appeal: { result }, dm_sent: false });
    showList(appealRow());
    const dialog = await openAppeal(user);
    await user.click(dialog.getByRole('radio', { name: choice }));
    // Only an accepted appeal takes the penalty back.
    expect(dialog.queryByLabelText(/Lift the timeout/)).toBeNull();
    await user.type(dialog.getByLabelText(/^Why/), 'Because.');
    await user.click(dialog.getByRole('button', { name: 'Save Decision' }));
    expect(await screen.findByRole('status')).toHaveTextContent(
      `Appeal #5: ${label}. They couldn’t get a private message.`
    );
    expect(sentTo(fetch)[1].status).toBe(status);
  });

  it('warns when the penalty is still in place on Discord', async () => {
    const user = userEvent.setup();
    decides({
      appeal: { result: 'accepted' }, penalty_now: 'not_lifted', reversal_status: 'The ban is still in place.',
    });
    showList(appealRow({ action: 'tempban' }));
    const dialog = await openAppeal(user);
    await user.click(dialog.getByRole('radio', { name: /^Accept/ }));
    await user.type(dialog.getByLabelText(/^Why/), 'Because.');
    await user.click(dialog.getByRole('button', { name: 'Save Decision' }));
    const message = await screen.findByRole('status');
    expect(message).toHaveTextContent('Appeal #5: Accepted. The ban is still in place.');
    expect(message.className).toContain('bg-ochre-bg');
  });

  it.each(['warn_yellow', 'warn_red', 'kick', 'softban'])('offers nothing to lift for %s', async (action) => {
    const user = userEvent.setup();
    showList(appealRow({ action }));
    const dialog = await openAppeal(user);
    await user.click(dialog.getByRole('radio', { name: /^Accept/ }));
    expect(dialog.queryByLabelText(/on Discord too/)).toBeNull();
  });

  it('says beforehand that someone can’t accept it, and lets them turn it down', async () => {
    const user = userEvent.setup();
    showList(appealRow({ cannot: { ...FREE, accept: TOO_LOW } }));
    expect(screen.getByText('You can turn it down, but not accept it.')).toBeVisible();
    const dialog = await openAppeal(user);
    expect(dialog.getByRole('radio', { name: /^Accept/ })).toBeDisabled();
    expect(dialog.getByRole('radio', { name: /^Partly accept/ })).toBeDisabled();
    expect(dialog.getByRole('radio', { name: /^Turn down/ })).toBeEnabled();
    expect(dialog.getByText(TOO_LOW)).toBeVisible();
  });

  it('shows the appeal without a form to someone who can’t decide at all', async () => {
    const user = userEvent.setup();
    showList(appealRow({ cannot: { turn_down: NOT_YOURS, accept: NOT_YOURS, lift: NOT_YOURS } }));
    expect(screen.getByText(NOT_YOURS)).toBeVisible();
    const dialog = await openAppeal(user, 'Read');
    expect(dialog.getByText('Kept posting links')).toBeVisible();
    expect(dialog.getByText('I had been asked to share it.')).toBeVisible();
    expect(dialog.getByText(NOT_YOURS)).toBeVisible();
    expect(dialog.queryByRole('radio')).toBeNull();
    expect(dialog.queryByRole('button', { name: 'Save Decision' })).toBeNull();
  });

  it('accepts without lifting the penalty when they may not lift it', async () => {
    const user = userEvent.setup();
    const why = 'Discord’s Ban Members permission is required to reverse a ban.';
    const fetch = decides({ appeal: { result: 'accepted' } });
    showList(appealRow({ action: 'ban', cannot: { ...FREE, lift: why } }));
    const dialog = await openAppeal(user);
    await user.click(dialog.getByRole('radio', { name: /^Accept/ }));
    const lift = dialog.getByLabelText('Lift the ban on Discord too');
    expect(lift).toBeDisabled();
    expect(lift).not.toBeChecked();
    expect(dialog.getByText(why)).toBeVisible();
    await user.type(dialog.getByLabelText(/^Why/), 'Because.');
    await user.click(dialog.getByRole('button', { name: 'Save Decision' }));
    await waitFor(() => expect(fetch).toHaveBeenCalled());
    expect(sentTo(fetch)[1].reverse_action).toBe(false);
  });

  it('keeps what was written when saving fails, and lets go when someone else was faster', async () => {
    const user = userEvent.setup();
    decides(new Error('Discord didn’t answer.'));
    const onResolved = showList(appealRow());
    const dialog = await openAppeal(user);
    await user.click(dialog.getByRole('radio', { name: /^Turn down/ }));
    await user.type(dialog.getByLabelText(/^Why/), 'Because.');
    await user.click(dialog.getByRole('button', { name: 'Save Decision' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('Discord didn’t answer.');
    expect(dialog.getByLabelText(/^Why/)).toHaveValue('Because.');
    expect(onResolved).not.toHaveBeenCalled();

    decides(Object.assign(new Error('Appeal #5 is already closed: Accepted.'), { status: 409 }));
    await user.click(dialog.getByRole('button', { name: 'Save Decision' }));
    await screen.findByText('Appeal #5 is already closed: Accepted.');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(onResolved).toHaveBeenCalledOnce();
  });

  it('lists closed appeals with their result and the case behind them', () => {
    showList(appealRow({ status: 'upheld', result: 'ran_out', cannot: null }));
    expect(screen.getByText('Not decided in time')).toBeVisible();
    expect(screen.queryByText(/^Due/)).toBeNull();
    expect(screen.queryByRole('button', { name: /^(Review|Read)/ })).toBeNull();
    expect(screen.getByRole('button', { name: 'Case #42 (Timed Out)' })).toBeVisible();
  });
});

describe('Voiding a case that was appealed', () => {
  afterEach(() => vi.restoreAllMocks());

  async function openCase(action, appeal) {
    let answer = { penalty_now: 'lifted', reversal_status: 'The timeout was lifted.' };
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options) => {
      if (options?.method === 'POST') return answer;
      return {
        case: {
          id: 42, action, reason: 'Kept posting links', target_user_name: 'Kai', moderator_name: 'Taylor',
          track: 'conduct', severity_weight: 1, created_at: '2026-12-20T00:00:00Z', voided_at: null,
        },
        comments: [], appeal,
      };
    });
    inConsole(<CaseDetailModal caseId={42} onClose={vi.fn()} onUpdated={vi.fn()} />);
    await screen.findByText('Kept posting links');
    return (next) => { answer = next; };
  }

  async function voidIt(user) {
    await user.type(screen.getByPlaceholderText(/Why is this case being voided/), 'Wrong person');
    await user.click(screen.getByRole('button', { name: 'Void Case #42' }));
    const confirm = await screen.findByRole('dialog', { name: 'Void Case #42?' });
    const text = confirm.textContent;
    await user.click(within(confirm).getByRole('button', { name: 'Void Case' }));
    return text;
  }

  it('says that it accepts the waiting appeal too', async () => {
    const user = userEvent.setup();
    await openCase('timeout', appealRow());
    expect(screen.getByText('Waiting for a decision')).toBeVisible();
    expect(screen.getByText('This also accepts Appeal #5. The member is told so and can read what you write here.')).toBeVisible();
    const text = await voidIt(user);
    expect(text).toContain('The timeout is lifted on Discord if it still applies. Appeal #5 is accepted.');
    expect(await screen.findByRole('status')).toHaveTextContent('Voided Case #42. The timeout was lifted.');
  });

  it('says nothing about Discord or an appeal when there is nothing to say', async () => {
    const user = userEvent.setup();
    const answers = await openCase('warn_red', appealRow({ status: 'upheld', result: 'turned_down' }));
    answers({ penalty_now: 'not_on_discord', reversal_status: null });
    expect(screen.getByText('Turned down')).toBeVisible();
    expect(screen.queryByText(/This also accepts/)).toBeNull();
    expect(screen.queryByLabelText(/on Discord too/)).toBeNull();
    const text = await voidIt(user);
    expect(text).not.toMatch(/Discord|Appeal #5/);
    expect(await screen.findByRole('status')).toHaveTextContent(/^Voided Case #42\.$/);
  });
});
