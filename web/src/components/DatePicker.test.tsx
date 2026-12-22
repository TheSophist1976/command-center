import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { DatePicker } from './DatePicker';

describe('DatePicker', () => {
  it('refuses past dates by default', async () => {
    const onSave = vi.fn();
    render(<DatePicker id="d" value="2000-01-15" onSave={onSave} />);
    await userEvent.click(screen.getByTitle('Click to pick a date'));
    const day = screen.getByRole('button', { name: '10' });
    expect(day).toBeDisabled();
    await userEvent.click(day);
    expect(onSave).not.toHaveBeenCalled();
  });

  it('takes past dates when allowPast is set, and still clears', async () => {
    const onSave = vi.fn();
    render(<DatePicker id="d" value="2000-01-15" onSave={onSave} allowPast />);
    await userEvent.click(screen.getByTitle('Click to pick a date'));
    await userEvent.click(screen.getByRole('button', { name: '10' }));
    expect(onSave).toHaveBeenCalledWith('2000-01-10');
    await userEvent.click(screen.getByTitle('Click to pick a date'));
    await userEvent.click(screen.getByRole('button', { name: 'Clear' }));
    expect(onSave).toHaveBeenLastCalledWith('');
  });
});
