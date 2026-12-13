import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import React from 'react';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { PreferencesProvider } from '../context/PreferencesProvider';
import ModalPortal from './ModalPortal';
import ConfirmDialog from './ConfirmDialog';
import Header from './Header';
import BulkChannelActionBar from './channels/BulkChannelActionBar';

const SRC_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

describe('ModalPortal & overlay layering (DESIGN-01 / FE-01 & DESIGN-08)', () => {
  it('portals children directly into document.body outside a clipped/transformed parent container', () => {
    const { container } = render(
      <div
        data-testid="trapping-parent"
        style={{ overflow: 'hidden', transform: 'translateY(0)' }}
      >
        <ModalPortal>
          <div data-testid="portaled-overlay" className="fixed inset-0 z-50">
            Overlay Content
          </div>
        </ModalPortal>
      </div>
    );

    const parent = screen.getByTestId('trapping-parent');
    const overlay = screen.getByTestId('portaled-overlay');

    expect(container.contains(parent)).toBe(true);
    expect(parent.contains(overlay)).toBe(false);
    expect(container.contains(overlay)).toBe(false);
    expect(document.body.contains(overlay)).toBe(true);
    expect(overlay.parentElement).toBe(document.body);
  });

  it('portals ConfirmDialog into document.body above Header z-40 and handles confirm/cancel clicks', async () => {
    const user = userEvent.setup();
    const onConfirm = vi.fn();
    const onCancel = vi.fn();

    const { container } = render(
      <div data-testid="scroll-main" className="overflow-y-auto">
        <ConfirmDialog
          open
          variant="danger"
          title="Delete shadow rule?"
          description="This removes the rule permanently."
          confirmLabel="Delete Rule"
          onConfirm={onConfirm}
          onCancel={onCancel}
        />
      </div>
    );

    const dialog = screen.getByRole('dialog', { name: 'Delete shadow rule?' });
    expect(container.contains(dialog)).toBe(false);
    expect(document.body.contains(dialog)).toBe(true);
    expect(dialog.className).toContain('fixed inset-0');
    expect(dialog.className).toContain('z-[60]');
    expect(dialog).toHaveAccessibleDescription('This removes the rule permanently.');
    const panel = dialog.querySelector('.wlm-popover');
    expect(panel.classList.contains('max-h-[calc(100dvh-2rem)]')).toBe(true);
    expect(panel).toHaveClass('overflow-y-auto');
    expect(screen.getByRole('button', { name: 'Delete Rule' }).parentElement)
      .toHaveClass('flex-wrap');

    await user.click(screen.getByRole('button', { name: 'Delete Rule' }));
    expect(onConfirm).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it('portals BulkChannelActionBar into document.body above Header z-40', () => {
    const { container } = render(
      <PreferencesProvider>
        <div data-testid="channels-column" className="overflow-y-auto">
          <BulkChannelActionBar
            selectedChannels={[
              {
                id: '200000000000000010',
                name: 'general-chat',
                kind: 'text',
                parent_id: null,
                bot_can_manage: true,
                actor_can_manage: true,
                lock_status: null,
              },
            ]}
            categories={[]}
            canSyncPermissions
            busy={false}
            onClearSelection={vi.fn()}
            onExecuteBulk={vi.fn()}
          />
        </div>
      </PreferencesProvider>
    );

    const bar = screen.getByRole('region', { name: 'Bulk channel actions' });
    expect(container.contains(bar)).toBe(false);
    expect(document.body.contains(bar)).toBe(true);
    expect(bar.className).toContain('fixed');
    expect(bar.className).toContain('z-[45]');
  });

  it('renders Header with z-40 so ComfortControls popovers clear TelescopingRibbon (z-20) while staying below modals (z-50+)', () => {
    render(
      <PreferencesProvider>
        <Header
          status={{ logged_in: true, bot_tag: 'WLM Bot', auth_required: true }}
          user={{
            id: '111111111111111111',
            display_name: 'Evey Admin',
            capabilities: { is_admin: true },
          }}
          activeGuild={{ guild_id: '222222222222222222', name: 'WLM Main' }}
          currentSection="Automod & Raid Shield"
          currentGroup="Safety & Support"
          onLogout={vi.fn()}
          onOpenMenu={vi.fn()}
          onOpenQuickJump={vi.fn()}
          onOpenSessions={vi.fn()}
        />
      </PreferencesProvider>
    );

    const header = screen.getByRole('banner');
    expect(header.className).toContain('z-40');
    expect(header.className).not.toContain('z-20');
  });

  it('removes modal-trapping wlm-page-enter wrappers and releases transform on wlm-fade-lift settle', () => {
    const css = fs.readFileSync(path.join(SRC_DIR, 'index.css'), 'utf8');
    const keyframeMatch = css.match(/@keyframes\s+wlm-fade-lift\s*\{[\s\S]*?\n\}/);
    expect(keyframeMatch).not.toBeNull();
    expect(keyframeMatch[0]).toContain('transform: none;');
    expect(keyframeMatch[0]).not.toContain('transform: translateY(0)');

    const filesWithoutPageEnter = [
      'App.jsx',
      'pages/MemberProfile.jsx',
      'pages/MemberAppeals.jsx',
      'pages/MemberDonateClaim.jsx',
      'pages/MemberPrivacySettings.jsx',
      'pages/PublicPrivacyPolicy.jsx',
      'pages/PublicPrivacyRequest.jsx',
    ];
    for (const relPath of filesWithoutPageEnter) {
      const source = fs.readFileSync(path.join(SRC_DIR, relPath), 'utf8');
      expect(source, `${relPath} must not wrap views in wlm-page-enter`).not.toContain(
        'wlm-page-enter'
      );
    }
  });
});
