import React from 'react';
import { fireEvent, render, screen } from '@testing-library/react';
import { BrowserRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import App from '../App';
import { setActiveGuildId } from '../api';
import { SANDBOX_GUILD_ID } from './constants';

afterEach(() => {
  setActiveGuildId(null);
  window.history.replaceState({}, '', '/');
  vi.unstubAllGlobals();
});

it('opens a sandbox directory member and renders their moderation activity', async () => {
  window.sessionStorage.clear();
  window.history.replaceState({}, '', '/g/' + SANDBOX_GUILD_ID + '/members');
  vi.stubGlobal('scrollTo', vi.fn());
  vi.stubGlobal('fetch', vi.fn(async url => {
    if (url === '/api/status') {
      return Response.json({ auth_required: true, oauth_configured: true, missing_config: [] });
    }
    if (url === '/api/auth/me') return Response.json({}, { status: 401 });
    throw new Error('Unexpected network request: ' + url);
  }));

  render(
    <BrowserRouter>
      <App />
    </BrowserRouter>
  );
  const member = await screen.findByText('Alex (they/them)', {}, { timeout: 10000 });
  expect(screen.getByText(/of 20 matching members/)).toBeInTheDocument();
  fireEvent.click(member);
  expect(await screen.findByText('Recent Activity History')).toBeInTheDocument();
  expect(screen.getByText('No logged moderation events yet.')).toBeInTheDocument();
}, 15000);
