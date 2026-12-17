import { describe, expect, it } from 'vitest';
import { projectMoveChanges } from './projects';
import { makeTask } from './test/factories';

describe('projectMoveChanges', () => {
  it('hands an unassigned task to the project’s default agent', () => {
    expect(projectMoveChanges(makeTask({ agent: undefined }), 'Lab', 'Bot')).toEqual({ project: 'Lab', agent: 'Bot' });
  });

  it('keeps an agent that is already set', () => {
    expect(projectMoveChanges(makeTask({ agent: 'Vault' }), 'Lab', 'Bot')).toEqual({ project: 'Lab' });
  });

  it('never takes a delegated task back from the person', () => {
    expect(projectMoveChanges(makeTask({ agent: undefined, delegate: 'Dana' }), 'Lab', 'Bot')).toEqual({ project: 'Lab' });
  });

  it('only moves the project when the project has no default agent', () => {
    expect(projectMoveChanges(makeTask({ agent: undefined }), 'Lab', undefined)).toEqual({ project: 'Lab' });
  });
});
