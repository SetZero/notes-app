import { useEffect, useRef, useState, type ClipboardEvent, type DragEvent, type KeyboardEvent } from "react";
import type { Block, BlockKind, Peer } from "../core";
import type { EditorViewModel } from "../viewmodels/EditorViewModel";
import { useViewModel } from "../viewmodels/ViewModel";
import { IconCheck, IconCornerDownLeft, IconGripVertical, IconInfoCircle, IconTrash } from "@tabler/icons-react";
import { Attachment, BLOCK_DRAG_TYPE, isVisual, placementOf, widthOf, wraps } from "./Attachment";
import { AutoTextarea } from "./AutoTextarea";
import { RemoteCarets } from "./RemoteCarets";

const KINDS: [BlockKind, string][] = [
  ["paragraph", "Text"],
  ["heading", "Heading"],
  ["todo", "To-do"],
  ["bullet", "Bullet"],
  ["numbered", "Numbered"],
  ["quote", "Quote"],
  ["callout", "Callout"],
  ["code", "Code"],
];

const PLACEHOLDERS: Record<string, string> = {
  paragraph: "Type / for blocks, [[ to link a note",
  heading: "Heading",
  todo: "To-do",
  bullet: "List item",
  numbered: "List item",
  quote: "Quote",
  callout: "Something to stand out",
  code: "Code",
};

/** The "[[Title]]" link around a position in a text, if there is one. */
function linkAt(text: string, position: number): string | null {
  for (const match of text.matchAll(/\[\[([^[\]\n]+)\]\]/g)) {
    const start = match.index ?? 0;
    if (position >= start && position <= start + match[0].length) return (match[1] ?? "").trim() || null;
  }
  return null;
}

/** True when the caret has no line above (direction -1) or below (1) it. */
function atEdge(area: HTMLTextAreaElement, direction: -1 | 1): boolean {
  if (area.selectionStart !== area.selectionEnd) return false;
  return direction === -1 ? !area.value.slice(0, area.selectionStart).includes("\n") : !area.value.slice(area.selectionEnd).includes("\n");
}

/** The block a paste or drop happened in, so files land right below it. */
function blockAt(target: EventTarget): string | null {
  return target instanceof Element ? (target.closest<HTMLElement>("[data-block-id]")?.dataset.blockId ?? null) : null;
}

/**
 * @param peers other devices with this note open; those with a caret in a
 *              block get it drawn there
 */
export function Editor({ editor, onOpenLink, peers = [] }: { editor: EditorViewModel; onOpenLink: (title: string) => void; peers?: Peer[] }) {
  const state = useViewModel(editor);
  // The carets of other devices by the page's block id.
  const carets = new Map<string, Peer[]>();
  for (const peer of peers) {
    if (peer.note_id !== state.noteId || !peer.block_id) continue;
    const blockId = editor.localId(peer.block_id);
    carets.set(blockId, [...(carets.get(blockId) ?? []), peer]);
  }
  const container = useRef<HTMLDivElement>(null);
  const [dragging, setDragging] = useState(false);
  // Where a block that is being dragged would land.
  const [landing, setLanding] = useState<{
    blockId: string;
    place: "before" | "after";
  } | null>(null);
  // The block whose grip menu (turn into, delete) is open.
  const [blockMenu, setBlockMenu] = useState<string | null>(null);
  useEffect(() => {
    if (!blockMenu) return;
    const close = (event: Event) => {
      if (event.type === "keydown" && (event as globalThis.KeyboardEvent).key !== "Escape") return;
      if (event.target instanceof Element && event.target.closest(".block-menu, .grip")) return;
      setBlockMenu(null);
    };
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", close);
    };
  }, [blockMenu]);
  // The width of the picture whose corner is being dragged.
  const [resizing, setResizing] = useState<{
    blockId: string;
    width: number;
  } | null>(null);

  // Put the caret where the view model asked for it.
  const focus = state.focus;
  useEffect(() => {
    if (!focus) return;
    const area = container.current?.querySelector<HTMLTextAreaElement>(`[data-focus-id="${CSS.escape(focus.target)}"]`);
    if (!area) return;
    const position = focus.position === "end" ? area.value.length : focus.position;
    area.focus();
    area.setSelectionRange(position, position);
    // Set from here, so the browser reports no select event: tell presence.
    editor.caretMoved(focus.target === "title" ? null : focus.target, position);
    // Only when a new request arrives, not on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focus?.sequence]);

  if (state.gone) {
    return (
      <div className="editor">
        <p className="muted">This note was deleted.</p>
      </div>
    );
  }

  const paste = (event: ClipboardEvent<HTMLDivElement>) => {
    const files = [...event.clipboardData.files];
    if (files.length === 0) return; // Plain text: the textarea handles it.
    event.preventDefault();
    editor.attachFiles(files, blockAt(event.target));
  };

  const hasFiles = (event: DragEvent) => event.dataTransfer.types.includes("Files");
  const hasBlock = (event: DragEvent) => event.dataTransfer.types.includes(BLOCK_DRAG_TYPE);

  /** The block under the pointer and the half of it the pointer is in. */
  const landingAt = (event: DragEvent): { blockId: string; place: "before" | "after" } | null => {
    const row = event.target instanceof Element ? event.target.closest<HTMLElement>("[data-block-id]") : null;
    const blockId = row?.dataset.blockId ?? state.blocks.at(-1)?.block_id;
    if (!blockId) return null;
    if (!row) return { blockId, place: "after" };
    const rect = row.getBoundingClientRect();
    return {
      blockId,
      place: event.clientY < rect.top + rect.height / 2 ? "before" : "after",
    };
  };

  const dragOver = (event: DragEvent<HTMLDivElement>) => {
    if (hasBlock(event)) {
      event.preventDefault();
      event.dataTransfer.dropEffect = "move";
      const next = landingAt(event);
      if (next?.blockId !== landing?.blockId || next?.place !== landing?.place) setLanding(next);
    } else if (hasFiles(event)) {
      event.preventDefault();
      event.dataTransfer.dropEffect = "copy";
      setDragging(true);
    }
  };

  const drop = (event: DragEvent<HTMLDivElement>) => {
    if (hasBlock(event)) {
      event.preventDefault();
      const target = landingAt(event);
      setLanding(null);
      if (target) editor.moveBlock(event.dataTransfer.getData(BLOCK_DRAG_TYPE), target.blockId, target.place);
    } else if (hasFiles(event)) {
      event.preventDefault();
      setDragging(false);
      editor.attachFiles([...event.dataTransfer.files], blockAt(event.target));
    }
  };

  const startBlockDrag = (blockId: string, event: DragEvent<HTMLElement>) => {
    event.dataTransfer.setData(BLOCK_DRAG_TYPE, blockId);
    event.dataTransfer.effectAllowed = "move";
    const row = event.currentTarget.closest<HTMLElement>("[data-block-id]");
    if (row) event.dataTransfer.setDragImage(row, 0, 0);
  };

  const titleKey = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Enter" || (event.key === "ArrowDown" && atEdge(event.currentTarget, 1))) {
      event.preventDefault();
      if (state.blocks.length === 0) editor.appendBlock();
      else editor.moveFocus("title", 1);
    }
  };

  const blockKey = (block: Block, event: KeyboardEvent<HTMLTextAreaElement>) => {
    const area = event.currentTarget;
    if (event.nativeEvent.isComposing) return;
    const modifier = event.ctrlKey || event.metaKey;
    // An open menu takes the arrow keys, Enter and Escape.
    const menuOpen = state.slash?.blockId === block.block_id || state.links?.blockId === block.block_id;
    if (menuOpen) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        editor.moveMenu(event.key === "ArrowDown" ? 1 : -1);
        return;
      }
      if (event.key === "Enter" || event.key === "Tab") {
        event.preventDefault();
        if (state.slash) editor.pickSlash();
        else editor.pickLink();
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        editor.closeMenus();
        return;
      }
    }
    // In code, Enter is a line break; Ctrl+Enter leaves the block.
    if (event.key === "Enter" && !event.shiftKey && (block.kind !== "code" || modifier)) {
      event.preventDefault();
      editor.splitBlock(block.block_id, block.kind === "code" ? area.value.length : area.selectionStart);
    } else if (event.key === "Backspace" && area.selectionStart === 0 && area.selectionEnd === 0) {
      event.preventDefault();
      editor.backspaceAtStart(block.block_id);
    } else if (event.key === "ArrowUp" && !event.shiftKey && atEdge(area, -1)) {
      event.preventDefault();
      editor.moveFocus(block.block_id, -1);
    } else if (event.key === "ArrowDown" && !event.shiftKey && atEdge(area, 1)) {
      const last = state.blocks.at(-1)?.block_id === block.block_id;
      if (last) return;
      event.preventDefault();
      editor.moveFocus(block.block_id, 1);
    }
  };

  return (
    <div
      className={`editor${dragging ? " dragging" : ""}`}
      ref={container}
      onPaste={paste}
      onDragOver={dragOver}
      onDragLeave={() => setDragging(false)}
      onDragEnd={() => setLanding(null)}
      onDrop={drop}
    >
      {state.problem && (
        <p className="problem" role="alert">
          {state.problem}{" "}
          <button className="link" onClick={() => editor.dismissProblem()}>
            Dismiss
          </button>
        </p>
      )}

      <AutoTextarea
        className="title"
        data-focus-id="title"
        value={state.title}
        placeholder="Title"
        aria-label="Title"
        onChange={(e) => editor.setTitle(e.target.value)}
        onKeyDown={titleKey}
        onFocus={() => editor.caretMoved(null, 0)}
      />

      <div className="blocks">
        {state.blocks.map((block, blockIndex) => {
          const media = state.media[block.block_id];
          const picture = block.kind === "attachment" && isVisual(media);
          const placement = picture ? placementOf(block) : null;
          const draft = resizing?.blockId === block.block_id ? resizing.width : null;
          // A picture with text around it floats; the row itself has the width.
          const floating = placement !== null && wraps(placement);
          // Numbered items count up from the first one after something else.
          let number = 1;
          if (block.kind === "numbered") {
            for (let i = blockIndex - 1; i >= 0 && state.blocks[i]?.kind === "numbered"; i -= 1) number += 1;
          }
          const slash = state.slash?.blockId === block.block_id ? state.slash : null;
          const links = state.links?.blockId === block.block_id ? state.links : null;
          return (
            <div
              key={block.block_id}
              data-block-id={block.block_id}
              className={`block ${block.kind}${block.attrs.done === "true" ? " done" : ""}${floating ? ` ${placement}` : ""}${landing?.blockId === block.block_id ? ` land-${landing.place}` : ""}`}
              style={floating ? { width: `${draft ?? widthOf(block)}%` } : undefined}
            >
              <span
                className="grip"
                role="button"
                tabIndex={0}
                draggable
                aria-label="Block menu"
                aria-haspopup="menu"
                aria-expanded={blockMenu === block.block_id}
                title="Drag to move, click for options"
                onDragStart={(e) => {
                  setBlockMenu(null);
                  startBlockDrag(block.block_id, e);
                }}
                onClick={() => setBlockMenu(blockMenu === block.block_id ? null : block.block_id)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    setBlockMenu(blockMenu === block.block_id ? null : block.block_id);
                  }
                }}
              >
                <IconGripVertical size={16} stroke={1.75} aria-hidden />
              </span>
              {blockMenu === block.block_id && (
                <ul className="popover block-menu" role="menu" aria-label="Block">
                  {block.kind !== "attachment" &&
                    KINDS.map(([kind, label]) => (
                      <li key={kind} role="presentation">
                        <button
                          role="menuitemradio"
                          aria-checked={block.kind === kind}
                          onClick={() => {
                            setBlockMenu(null);
                            editor.setKind(block.block_id, kind);
                          }}
                        >
                          <span>{label}</span>
                          {block.kind === kind && <IconCheck size={14} stroke={2} aria-hidden />}
                        </button>
                      </li>
                    ))}
                  {block.kind === "attachment" && media && media.kind !== "file" && !picture && (
                    <li role="presentation">
                      <button
                        role="menuitem"
                        onClick={() => {
                          setBlockMenu(null);
                          editor.setDisplay(block.block_id, { caption: block.attrs.caption === "hidden" ? "" : "hidden" });
                        }}
                      >
                        <span>{block.attrs.caption === "hidden" ? "Show the file name" : "Hide the file name"}</span>
                      </button>
                    </li>
                  )}
                  <li role="presentation" className="separated">
                    <button
                      role="menuitem"
                      className="danger"
                      onClick={() => {
                        setBlockMenu(null);
                        editor.removeBlock(block.block_id);
                      }}
                    >
                      <span>Delete</span>
                      <IconTrash size={14} stroke={1.75} aria-hidden />
                    </button>
                  </li>
                </ul>
              )}
              {block.kind === "todo" && (
                <input type="checkbox" aria-label="Done" checked={block.attrs.done === "true"} onChange={() => editor.toggleDone(block.block_id)} />
              )}
              {block.kind === "bullet" && (
                <span className="marker" aria-hidden="true">
                  •
                </span>
              )}
              {block.kind === "numbered" && (
                <span className="marker number" aria-hidden="true">
                  {number}.
                </span>
              )}
              {block.kind === "callout" && <IconInfoCircle className="marker callout-icon" size={18} stroke={1.75} aria-hidden />}
              {block.kind === "attachment" ? (
                <Attachment
                  editor={editor}
                  block={block}
                  media={media}
                  draft={draft}
                  onDraft={(width) => setResizing(width === null ? null : { blockId: block.block_id, width })}
                />
              ) : (
                <AutoTextarea
                  data-focus-id={block.block_id}
                  className={block.kind}
                  value={block.text}
                  placeholder={PLACEHOLDERS[block.kind] ?? ""}
                  aria-label={block.kind}
                  aria-expanded={slash !== null || links !== null}
                  aria-haspopup="listbox"
                  spellCheck={block.kind !== "code"}
                  onChange={(e) => editor.editBlock(block.block_id, e.target.value, e.target.selectionStart)}
                  onKeyDown={(e) => blockKey(block, e)}
                  onBlur={() => editor.closeMenus()}
                  onFocus={() => editor.setFocused(block.block_id)}
                  // Clicks, arrow keys and selections move the caret without typing.
                  onSelect={(e) => editor.caretMoved(block.block_id, e.currentTarget.selectionStart)}
                  title={block.text.includes("[[") ? "Ctrl+click a [[link]] to open it" : undefined}
                  onClick={(e) => {
                    if (!(e.ctrlKey || e.metaKey)) return;
                    const target = linkAt(block.text, e.currentTarget.selectionStart);
                    if (target) {
                      e.preventDefault();
                      onOpenLink(target);
                    }
                  }}
                />
              )}
              {block.kind !== "attachment" && carets.has(block.block_id) && <RemoteCarets blockId={block.block_id} text={block.text} peers={carets.get(block.block_id) ?? []} />}
              {slash && (
                <ul className="popover slash-menu" role="listbox" aria-label="Turn into">
                  {slash.items.map((item, index) => (
                    <li
                      key={item.kind}
                      role="option"
                      aria-selected={index === slash.index}
                      // Keep the caret in the block while choosing.
                      onMouseDown={(e) => {
                        e.preventDefault();
                        editor.pickSlash(index);
                      }}
                    >
                      <span>{item.label}</span>
                      {item.hint && <kbd>{item.hint}</kbd>}
                    </li>
                  ))}
                </ul>
              )}
              {links && (
                <ul className="popover link-menu" role="listbox" aria-label="Link to a note">
                  {links.titles.map((title, index) => (
                    <li
                      key={title}
                      role="option"
                      aria-selected={index === links.index}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        editor.pickLink(index);
                      }}
                    >
                      <span>{title}</span>
                      {index === links.index && <IconCornerDownLeft size={14} stroke={1.75} aria-hidden />}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          );
        })}
      </div>

      {state.attaching > 0 && <p className="muted">Encrypting {state.attaching === 1 ? "file" : `${state.attaching} files`}…</p>}

      <button className="tail" aria-label="Add text at the end" onClick={() => editor.appendBlock()} />
    </div>
  );
}
