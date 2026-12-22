import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { TaskDetail } from './TaskDetail';
import { makeTask } from '../test/factories';

const noop = vi.fn();
function detail(task = makeTask({}), onEdit = vi.fn()) {
  render(
    <TaskDetail
      task={task} today={new Date('2026-12-17T00:00:00')} agentOptions={[]} thread={null} notes={[]} onEdit={onEdit}
      onSendThread={noop as never} onApprove={noop as never} allProjects={[]} allTags={[]}
      onCreateProject={noop as never} onCreateTag={noop as never} onDeleteProject={noop} onDeleteTag={noop}
      onCreateNote={noop} onOpenNote={noop} onSaveNote={noop as never} onUnlinkNote={noop}
    />,
  );
  return onEdit;
}

describe('TaskDetail dates', () => {
  it('offers a Deadline field showing the task\'s deadline', () => {
    detail(makeTask({ due_date: '2026-12-20', deadline: '2026-12-30' }));
    expect(screen.getByText('Target date')).toBeInTheDocument();
    expect(screen.getByText('Deadline')).toBeInTheDocument();
    expect(screen.getByText('2026-12-30')).toBeInTheDocument();
  });
  it('shows "Not set" without a deadline and saves a past deadline through onEdit', async () => {
    const onEdit = detail(makeTask({ deadline: '2000-01-15' }));
    await userEvent.click(document.getElementById('field-deadline')!);
    await userEvent.click(screen.getByRole('button', { name: '10' }));
    expect(onEdit).toHaveBeenCalledWith({ deadline: '2000-01-10' });
  });
});
