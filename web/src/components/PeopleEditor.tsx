import { useState } from 'react';
import { X } from 'lucide-react';
import type { Person } from '../types';
import { Button } from './Button';
import { sectionLabelStyle } from '../styles';

interface PeopleEditorProps {
  people: Person[];
  onCreate: (person: Person) => Promise<void>;
  onUpdate: (name: string, patch: { name?: string; description?: string }) => Promise<void>;
  /** Rejects with the server's message while open tasks are still delegated to the person. */
  onDelete: (name: string) => Promise<void>;
  onClose: () => void;
}

const input = {
  width: '100%', boxSizing: 'border-box', background: 'var(--ink)', border: '1px solid var(--hairline)',
  borderRadius: 4, color: 'var(--fg-1)', fontSize: 13, padding: '4px 6px',
} as const;

function PersonRow({ person, onUpdate, onDelete, fail }: {
  person: Person;
  onUpdate: PeopleEditorProps['onUpdate'];
  onDelete: PeopleEditorProps['onDelete'];
  fail: (e: unknown) => void;
}) {
  const [name, setName] = useState(person.name);
  const [description, setDescription] = useState(person.description ?? '');
  const changed = name.trim() !== person.name || description !== (person.description ?? '');

  async function save() {
    const patch: { name?: string; description?: string } = {};
    if (name.trim() !== person.name) patch.name = name.trim();
    if (description !== (person.description ?? '')) patch.description = description;
    try { await onUpdate(person.name, patch); } catch (e) { fail(e); }
  }

  return (
    <div style={{ padding: '10px 0', borderBottom: '1px solid var(--hairline-soft)' }}>
      <input aria-label={`Name of ${person.name}`} value={name} onChange={(e) => setName(e.target.value)} style={{ ...input, fontWeight: 600 }} />
      <textarea
        aria-label={`Description for ${person.name}`} rows={2} value={description} onChange={(e) => setDescription(e.target.value)}
        placeholder="Who they are and what can be delegated to them" style={{ ...input, marginTop: 6, resize: 'vertical' }}
      />
      <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end', marginTop: 6 }}>
        <Button size="sm" variant="secondary" onClick={async () => { try { await onDelete(person.name); } catch (e) { fail(e); } }}>
          <span aria-label={`Remove ${person.name}`}>Remove</span>
        </Button>
        <Button size="sm" disabled={!changed} onClick={save}><span aria-label={`Save ${person.name}`}>Save</span></Button>
      </div>
    </div>
  );
}

/** The list of people tasks can be delegated to. The descriptions are read by agents. */
export function PeopleEditor({ people, onCreate, onUpdate, onDelete, onClose }: PeopleEditorProps) {
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [error, setError] = useState<string | null>(null);
  const fail = (e: unknown) => setError(e instanceof Error ? e.message : String(e));

  async function add() {
    if (!name.trim()) return;
    setError(null);
    try {
      await onCreate({ name: name.trim(), description: description.trim() });
      setName('');
      setDescription('');
    } catch (e) { fail(e); }
  }

  return (
    <div
      onClick={onClose}
      style={{ position: 'fixed', inset: 0, background: 'rgba(0,0,0,0.5)', display: 'flex', alignItems: 'center', justifyContent: 'center', zIndex: 110 }}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        style={{ background: 'var(--ink-2)', border: '1px solid var(--hairline)', borderRadius: 8, padding: 24, width: 480, maxWidth: '92vw', maxHeight: '85vh', overflow: 'auto', color: 'var(--fg-1)' }}
      >
        <div style={{ display: 'flex', alignItems: 'center', marginBottom: 12 }}>
          <span style={{ flex: 1, fontFamily: 'var(--font-display)', fontWeight: 600, fontSize: 18 }}>People</span>
          <button onClick={onClose} aria-label="Close" style={{ background: 'transparent', border: 'none', cursor: 'pointer', display: 'flex', padding: 4 }}>
            <X size={18} color="var(--fg-4)" />
          </button>
        </div>
        {error && <div role="alert" style={{ marginBottom: 8, fontSize: 12, color: 'var(--danger)' }}>{error}</div>}
        {people.length === 0 && <div style={{ color: 'var(--fg-4)', fontSize: 13 }}>No people yet.</div>}
        {people.map((p) => <PersonRow key={p.name} person={p} onUpdate={onUpdate} onDelete={onDelete} fail={fail} />)}
        <div style={{ marginTop: 16 }}>
          <div style={{ ...sectionLabelStyle, marginBottom: 6 }}>Add a person</div>
          <input aria-label="New person name" placeholder="Name" value={name} onChange={(e) => setName(e.target.value)} style={input} />
          <textarea
            aria-label="New person description" rows={2} placeholder="Who they are and what can be delegated to them"
            value={description} onChange={(e) => setDescription(e.target.value)} style={{ ...input, marginTop: 6, resize: 'vertical' }}
          />
          <div style={{ display: 'flex', justifyContent: 'flex-end', marginTop: 6 }}>
            <Button size="sm" onClick={add} disabled={!name.trim()}><span aria-label="Add person">Add</span></Button>
          </div>
        </div>
      </div>
    </div>
  );
}
