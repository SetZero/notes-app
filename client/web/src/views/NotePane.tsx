import { IconArrowLeft, IconCheckbox, IconDots, IconFiles, IconHash, IconHeading, IconLink, IconList, IconListDetails, IconListNumbers, IconPaperclip, IconPin, IconPinFilled, IconPlus, IconQuote, IconTrash, IconX } from "@tabler/icons-react";
import { useEffect, useRef, useState } from "react";
import type { BlockKind, Peer } from "../core";
import type { EditorViewModel } from "../viewmodels/EditorViewModel";
import type { SyncState } from "../viewmodels/SyncController";
import { useViewModel } from "../viewmodels/ViewModel";
import type { WorkspaceState, WorkspaceViewModel } from "../viewmodels/WorkspaceViewModel";
import empty from "../art/empty.webp";
import { Editor } from "./Editor";
import { editingSentence, PeerChips } from "./peers";
import { plural, syncLabel, when } from "./format";

const ICON = { size: 16, stroke: 1.75, "aria-hidden": true } as const;

/** The open notes as tabs. */
function Tabs({ workspace, state }: { workspace: WorkspaceViewModel; state: WorkspaceState }) {
  if (state.tabs.length === 0) return null;
  return (
    <div className="tabs-bar" role="tablist" aria-label="Open notes">
      {state.tabs.map((id) => {
        const title = workspace.summaryOf(id)?.title || "Untitled";
        const current = id === state.selectedId && state.view === "note";
        return (
          <div key={id} className="tab" role="presentation" aria-current={current}>
            <button role="tab" aria-selected={current} onClick={() => void workspace.select(id)} title={title}>
              {title}
            </button>
            <button className="close" aria-label={`Close ${title}`} onClick={() => void workspace.closeTab(id)}>
              <IconX {...ICON} size={13} />
            </button>
          </div>
        );
      })}
    </div>
  );
}

/** Tags of the open note: chips, and a field to add one. */
function TagEditor({ editor, tags }: { editor: EditorViewModel; tags: string[] }) {
  const [adding, setAdding] = useState(false);
  const [draft, setDraft] = useState("");
  const commit = () => {
    if (draft.trim()) editor.addTag(draft);
    setDraft("");
    setAdding(false);
  };
  return (
    <span className="tag-editor">
      {tags.map((tag) => (
        <span key={tag} className="tag on">
          #{tag}
          <button aria-label={`Remove tag ${tag}`} onClick={() => editor.removeTag(tag)}>
            <IconX {...ICON} size={12} />
          </button>
        </span>
      ))}
      {adding ? (
        <input
          className="tag-input"
          aria-label="New tag"
          placeholder="tag"
          value={draft}
          autoFocus
          onChange={(e) => setDraft(e.target.value.replace(/[\s,]/g, ""))}
          onBlur={commit}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === ",") {
              e.preventDefault();
              commit();
            } else if (e.key === "Escape") {
              setDraft("");
              setAdding(false);
            }
          }}
        />
      ) : (
        <button className="tag add" onClick={() => setAdding(true)}>
          <IconPlus {...ICON} size={12} /> tag
        </button>
      )}
    </span>
  );
}

/** The bar above an open note: back (phones), folder, tags, pin, attach, more. */
function NoteBar({ workspace, editor, folders, peers }: { workspace: WorkspaceViewModel; editor: EditorViewModel; folders: string[]; peers: Peer[] }) {
  const state = useViewModel(editor);
  const picker = useRef<HTMLInputElement>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  // Typed text is only a draft until the field is left or Enter is pressed.
  const [folder, setFolder] = useState(state.folder);
  useEffect(() => setFolder(state.folder), [state.folder]);

  return (
    <header className="note-bar">
      <button className="back" onClick={() => void workspace.select(null)}>
        <IconArrowLeft {...ICON} /> Notes
      </button>
      {/* Inline on wide screens; a row of chips of its own on phones. */}
      <div className="note-meta">
      <label className="folder-field" title="Folder of this note, for example Work/Plans">
        <IconFiles {...ICON} />
        <input
          className="folder"
          aria-label="Folder"
          placeholder="No folder"
          list="folders"
          value={folder}
          onChange={(e) => setFolder(e.target.value)}
          onBlur={() => editor.setFolder(folder)}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
          }}
        />
      </label>
      <datalist id="folders">
        {folders.map((path) => (
          <option key={path} value={path} />
        ))}
      </datalist>
      <TagEditor editor={editor} tags={state.tags} />
      </div>
      <span className="spacer" />
      {peers.length > 0 && (
        <span className="peers-editing" role="status" aria-label={editingSentence(peers)} title={editingSentence(peers)}>
          <PeerChips peers={peers} />
        </span>
      )}
      <button className={`square${state.pinned ? " on" : ""}`} aria-pressed={state.pinned} aria-label={state.pinned ? "Unpin note" : "Pin note"} title={state.pinned ? "Unpin" : "Pin to the top"} onClick={() => editor.togglePinned()}>
        {state.pinned ? <IconPinFilled {...ICON} /> : <IconPin {...ICON} />}
      </button>
      <input
        ref={picker}
        type="file"
        multiple
        hidden
        onChange={(e) => {
          editor.attachFiles([...(e.target.files ?? [])], null);
          e.target.value = "";
        }}
      />
      <button className="square" aria-label="Attach files" title="Images, audio, video or any other file. You can also paste or drop them into the note." onClick={() => picker.current?.click()}>
        <IconPaperclip {...ICON} />
      </button>
      <div className="menu">
        <button className="square" aria-label="More" aria-expanded={menuOpen} onClick={() => setMenuOpen(!menuOpen)}>
          <IconDots {...ICON} />
        </button>
        {menuOpen && (
          <ul role="menu">
            <li>
              <button
                role="menuitem"
                className="danger"
                onClick={() => {
                  setMenuOpen(false);
                  if (window.confirm("Delete this note on all your devices?")) void workspace.deleteSelected();
                }}
              >
                <IconTrash {...ICON} /> Delete note
              </button>
            </li>
          </ul>
        )}
      </div>
    </header>
  );
}

/** Beside the note: its outline, the notes linking here, and where it links to. */
function SidePanel({ workspace, editor }: { workspace: WorkspaceViewModel; editor: EditorViewModel }) {
  useViewModel(editor);
  const outline = editor.outline;
  const backlinks = workspace.backlinks(editor.state.noteId);
  const targets = editor.linkTargets;
  return (
    <aside className="side-panel" aria-label="About this note">
      <section>
        <h2 className="label">
          <IconListDetails {...ICON} /> Outline
        </h2>
        {outline.length === 0 ? (
          <p className="muted small">Headings show up here.</p>
        ) : (
          <div className="outline">
            {outline.map((block) => (
              <button key={block.block_id} onClick={() => editor.focusBlock(block.block_id)}>
                {block.text}
              </button>
            ))}
          </div>
        )}
      </section>
      <section>
        <h2 className="label">
          <IconLink {...ICON} /> Linked from · {backlinks.length}
        </h2>
        {backlinks.length === 0 ? (
          <p className="muted small">
            No note links here yet. Type <kbd>[[</kbd> in another note to link to this one.
          </p>
        ) : (
          <div className="link-cards">
            {backlinks.map((note) => (
              <button key={note.note_id} onClick={() => void workspace.select(note.note_id)}>
                <strong>{note.title || "Untitled"}</strong>
                <span>{note.preview || when(note.updated_ms)}</span>
              </button>
            ))}
          </div>
        )}
      </section>
      {targets.length > 0 && (
        <section>
          <h2 className="label">
            <IconHash {...ICON} /> Links to · {targets.length}
          </h2>
          <div className="link-list">
            {targets.map((title) => {
              const exists = workspace.findByTitle(title) !== undefined;
              return (
                <button key={title} className={exists ? "" : "missing"} title={exists ? `Open ${title}` : `Create ${title}`} onClick={() => void workspace.openLink(title)}>
                  [[{title}]]
                </button>
              );
            })}
          </div>
        </section>
      )}
    </aside>
  );
}

const FORMATS: [BlockKind, string, typeof IconHeading][] = [
  ["heading", "Heading", IconHeading],
  ["todo", "To-do", IconCheckbox],
  ["bullet", "Bulleted list", IconList],
  ["numbered", "Numbered list", IconListNumbers],
  ["quote", "Quote", IconQuote],
];

/**
 * The phone's formatting bar (the mockup's MobileEditor): it acts on the
 * block with the caret. Buttons keep the caret where it is.
 */
function PhoneFormatBar({ editor }: { editor: EditorViewModel }) {
  const state = useViewModel(editor);
  const current = state.blocks.find((b) => b.block_id === state.focused)?.kind;
  const keep = (event: { preventDefault: () => void }) => event.preventDefault();
  return (
    <div className="format-bar" role="toolbar" aria-label="Formatting">
      <button className="add" aria-label="New block below" onMouseDown={keep} onClick={() => editor.addBlockBelow()}>
        <IconPlus {...ICON} size={20} />
      </button>
      {FORMATS.map(([kind, label, Icon]) => (
        <button key={kind} aria-label={label} aria-pressed={current === kind} onMouseDown={keep} onClick={() => editor.toggleKind(kind)}>
          <Icon {...ICON} size={20} />
        </button>
      ))}
    </div>
  );
}

function StatusBar({ editor, sync }: { editor: EditorViewModel; sync: SyncState }) {
  useViewModel(editor);
  const words = editor.wordCount;
  return (
    <footer className="status-bar">
      <span>{syncLabel(sync)}</span>
      <span>Encrypted on this device</span>
      <span className="spacer" />
      <span>
        {plural(words, "word")} · {Math.max(1, Math.round(words / 220))} min read
      </span>
    </footer>
  );
}

/** The main pane: tabs, then the open note with its bar, side panel and status line. */
export function NotePane({ workspace, state, sync, peers }: { workspace: WorkspaceViewModel; state: WorkspaceState; sync: SyncState; peers: Peer[] }) {
  const editor = state.editor;
  const here = editor ? peers.filter((p) => p.note_id === editor.state.noteId) : [];
  return (
    <>
      <Tabs workspace={workspace} state={state} />
      {editor ? (
        <>
          <NoteBar key={`bar-${editor.state.noteId}`} workspace={workspace} editor={editor} folders={workspace.folders.map((f) => f.path)} peers={here} />
          <div className="note-body">
            <Editor key={editor.state.noteId} editor={editor} peers={here} onOpenLink={(title) => void workspace.openLink(title)} />
            <SidePanel workspace={workspace} editor={editor} />
          </div>
          <StatusBar editor={editor} sync={sync} />
          <PhoneFormatBar editor={editor} />
        </>
      ) : (
        <div className="placeholder">
          <img src={empty} alt="" />
          <p className="muted">
            Pick a note, or start a new one. <kbd>Ctrl K</kbd> finds anything.
          </p>
        </div>
      )}
    </>
  );
}
