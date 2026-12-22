import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import { DeadlineChip } from './DeadlineChip';
import { NextQueue } from './NextQueue';
import { MobileTaskRow } from './MobileTaskRow';
import { buildQueue } from '../queue';
import { makeTask } from '../test/factories';

const today = new Date('2026-12-17T00:00:00');

describe('DeadlineChip', () => {
  it('renders nothing without a deadline', () => {
    const { container } = render(<DeadlineChip task={makeTask({})} today={today} />);
    expect(container).toBeEmptyDOMElement();
  });
  it('flags a passed deadline on an open task, not on a done one', () => {
    const { rerender } = render(<DeadlineChip task={makeTask({ deadline: '2026-12-10' })} today={today} />);
    expect(screen.getByTitle('Deadline 2026-12-10')).toHaveAttribute('data-overdue', 'true');
    rerender(<DeadlineChip task={makeTask({ status: 'done', deadline: '2026-12-10' })} today={today} />);
    expect(screen.getByTitle('Deadline 2026-12-10')).toHaveAttribute('data-overdue', 'false');
  });
  it('shows month-day this year and the full date in any other year', () => {
    const { rerender } = render(<DeadlineChip task={makeTask({ deadline: '2026-12-30' })} today={today} />);
    expect(screen.getByTitle('Deadline 2026-12-30')).toHaveTextContent('12-30');
    expect(screen.getByTitle('Deadline 2026-12-30')).not.toHaveTextContent('2026');
    rerender(<DeadlineChip task={makeTask({ deadline: '2027-01-05' })} today={today} />);
    expect(screen.getByTitle('Deadline 2027-01-05')).toHaveTextContent('2027-01-05');
  });
});

describe('deadline in the Next queue and on phone rows', () => {
  it('shows the deadline chip on a Next queue row', () => {
    const tasks = [makeTask({ id: 1, title: 'Ship it', work_status: 'in-progress', deadline: '2026-12-10' })];
    render(
      <NextQueue
        queue={buildQueue(tasks)} selectedId={null} onSelect={vi.fn()} today={today}
        deferredIds={new Set<number>()} workingExpanded onToggleWorking={vi.fn()}
      />,
    );
    expect(screen.getByTitle('Deadline 2026-12-10')).toHaveAttribute('data-overdue', 'true');
  });
  it('shows the deadline chip on a mobile task row', () => {
    render(
      <MobileTaskRow
        task={makeTask({ deadline: '2026-12-30' })} today={today} showAgent swipeOpen={false}
        onSwipeOpenChange={vi.fn()} onSelect={vi.fn()} onToggleDone={vi.fn()} onQuickDue={vi.fn()}
      />,
    );
    expect(screen.getByTitle('Deadline 2026-12-30')).toHaveAttribute('data-overdue', 'false');
  });
});
