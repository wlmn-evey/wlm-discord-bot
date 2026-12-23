import React, { useState } from 'react';
import { MemoryRouter, useLocation } from 'react-router-dom';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { useLinkedFilter } from './useLinkedFilter';

function Filter() {
  const [show, setShow] = useLinkedFilter('show', ['mine', 'urgent'], 'all');
  return (
    <>
      <p>Showing {show}</p>
      <button type="button" onClick={() => setShow('urgent')}>Urgent</button>
      <button type="button" onClick={() => setShow('all')}>All</button>
      <button type="button" onClick={() => setShow('mine', { tab: null, page: '2' })}>Mine, page 2</button>
    </>
  );
}

function Page() {
  const [open, setOpen] = useState(true);
  return (
    <>
      <output>{useLocation().search}</output>
      <button type="button" onClick={() => setOpen(!open)}>{open ? 'Leave' : 'Return'}</button>
      {open && <Filter />}
    </>
  );
}

function openAt(address) {
  render(<MemoryRouter initialEntries={[address]}><Page /></MemoryRouter>);
  return userEvent.setup();
}

describe('useLinkedFilter', () => {
  it.each([
    ['/list?show=mine', 'mine'],
    ['/list?show=nonsense', 'all'],
    ['/list', 'all'],
  ])('starts with what the link asks for, if there is such a filter: %s', (address, shown) => {
    openAt(address);
    expect(screen.getByText(`Showing ${shown}`)).toBeInTheDocument();
  });

  it('keeps the choice in the address, next to what else is there', async () => {
    const user = openAt('/list?tab=open');
    const address = screen.getByRole('status');
    await user.click(screen.getByRole('button', { name: 'Urgent' }));
    expect(screen.getByText('Showing urgent')).toBeInTheDocument();
    expect(address).toHaveTextContent('?tab=open&show=urgent');
    await user.click(screen.getByRole('button', { name: 'All' }));
    expect(address).toHaveTextContent(/^\?tab=open$/);
    await user.click(screen.getByRole('button', { name: 'Mine, page 2' }));
    expect(address).toHaveTextContent('?page=2&show=mine');
  });

  it('still has the choice when someone comes back', async () => {
    const user = openAt('/list?show=mine');
    await user.click(screen.getByRole('button', { name: 'Urgent' }));
    await user.click(screen.getByRole('button', { name: 'Leave' }));
    expect(screen.queryByText(/Showing/)).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Return' }));
    expect(screen.getByText('Showing urgent')).toBeInTheDocument();
  });
});
