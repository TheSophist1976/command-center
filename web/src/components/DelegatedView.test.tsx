import { describe, expect, it, vi } from 'vitest';
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { DelegatedView } from './DelegatedView';
import { makeTask } from '../test/factories';

const today = new Date('2026-12-17T00:00:00');

describe('DelegatedView', () => {
  it('groups tasks under each person and highlights an overdue follow-up', () => {
    render(
      <DelegatedView
        today={today}
        tasks={[
          makeTask({ id: 1, title: 'Draft mockups', delegate: 'Dana', follow_up: '2026-12-10' }),
          makeTask({ id: 2, title: 'Book venue', delegate: 'Sam', follow_up: '2026-12-30' }),
          makeTask({ id: 3, title: 'Mine' }),
        ]}
        onSelect={vi.fn()} onManagePeople={vi.fn()} onClose={vi.fn()}
      />,
    );
    const dana = within(screen.getByRole('region', { name: 'Dana' }));
    expect(dana.getByText('Draft mockups')).toBeInTheDocument();
    expect(dana.getByText(/follow up/i)).toHaveAttribute('data-overdue', 'true');
    const sam = within(screen.getByRole('region', { name: 'Sam' }));
    expect(sam.getByText(/follow up/i)).toHaveAttribute('data-overdue', 'false');
    expect(screen.queryByText('Mine')).not.toBeInTheDocument();
  });

  it('says so when nothing is delegated and opens a task on click', async () => {
    const onSelect = vi.fn();
    const { rerender } = render(<DelegatedView today={today} tasks={[]} onSelect={onSelect} onManagePeople={vi.fn()} onClose={vi.fn()} />);
    expect(screen.getByText('Nothing delegated.')).toBeInTheDocument();
    rerender(<DelegatedView today={today} tasks={[makeTask({ id: 7, title: 'Hand off', delegate: 'Dana' })]} onSelect={onSelect} onManagePeople={vi.fn()} onClose={vi.fn()} />);
    await userEvent.click(screen.getByText('Hand off'));
    expect(onSelect).toHaveBeenCalledWith(7);
  });
});
