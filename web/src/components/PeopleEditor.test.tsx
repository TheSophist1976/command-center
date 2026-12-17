import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { PeopleEditor } from './PeopleEditor';

function setup(over = {}) {
  const props = {
    people: [{ name: 'Dana', description: 'Designer' }],
    onCreate: vi.fn().mockResolvedValue(undefined),
    onUpdate: vi.fn().mockResolvedValue(undefined),
    onDelete: vi.fn().mockResolvedValue(undefined),
    onClose: vi.fn(),
    ...over,
  };
  render(<PeopleEditor {...props} />);
  return props;
}

describe('PeopleEditor', () => {
  it('adds a person with a description', async () => {
    const p = setup();
    await userEvent.type(screen.getByLabelText('New person name'), 'Sam');
    await userEvent.type(screen.getByLabelText('New person description'), 'Handles travel');
    await userEvent.click(screen.getByRole('button', { name: 'Add person' }));
    expect(p.onCreate).toHaveBeenCalledWith({ name: 'Sam', description: 'Handles travel' });
  });

  it('saves an edited description', async () => {
    const p = setup();
    const box = screen.getByLabelText('Description for Dana');
    await userEvent.clear(box);
    await userEvent.type(box, 'Design and copy');
    await userEvent.click(screen.getByRole('button', { name: 'Save Dana' }));
    expect(p.onUpdate).toHaveBeenCalledWith('Dana', { description: 'Design and copy' });
  });

  it('shows the server message when a delete is refused', async () => {
    setup({ onDelete: vi.fn().mockRejectedValue(new Error('Dana has 2 open delegated task(s)')) });
    await userEvent.click(screen.getByRole('button', { name: 'Remove Dana' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('Dana has 2 open delegated task(s)');
  });
});
