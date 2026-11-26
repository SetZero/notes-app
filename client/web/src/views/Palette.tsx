import { IconSearch } from "@tabler/icons-react";
import { useEffect, useRef } from "react";
import type { PaletteGroup, PaletteViewModel } from "../viewmodels/PaletteViewModel";
import { useViewModel } from "../viewmodels/ViewModel";

/** Ctrl K: one box that finds notes (title and text), folders, tags and commands. */
export function Palette({ palette }: { palette: PaletteViewModel }) {
  const state = useViewModel(palette);
  const dialog = useRef<HTMLDialogElement>(null);
  const list = useRef<HTMLUListElement>(null);

  useEffect(() => {
    const element = dialog.current;
    if (!element) return;
    if (state.open && !element.open) element.showModal();
    if (!state.open && element.open) element.close();
  }, [state.open]);

  // Keep the highlighted entry in view.
  useEffect(() => {
    list.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [state.index]);

  let lastGroup: PaletteGroup | null = null;
  return (
    <dialog ref={dialog} className="palette" aria-label="Search notes and commands" onClose={() => palette.hide()} onClick={(e) => e.target === e.currentTarget && palette.hide()}>
      {state.open && (
        <>
          <label className="palette-input">
            <IconSearch size={20} stroke={1.75} aria-hidden />
            <input
              autoFocus
              aria-label="Search notes and commands"
              aria-controls="palette-results"
              aria-activedescendant={state.items[state.index] ? `palette-${state.index}` : undefined}
              placeholder="Find a note, folder, tag or command"
              value={state.query}
              onChange={(e) => palette.setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                  e.preventDefault();
                  palette.move(e.key === "ArrowDown" ? 1 : -1);
                } else if (e.key === "Enter") {
                  e.preventDefault();
                  palette.run();
                }
              }}
            />
            <kbd>Esc</kbd>
          </label>
          <ul id="palette-results" ref={list} role="listbox" aria-label="Results">
            {state.items.map((item, index) => {
              const heading = item.group !== lastGroup ? item.group : null;
              lastGroup = item.group;
              return (
                <li key={item.id} role="presentation">
                  {heading && <div className="group">{heading}</div>}
                  <div
                    id={`palette-${index}`}
                    role="option"
                    aria-selected={index === state.index}
                    className={item.group === "Notes" ? "note" : ""}
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => palette.run(index)}
                  >
                    <span className="label-text">{item.label}</span>
                    {item.detail && <span className="detail">{item.detail}</span>}
                    {item.keys && <kbd>{item.keys}</kbd>}
                  </div>
                </li>
              );
            })}
            {state.items.length === 0 && <li className="muted empty">Nothing found.</li>}
          </ul>
          <footer>
            <span>↑ ↓ move</span>
            <span>Enter open</span>
            <span className="spacer" />
            <span>Searches titles and text</span>
          </footer>
        </>
      )}
    </dialog>
  );
}
