import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import { TaskRow } from './TaskRow';
import { makeTask } from '../test/factories';

const today = new Date('2026-12-17T00:00:00');
const row = (overrides = {}) =>
  render(<TaskRow task={makeTask(overrides)} today={today} selected={false} onSelect={vi.fn()} onToggleDone={vi.fn()} />);

describe('TaskRow deadline', () => {
  it('shows nothing when there is no deadline', () => {
    row();
    expect(screen.queryByTitle(/^Deadline /)).not.toBeInTheDocument();
  });
  it('shows the deadline and marks it overdue once it has passed', () => {
    row({ deadline: '2026-12-10' });
    expect(screen.getByTitle('Deadline 2026-12-10')).toHaveAttribute('data-overdue', 'true');
  });
  it('does not mark a future deadline overdue', () => {
    row({ deadline: '2026-12-30' });
    expect(screen.getByTitle('Deadline 2026-12-30')).toHaveAttribute('data-overdue', 'false');
  });
});
