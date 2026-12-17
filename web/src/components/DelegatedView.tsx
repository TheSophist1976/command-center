import { X } from 'lucide-react';
import type { Task } from '../types';
import { Button } from './Button';
import { QuadrantBadge } from './Badges';
import { groupByDelegate, isFollowUpOverdue } from '../delegated';
import { formatLocalDate } from '../taskFormat';
import { sectionLabelStyle } from '../styles';

interface DelegatedViewProps {
  tasks: Task[];
  today: Date;
  onSelect: (id: number) => void;
  onManagePeople: () => void;
  onClose: () => void;
}

/** Tasks handed to people, grouped by person, earliest follow-up first. */
export function DelegatedView({ tasks, today, onSelect, onManagePeople, onClose }: DelegatedViewProps) {
  const todayStr = formatLocalDate(today);
  const groups = groupByDelegate(tasks, todayStr);
  return (
    <div
      onClick={onClose}
      style={{ position: 'fixed', inset: 0, background: 'rgba(0,0,0,0.5)', display: 'flex', alignItems: 'center', justifyContent: 'center', zIndex: 100 }}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        style={{ background: 'var(--ink-2)', border: '1px solid var(--hairline)', borderRadius: 8, padding: 24, width: 640, maxWidth: '92vw', maxHeight: '85vh', overflow: 'auto', color: 'var(--fg-1)' }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 16 }}>
          <span style={{ flex: 1, fontFamily: 'var(--font-display)', fontWeight: 600, fontSize: 18 }}>Delegated</span>
          <Button size="sm" variant="secondary" onClick={onManagePeople}>Manage people</Button>
          <button onClick={onClose} aria-label="Close" style={{ background: 'transparent', border: 'none', cursor: 'pointer', display: 'flex', padding: 4 }}>
            <X size={18} color="var(--fg-4)" />
          </button>
        </div>
        {groups.length === 0 && <div style={{ color: 'var(--fg-4)', fontSize: 14 }}>Nothing delegated.</div>}
        {groups.map((g) => (
          <section key={g.person} role="region" aria-label={g.person} style={{ marginBottom: 18 }}>
            <div style={{ ...sectionLabelStyle, marginBottom: 6 }}>{g.person} · {g.tasks.length}</div>
            {g.tasks.map((t) => {
              const overdue = isFollowUpOverdue(t, todayStr);
              return (
                <div
                  key={t.id}
                  onClick={() => onSelect(t.id)}
                  style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '8px 4px', borderBottom: '1px solid var(--hairline-soft)', cursor: 'pointer' }}
                >
                  <span style={{ fontFamily: 'var(--font-mono)', fontSize: 12, color: 'var(--fg-5)', width: 30 }}>{t.id}</span>
                  <span style={{ flex: 1, minWidth: 0, fontSize: 14, whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>{t.title}</span>
                  {t.quadrant && <QuadrantBadge quadrant={t.quadrant} />}
                  <span
                    data-overdue={overdue}
                    style={{ fontFamily: 'var(--font-mono)', fontSize: 12.5, color: overdue ? 'var(--danger)' : 'var(--fg-3)', fontWeight: overdue ? 700 : 400 }}
                  >
                    {t.follow_up ? `Follow up ${t.follow_up}` : 'Follow up —'}
                  </span>
                </div>
              );
            })}
          </section>
        ))}
      </div>
    </div>
  );
}
