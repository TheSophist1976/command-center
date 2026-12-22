import { describe, expect, it } from 'vitest';
import { isDeadlineOverdue } from './dueWindow';
import { makeTask } from './test/factories';

const today = new Date('2026-12-17T00:00:00');

describe('isDeadlineOverdue', () => {
  it('is true for an open task whose deadline has passed', () => {
    expect(isDeadlineOverdue(makeTask({ deadline: '2026-12-16' }), today)).toBe(true);
  });
  it('is false when the deadline is today or later', () => {
    expect(isDeadlineOverdue(makeTask({ deadline: '2026-12-17' }), today)).toBe(false);
    expect(isDeadlineOverdue(makeTask({ deadline: '2027-01-01' }), today)).toBe(false);
  });
  it('is false for a done task or one without a deadline', () => {
    expect(isDeadlineOverdue(makeTask({ status: 'done', deadline: '2026-12-01' }), today)).toBe(false);
    expect(isDeadlineOverdue(makeTask({}), today)).toBe(false);
  });
  it('does not look at the target date', () => {
    expect(isDeadlineOverdue(makeTask({ due_date: '2020-01-01' }), today)).toBe(false);
  });
});
