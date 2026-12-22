import { ChevronDown, ChevronRight, Eye, HelpCircle, Inbox, ListChecks, RefreshCw, type LucideIcon } from 'lucide-react';
import type { Project, Task } from '../types';
import { ProjectDot } from './ProjectDot';
import { SECTION_LABEL, bandOf, reasonFor, type Band, type QueueSection, type Section } from '../queue';
import { dueColor, dueLabel } from '../taskFormat';
import { PriorityBadge } from './Badges';
import { SwipeableRow } from './SwipeableRow';
import { DeadlineChip } from './DeadlineChip';

const SECTION_ICON: Record<Section, LucideIcon> = { needs: ListChecks, working: RefreshCw };
const BAND_ICON: Record<Band, LucideIcon> = { review: Eye, input: HelpCircle, triage: Inbox, working: RefreshCw };
const BAND_COLOR: Record<Band, string> = {
  review: 'var(--cyan)', input: 'var(--citrine)', triage: 'var(--fg-3)', working: 'var(--teal)',
};

interface NextQueueProps {
  queue: QueueSection[];
  selectedId: number | null;
  onSelect: (task: Task) => void;
  today: Date;
  deferredIds: ReadonlySet<number>;
  workingExpanded: boolean;
  onToggleWorking: () => void;
  /** Phone layout: taller rows, two-line titles. */
  mobile?: boolean;
  /** Project metadata by lowercase name, for the color dot on a row's project chip. */
  projectMeta?: Map<string, Project>;
  /** Focus is on: the empty state explains what is hidden and offers a way out. */
  focus?: { hidden: number; onExit: () => void };
  /** Phone swipe gestures: right to mark done, left to set a due date. Only one row is open at a time. */
  swipe?: {
    openId: number | null;
    onOpenChange: (id: number | null) => void;
    onToggleDone: (task: Task) => void;
    onQuickDue: (task: Task, days: number) => void;
  };
}

/** The Next view's list: bands of tasks, each row a title, why it is here, and a few chips. */
export function NextQueue({ queue, selectedId, onSelect, today, deferredIds, workingExpanded, onToggleWorking, mobile, projectMeta, swipe, focus }: NextQueueProps) {
  const visible = queue.filter((b) => b.tasks.length > 0);
  const needsYou = queue.some((s) => s.section === 'needs' && s.tasks.length > 0);

  return (
    <div>
      {!needsYou && (
        <div style={{ padding: mobile ? '40px 24px 24px' : '32px 20px 20px', textAlign: 'center' }}>
          <div style={{ fontFamily: 'var(--font-display)', fontWeight: 600, fontSize: 18 }}>
            {focus ? 'Nothing to work on right now.' : 'Nothing needs you.'}
          </div>
          <div style={{ marginTop: 6, fontSize: 14, color: 'var(--fg-4)' }}>
            {focus
              ? focus.hidden > 0
                ? `${focus.hidden} ${focus.hidden === 1 ? 'task is' : 'tasks are'} hidden: deferred, due later, or with an agent.`
                : 'No open tasks are waiting on you.'
              : 'No open tasks are unassigned, assigned to you, awaiting review, or blocked on your input.'}
          </div>
          {focus && focus.hidden > 0 && (
            <button
              type="button"
              onClick={focus.onExit}
              style={{
                marginTop: 14, height: mobile ? 44 : 34, padding: '0 16px', borderRadius: 5, cursor: 'pointer',
                border: '1px solid var(--hairline)', background: 'transparent', color: 'var(--fg-1)', fontSize: 13.5, fontWeight: 600,
              }}
            >
              Show everything
            </button>
          )}
        </div>
      )}
      {visible.map(({ section, tasks }) => {
        const Icon = SECTION_ICON[section];
        const collapsible = section === 'working';
        const expanded = !collapsible || workingExpanded;
        const header = (
          <>
            <Icon size={13} color={section === 'working' ? BAND_COLOR.working : 'var(--fg-3)'} aria-hidden />
            <span>{SECTION_LABEL[section]}</span>
            <span style={{ fontFamily: 'var(--font-mono)', color: 'var(--accent)' }}>{tasks.length}</span>
            {collapsible && (
              <span style={{ marginLeft: 'auto', display: 'flex' }}>
                {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
              </span>
            )}
          </>
        );
        const headerStyle = {
          position: 'sticky' as const, top: 0, zIndex: 2, display: 'flex', alignItems: 'center', gap: 8, width: '100%',
          minHeight: mobile ? 40 : 34, padding: '0 16px', background: 'var(--ink-2)', border: 'none',
          borderBottom: '1px solid var(--hairline-soft)', textAlign: 'left' as const,
          fontFamily: 'var(--font-display)', fontSize: 11, fontWeight: 700, letterSpacing: '0.06em', textTransform: 'uppercase' as const,
          color: 'var(--fg-5)',
        };
        return (
          <section key={section} aria-label={SECTION_LABEL[section]}>
            {collapsible ? (
              <button type="button" onClick={onToggleWorking} aria-expanded={expanded} style={{ ...headerStyle, cursor: 'pointer' }}>
                {header}
              </button>
            ) : (
              <div style={headerStyle}>{header}</div>
            )}
            {expanded && tasks.map((t) => (
              <QueueRow
                key={t.id}
                task={t}
                band={bandOf(t) ?? 'triage'}
                today={today}
                selected={t.id === selectedId}
                deferred={deferredIds.has(t.id)}
                mobile={mobile}
                projectColor={t.project ? projectMeta?.get(t.project.toLowerCase())?.color : undefined}
                swipe={swipe}
                onSelect={() => onSelect(t)}
              />
            ))}
          </section>
        );
      })}
    </div>
  );
}

function QueueRow({ task: t, band, today, selected, deferred, mobile, projectColor, swipe, onSelect }: {
  task: Task; band: Band; today: Date; selected: boolean; deferred: boolean; mobile?: boolean; projectColor?: string | null;
  swipe?: NextQueueProps['swipe']; onSelect: () => void;
}) {
  const Icon = BAND_ICON[band];
  const chip = { fontSize: mobile ? 12 : 11.5, padding: '1px 8px', borderRadius: 999, background: 'var(--ink-3)', color: 'var(--fg-3)' };
  const urgent = t.priority === 'critical' || t.priority === 'high';
  const body = (
    <>
    <Icon size={mobile ? 16 : 15} color={BAND_COLOR[band]} style={{ flex: 'none', marginTop: 3 }} aria-hidden />
    <span style={{ flex: 1, minWidth: 0, display: 'flex', flexDirection: 'column', gap: 3 }}>
      <span
        style={{
          fontSize: mobile ? 15 : 14, fontWeight: band === 'working' ? 500 : 600, color: 'var(--fg-1)', lineHeight: 1.35,
          ...(mobile
            ? { display: '-webkit-box', WebkitLineClamp: 2, WebkitBoxOrient: 'vertical', overflow: 'hidden' }
            : { whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }),
        }}
      >
        {t.title}
      </span>
      <span style={{ fontSize: mobile ? 13 : 12.5, color: 'var(--fg-4)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>
        {reasonFor(t, band)}
      </span>
      <span style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 6, marginTop: 3 }}>
        {t.agent && t.agent.toLowerCase() !== 'human' && (
          <span style={{ ...chip, fontFamily: 'var(--font-mono)', color: 'var(--accent)' }}>{t.agent}</span>
        )}
        {t.due_date && <span style={{ ...chip, color: dueColor(t, today) }}>{dueLabel(t, today)}</span>}
        <DeadlineChip task={t} today={today} />
        {/* Triage rows already say "no target date" in their reason line. */}
        {!t.due_date && band !== 'triage' && <span style={{ ...chip, color: 'var(--citrine)' }}>No target date</span>}
        {t.recurrence && <span title="Recurrence" style={chip}>↻ {t.recurrence}</span>}
        {t.project && (
          <span style={{ ...chip, display: 'inline-flex', alignItems: 'center', gap: 5 }}>
            <ProjectDot color={projectColor} size={7} />{t.project}
          </span>
        )}
        {urgent && <PriorityBadge priority={t.priority} size={10.5} />}
        {deferred && <span style={{ ...chip, fontStyle: 'italic' }}>deferred</span>}
      </span>
    </span>
    <span style={{ flex: 'none', fontFamily: 'var(--font-mono)', fontSize: 11.5, color: 'var(--fg-5)', marginTop: 2 }}>#{t.id}</span>
    </>
  );
  const dim = deferred || band === 'working' ? 0.7 : 1;

  if (mobile && swipe) {
    return (
      <SwipeableRow
        taskId={t.id}
        today={today}
        done={t.status === 'done'}
        swipeOpen={swipe.openId === t.id}
        onSwipeOpenChange={(open) => swipe.onOpenChange(open ? t.id : null)}
        onSelect={onSelect}
        onToggleDone={() => swipe.onToggleDone(t)}
        onQuickDue={(days) => swipe.onQuickDue(t, days)}
        asButton
        selected={selected}
        contentStyle={{ gap: 12, minHeight: 68, padding: '14px 16px', opacity: dim, color: 'var(--fg-1)' }}
      >
        {body}
      </SwipeableRow>
    );
  }

  return (
    <button
      type="button"
      data-task-row={t.id}
      aria-current={selected ? 'true' : undefined}
      onClick={onSelect}
      // Selecting with the mouse must not move keyboard focus onto the row: Enter and Space then still act
      // on the selected task, as they did when rows were plain divs. Tab still reaches the row.
      onMouseDown={(e) => e.preventDefault()}
      style={{
        display: 'flex', alignItems: 'flex-start', gap: 12, width: '100%', textAlign: 'left', color: 'inherit', font: 'inherit',
        minHeight: mobile ? 68 : 0, padding: mobile ? '14px 16px' : '10px 16px', cursor: 'pointer', border: 'none',
        borderBottom: '1px solid var(--hairline-soft)', borderLeft: `3px solid ${selected ? 'var(--accent)' : 'transparent'}`,
        background: selected ? 'var(--accent-soft)' : 'transparent',
        opacity: dim,
      }}
    >
      {body}
    </button>
  );
}
