import type { Task } from './types';

export interface DelegateGroup {
  person: string;
  tasks: Task[];
}

/** Open delegated tasks by person (A–Z); in each group the earliest follow-up first, undated last. */
export function groupByDelegate(tasks: Task[], _today: string): DelegateGroup[] {
  const byPerson = new Map<string, Task[]>();
  for (const t of tasks) {
    if (t.status !== 'open' || !t.delegate) continue;
    byPerson.set(t.delegate, [...(byPerson.get(t.delegate) ?? []), t]);
  }
  return [...byPerson.entries()]
    .sort(([a], [b]) => a.localeCompare(b, undefined, { sensitivity: 'base' }))
    .map(([person, list]) => ({
      person,
      tasks: list.sort((a, b) => {
        if (a.follow_up === b.follow_up) return a.id - b.id;
        if (!a.follow_up) return 1;
        if (!b.follow_up) return -1;
        return a.follow_up < b.follow_up ? -1 : 1;
      }),
    }));
}

/** `today` is `YYYY-MM-DD`. A follow-up that falls today is not yet overdue. */
export function isFollowUpOverdue(t: Task, today: string): boolean {
  return t.status === 'open' && !!t.delegate && !!t.follow_up && t.follow_up < today;
}
