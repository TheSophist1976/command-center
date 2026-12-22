import { CalendarClock } from 'lucide-react';
import type { Task } from '../types';
import { isDeadlineOverdue } from '../dueWindow';

/** A task's deadline as a small chip, red once it has passed. Renders nothing without a deadline. */
export function DeadlineChip({ task, today }: { task: Task; today: Date }) {
  if (!task.deadline) return null;
  const overdue = isDeadlineOverdue(task, today);
  // Month-day reads fine within this year; any other year needs the year to be unambiguous.
  const label = task.deadline.startsWith(`${today.getFullYear()}-`) ? task.deadline.slice(5) : task.deadline;
  return (
    <span
      title={`Deadline ${task.deadline}`}
      data-overdue={overdue}
      style={{
        display: 'inline-flex', alignItems: 'center', gap: 4, flex: 'none', fontFamily: 'var(--font-mono)', fontSize: 11.5,
        color: overdue ? 'var(--danger)' : 'var(--fg-4)',
      }}
    >
      <CalendarClock size={12} />
      {label}
    </span>
  );
}
