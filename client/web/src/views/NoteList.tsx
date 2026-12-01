import { IconLink, IconMenu2, IconPaperclip, IconPinFilled, IconPlus, IconSearch } from "@tabler/icons-react";
import type { Peer } from "../core";
import type { ListFilter, WorkspaceState, WorkspaceViewModel } from "../viewmodels/WorkspaceViewModel";
import { plural, when } from "./format";
import { PeerChips } from "./peers";

const ICON = { size: 16, stroke: 1.75 } as const;

const FILTERS: [ListFilter, string][] = [
  ["all", "All"],
  ["todos", "To-dos"],
  ["files", "Files"],
  ["links", "Linked"],
];

/**
 * The notes in the chosen folder, tag or view, with what is in them at a
 * glance, and which of the account's other devices is editing which.
 */
export function NoteList({ workspace, state, peers = [] }: { workspace: WorkspaceViewModel; state: WorkspaceState; peers?: Peer[] }) {
  const notes = workspace.visibleNotes;
  const filtered = state.query.trim() !== "" || state.filter !== "all";

  return (
    <section className="note-list" aria-label={`Notes in ${workspace.scopeTitle}`}>
      <header>
        <button className="icon drawer-toggle" aria-label="Folders and tags" onClick={() => workspace.setDrawer(true)}>
          <IconMenu2 {...ICON} size={20} aria-hidden />
        </button>
        <h2>{workspace.scopeTitle}</h2>
        <button className="primary new" onClick={() => void workspace.createNote()}>
          <IconPlus {...ICON} aria-hidden /> New
        </button>
      </header>

      <label className="search">
        <IconSearch {...ICON} aria-hidden />
        <input type="search" placeholder="Search titles and text" aria-label="Search notes" value={state.query} onChange={(e) => workspace.setQuery(e.target.value)} />
      </label>

      <div className="chips" role="group" aria-label="Show only">
        {FILTERS.map(([filter, label]) => (
          <button key={filter} aria-pressed={state.filter === filter} onClick={() => workspace.setFilter(filter)}>
            {label}
          </button>
        ))}
      </div>

      {state.problem && !state.dialog && (
        <p className="problem" role="alert">
          {state.problem}{" "}
          <button className="link" onClick={() => workspace.dismissProblem()}>
            Dismiss
          </button>
        </p>
      )}

      <ul className="notes">
        {notes.map((note) => (
          <li key={note.note_id}>
            <button aria-current={note.note_id === state.selectedId} onClick={() => void workspace.select(note.note_id)}>
              <span className="title-row">
                <strong>{note.title || "Untitled"}</strong>
                <PeerChips peers={peers.filter((p) => p.note_id === note.note_id)} />
                {note.pinned && <IconPinFilled {...ICON} className="red" role="img" aria-label="Pinned" />}
              </span>
              {note.preview && <span className="preview">{note.preview}</span>}
              {note.todos > 0 && (
                <span className="progress">
                  <span className="bar" aria-hidden="true">
                    <span style={{ width: `${Math.round((100 * note.todos_done) / note.todos)}%` }} />
                  </span>
                  {note.todos_done} of {note.todos} done
                </span>
              )}
              <span className="meta">
                <time dateTime={new Date(note.updated_ms).toISOString()}>{when(note.updated_ms)}</time>
                {note.tags.slice(0, 3).map((tag) => (
                  <span key={tag} className="mini-tag">
                    #{tag}
                  </span>
                ))}
                <span className="spacer" />
                {note.attachments > 0 && (
                  <span className="icon-count" title={plural(note.attachments, "file")}>
                    <IconPaperclip {...ICON} size={14} role="img" aria-label={plural(note.attachments, "file")} />
                    {note.attachments}
                  </span>
                )}
                {note.links.length > 0 && (
                  <span className="icon-count" title={plural(note.links.length, "link")}>
                    <IconLink {...ICON} size={14} role="img" aria-label={plural(note.links.length, "link")} />
                    {note.links.length}
                  </span>
                )}
              </span>
            </button>
          </li>
        ))}
        {notes.length === 0 && <li className="muted empty">{filtered ? "No note matches." : state.notes.length === 0 ? "No notes yet. Write the first one." : "Nothing here yet."}</li>}
      </ul>

      <button className="fab" aria-label="New note" onClick={() => void workspace.createNote()}>
        <IconPlus size={26} stroke={2.25} aria-hidden />
      </button>
    </section>
  );
}
