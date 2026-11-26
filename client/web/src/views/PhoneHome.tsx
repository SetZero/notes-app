import { IconCalendar, IconFileText, IconFolder, IconLink, IconPaperclip, IconPin, IconPinFilled, IconPlus, IconSearch, IconSquareCheck, IconTopologyStar3, IconTypography } from "@tabler/icons-react";
import type { SyncState } from "../viewmodels/SyncController";
import type { WorkspaceState, WorkspaceViewModel } from "../viewmodels/WorkspaceViewModel";
import { AppMenu } from "./AppMenu";
import { syncLabel, when } from "./format";

const ICON = { size: 20, stroke: 1.75, "aria-hidden": true } as const;
const SMALL = { size: 15, stroke: 1.75, "aria-hidden": true } as const;

/** How many folder tiles fit across; the rest are in the drawer. */
const FOLDER_TILES = 3;

/**
 * The phone's home screen (the mockup's MobileHome): search, quick capture,
 * folders, the notes as cards, and the bottom bar. Only shown on narrow
 * screens; wider ones have the sidebar and the list instead.
 */
export function PhoneHome({ workspace, state, sync }: { workspace: WorkspaceViewModel; state: WorkspaceState; sync: SyncState }) {
  const scope = state.scope;
  const topFolders = workspace.folders.filter((f) => f.depth === 0);
  const notes = workspace.visibleNotes;
  const searching = state.query.trim() !== "";
  const heading = searching ? "Found" : scope.kind === "all" ? "Pinned and recent" : workspace.scopeTitle;
  const all = () => workspace.showScope({ kind: "all" });

  return (
    <section className="phone-home" aria-label="Notes">
      <header className="phone-banner">
        <h1 className="brand">
          Notes{" "}
          <span className="seal" aria-hidden="true">
            記
          </span>
        </h1>
        <span className={`pill ${sync.phase}`} title={sync.problem ?? undefined}>
          {syncLabel(sync)}
        </span>
        <AppMenu workspace={workspace} />
      </header>

      <div className="phone-scroll">
        <label className="phone-search">
          <IconSearch {...ICON} />
          <input type="search" placeholder="Search notes, tags, text" aria-label="Search notes" value={state.query} onChange={(e) => workspace.setQuery(e.target.value)} />
        </label>

        {state.problem && !state.dialog && (
          <p className="problem" role="alert">
            {state.problem}{" "}
            <button className="link" onClick={() => workspace.dismissProblem()}>
              Dismiss
            </button>
          </p>
        )}

        <h2 className="label">Capture</h2>
        <div className="capture">
          <button className="ink" onClick={() => void workspace.createNote()}>
            <IconTypography {...ICON} />
            Text
          </button>
          <button onClick={() => void workspace.createTodoNote()}>
            <IconSquareCheck {...ICON} />
            To-do
          </button>
          <button onClick={() => workspace.palette.show()}>
            <IconSearch {...ICON} />
            Search
          </button>
          <button aria-pressed={scope.kind === "pinned"} onClick={() => (scope.kind === "pinned" ? all() : workspace.showScope({ kind: "pinned" }))}>
            <IconPin {...ICON} />
            Pinned
          </button>
        </div>

        {topFolders.length > 0 && (
          <>
            <div className="label-row">
              <h2 className="label">Folders</h2>
              <button className="link" onClick={() => workspace.setDrawer(true)}>
                {topFolders.length > FOLDER_TILES || workspace.tags.length > 0 ? `All ${workspace.folders.length} and tags` : "More"}
              </button>
            </div>
            <div className="folder-tiles">
              {topFolders.slice(0, FOLDER_TILES).map((folder) => {
                const current = scope.kind === "folder" && scope.path === folder.path;
                return (
                  <button
                    key={folder.path}
                    aria-pressed={current}
                    onClick={() => (current ? all() : workspace.showScope({ kind: "folder", path: folder.path }))}
                  >
                    <IconFolder {...ICON} />
                    <strong>{folder.name}</strong>
                    <span>
                      {folder.count} {folder.count === 1 ? "note" : "notes"}
                    </span>
                  </button>
                );
              })}
            </div>
          </>
        )}

        <div className="label-row">
          <h2 className="label">{heading}</h2>
          {(scope.kind !== "all" || searching) && (
            <button
              className="link"
              onClick={() => {
                workspace.setQuery("");
                all();
              }}
            >
              Show all
            </button>
          )}
        </div>
        <div className="cards">
          {notes.map((note) => {
            const todos = note.todos > 0 ? workspace.todoPreview(note.note_id) : [];
            return (
              <button key={note.note_id} className="card-note" onClick={() => void workspace.select(note.note_id)}>
                <span className="card-title">
                  <strong>{note.title || "Untitled"}</strong>
                  {note.pinned && <IconPinFilled {...SMALL} className="red" />}
                </span>
                {todos.length > 0 ? (
                  <span className="card-todos">
                    {todos.map((todo, index) => (
                      <span key={index} className={todo.done ? "done" : ""}>
                        <span className="box" aria-hidden="true" />
                        {todo.text}
                      </span>
                    ))}
                  </span>
                ) : (
                  note.preview && <span className="card-preview">{note.preview}</span>
                )}
                <span className="card-meta">
                  {note.todos > 0 ? `${note.todos_done} of ${note.todos} · ` : ""}
                  {when(note.updated_ms)}
                  {note.tags[0] && <span className="mini-tag">#{note.tags[0]}</span>}
                  <span className="spacer" />
                  {note.attachments > 0 && <IconPaperclip {...SMALL} />}
                  {note.links.length > 0 && <IconLink {...SMALL} />}
                </span>
              </button>
            );
          })}
          {notes.length === 0 && <p className="muted empty">{searching ? "No note matches." : state.notes.length === 0 ? "No notes yet. Write the first one." : "Nothing here yet."}</p>}
        </div>
      </div>

      <nav className="bottom-nav" aria-label="Main">
        <button
          aria-current={state.view === "note" && scope.kind === "all" && !searching}
          onClick={() => {
            workspace.setQuery("");
            all();
          }}
        >
          <IconFileText {...ICON} />
          Notes
        </button>
        <button onClick={() => void workspace.openToday()}>
          <IconCalendar {...ICON} />
          Today
        </button>
        <button className="add" aria-label="New note" onClick={() => void workspace.createNote()}>
          <IconPlus size={26} stroke={2.25} aria-hidden />
        </button>
        <button onClick={() => workspace.palette.show()}>
          <IconSearch {...ICON} />
          Search
        </button>
        <button onClick={() => workspace.showView("graph")}>
          <IconTopologyStar3 {...ICON} />
          Graph
        </button>
      </nav>
    </section>
  );
}
