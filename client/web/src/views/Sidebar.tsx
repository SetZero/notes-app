import {
  IconChevronDown,
  IconChevronRight,
  IconFileText,
  IconLock,
  IconMoon,
  IconPinFilled,
  IconSearch,
  IconSun,
  IconTopologyStar3,
} from "@tabler/icons-react";
import type { SyncState } from "../viewmodels/SyncController";
import type { ThemeState } from "../viewmodels/ThemeViewModel";
import { theme } from "../viewmodels/ThemeViewModel";
import type { WorkspaceState, WorkspaceViewModel } from "../viewmodels/WorkspaceViewModel";
import { AppMenu } from "./AppMenu";
import { syncLabel } from "./format";

const ICON = { size: 17, stroke: 1.75, "aria-hidden": true } as const;

/** Brand, search, views, pinned notes, folders and tags. */
export function Sidebar({
  workspace,
  state,
  sync,
  look,
}: {
  workspace: WorkspaceViewModel;
  state: WorkspaceState;
  sync: SyncState;
  look: ThemeState;
}) {
  const scope = state.scope;
  const tags = workspace.tags;
  const pinned = workspace.pinnedNotes;
  const folders = workspace.shownFolders;


  return (
    <aside className={`sidebar${state.drawer ? " open" : ""}`} aria-label="Navigation">
      <header>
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

      <div className="jump">
        <button onClick={() => workspace.palette.show()}>
          <IconSearch {...ICON} />
          <span>Search or jump to…</span>
          <kbd>Ctrl K</kbd>
        </button>
      </div>

      <div className="side-scroll">
        <nav aria-label="Views" className="side-list">
          <button aria-current={state.view === "note" && scope.kind === "all"} onClick={() => workspace.showScope({ kind: "all" })}>
            <IconFileText {...ICON} />
            <span>All notes</span>
            <span className="count">{state.notes.length}</span>
          </button>
          <button aria-current={state.view === "note" && scope.kind === "pinned"} onClick={() => workspace.showScope({ kind: "pinned" })}>
            <IconPinFilled {...ICON} className="red" />
            <span>Pinned</span>
            <span className="count">{pinned.length}</span>
          </button>
          <button aria-current={state.view === "graph"} onClick={() => workspace.showView("graph")}>
            <IconTopologyStar3 {...ICON} />
            <span>Graph</span>
          </button>
        </nav>

        {pinned.length > 0 && (
          <section aria-labelledby="side-pinned">
            <h2 id="side-pinned" className="label">
              Pinned
            </h2>
            <div className="side-list">
              {pinned.slice(0, 6).map((note) => (
                <button key={note.note_id} className="pinned-note" aria-current={note.note_id === state.selectedId} onClick={() => void workspace.select(note.note_id)}>
                  <IconPinFilled {...ICON} className="red" />
                  <span>{note.title || "Untitled"}</span>
                </button>
              ))}
            </div>
          </section>
        )}

        {folders.length > 0 && (
          <section aria-labelledby="side-folders">
            <h2 id="side-folders" className="label">
              Folders
            </h2>
            <ul className="side-list folder-tree">
              {folders.map((folder) => {
                const nested = workspace.hasSubfolders(folder.path);
                const closed = state.collapsed.includes(folder.path);
                return (
                  <li key={folder.path} style={{ paddingLeft: `${folder.depth * 1.1}rem` }}>
                    {nested ? (
                      <button className="twisty" aria-label={closed ? `Show folders in ${folder.name}` : `Hide folders in ${folder.name}`} onClick={() => workspace.toggleFolder(folder.path)}>
                        {closed ? <IconChevronRight {...ICON} /> : <IconChevronDown {...ICON} />}
                      </button>
                    ) : (
                      <span className="twisty" />
                    )}
                    <button
                      aria-current={state.view === "note" && scope.kind === "folder" && scope.path === folder.path}
                      onClick={() => workspace.showScope({ kind: "folder", path: folder.path })}
                    >
                      <span>{folder.name}</span>
                      <span className="count">{folder.count}</span>
                    </button>
                  </li>
                );
              })}
            </ul>
          </section>
        )}

        {tags.length > 0 && (
          <section aria-labelledby="side-tags">
            <h2 id="side-tags" className="label">
              Tags
            </h2>
            <div className="tag-cloud">
              {tags.map(({ tag, count }) => (
                <button
                  key={tag}
                  className="tag"
                  aria-pressed={scope.kind === "tag" && scope.tag.toLowerCase() === tag.toLowerCase()}
                  title={`${count} ${count === 1 ? "note" : "notes"}`}
                  onClick={() => workspace.showScope({ kind: "tag", tag })}
                >
                  #{tag}
                </button>
              ))}
            </div>
          </section>
        )}
      </div>

      <footer>
        <IconLock {...ICON} />
        <span>End-to-end encrypted</span>
        <button className="icon" aria-label={look.effective === "day" ? "Switch to the night theme" : "Switch to the day theme"} onClick={() => theme.toggle()}>
          {look.effective === "day" ? <IconMoon {...ICON} /> : <IconSun {...ICON} />}
        </button>
      </footer>
    </aside>
  );
}
