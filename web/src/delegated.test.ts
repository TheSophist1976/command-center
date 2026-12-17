import { describe, expect, it } from 'vitest';
import { groupByDelegate, isFollowUpOverdue } from './delegated';
import { makeTask } from './test/factories';

describe('groupByDelegate', () => {
  it('lists open delegated tasks by person, earliest follow-up first and undated last', () => {
    const groups = groupByDelegate([
      makeTask({ id: 1, delegate: 'Sam', follow_up: '2026-12-20' }),
      makeTask({ id: 2, delegate: 'Dana' }),
      makeTask({ id: 3, delegate: 'Dana', follow_up: '2026-12-18' }),
      makeTask({ id: 4, delegate: 'Dana', follow_up: '2026-12-10' }),
      makeTask({ id: 5, delegate: 'Sam', status: 'done' }),
      makeTask({ id: 6 }),
    ], '2026-12-17');
    expect(groups.map((g) => g.person)).toEqual(['Dana', 'Sam']);
    expect(groups[0].tasks.map((t) => t.id)).toEqual([4, 3, 2]);
    expect(groups[1].tasks.map((t) => t.id)).toEqual([1]);
  });

  it('is empty when nothing is delegated', () => {
    expect(groupByDelegate([makeTask({ id: 1 })], '2026-12-17')).toEqual([]);
  });
});

describe('isFollowUpOverdue', () => {
  it('is true only for a follow-up before today', () => {
    expect(isFollowUpOverdue(makeTask({ delegate: 'Dana', follow_up: '2026-12-16' }), '2026-12-17')).toBe(true);
    expect(isFollowUpOverdue(makeTask({ delegate: 'Dana', follow_up: '2026-12-17' }), '2026-12-17')).toBe(false);
    expect(isFollowUpOverdue(makeTask({ delegate: 'Dana' }), '2026-12-17')).toBe(false);
    expect(isFollowUpOverdue(makeTask({ delegate: 'Dana', follow_up: '2026-12-01', status: 'done' }), '2026-12-17')).toBe(false);
  });
});
