// The command palette (Ctrl K): jump to a note, folder or tag, or run a command.

import type { Notes } from "../core";
import { theme } from "./ThemeViewModel";
import { ViewModel } from "./ViewModel";
import type { WorkspaceViewModel } from "./WorkspaceViewModel";

export type PaletteGroup = "Notes" | "Folders and tags" | "Commands";

export interface PaletteItem {
  id: string;
  group: PaletteGroup;
  label: string;
  detail: string;
  /** A keyboard shortcut to show beside a command. */
  keys: string;
  run: () => void;
}

export interface PaletteState {
  open: boolean;
  query: string;
  /** The highlighted entry in `items`. */
  index: number;
  items: PaletteItem[];
}

export class PaletteViewModel extends ViewModel<PaletteState> {
  private static readonly MAX_NOTES = 6;

  public constructor(
    private readonly notes: Notes,
    private readonly workspace: WorkspaceViewModel,
  ) {
    super({ open: false, query: "", index: 0, items: [] });
  }

  public show(): void {
    this.setState({ open: true, query: "", index: 0, items: this.find("") });
  }

  public hide(): void {
    if (this.state.open) this.setState({ open: false, query: "", items: [] });
  }

  public setQuery(query: string): void {
    this.setState({ query, index: 0, items: this.find(query) });
  }

  public move(direction: -1 | 1): void {
    const count = this.state.items.length;
    if (count === 0) return;
    this.setState({ index: (this.state.index + direction + count) % count });
  }

  public run(index = this.state.index): void {
    const item = this.state.items[index];
    if (!item) return;
    this.hide();
    item.run();
  }

  private find(query: string): PaletteItem[] {
    const workspace = this.workspace;
    const q = query.trim().toLowerCase();
    const items: PaletteItem[] = [];

    // Notes: by title first, then by text, as the core finds them.
    const summaries = workspace.state.notes;
    const byId = new Map(summaries.map((n) => [n.note_id, n]));
    const ids = q ? this.notes.search(q) : summaries.map((n) => n.note_id);
    const titled = ids.filter((id) => byId.get(id)?.title.toLowerCase().includes(q));
    const rest = ids.filter((id) => !titled.includes(id));
    for (const id of [...titled, ...rest].slice(0, PaletteViewModel.MAX_NOTES)) {
      const note = byId.get(id);
      if (!note) continue;
      const where = note.folder ? note.folder.split("/").join(" / ") : "No folder";
      items.push({
        id: `note:${id}`,
        group: "Notes",
        label: note.title || "Untitled",
        detail: titled.includes(id) || !q ? where : `${where} · “${note.preview.slice(0, 60)}”`,
        keys: "",
        run: () => void workspace.select(id),
      });
    }

    for (const folder of workspace.folders.filter((f) => !q || f.path.toLowerCase().includes(q)).slice(0, 4)) {
      items.push({
        id: `folder:${folder.path}`,
        group: "Folders and tags",
        label: folder.path.split("/").join(" / "),
        detail: `${folder.count} ${folder.count === 1 ? "note" : "notes"}`,
        keys: "",
        run: () => workspace.showScope({ kind: "folder", path: folder.path }),
      });
    }
    for (const tag of workspace.tags.filter((t) => !q || t.tag.toLowerCase().includes(q.replace(/^#/, ""))).slice(0, 4)) {
      items.push({
        id: `tag:${tag.tag}`,
        group: "Folders and tags",
        label: `#${tag.tag}`,
        detail: `${tag.count} ${tag.count === 1 ? "note" : "notes"}`,
        keys: "",
        run: () => workspace.showScope({ kind: "tag", tag: tag.tag }),
      });
    }

    const night = theme.state.effective === "night";
    const commands: Omit<PaletteItem, "group" | "detail">[] = [
      { id: "new", label: "New note", keys: "Alt N", run: () => void workspace.createNote() },
      { id: "graph", label: "Show the graph of linked notes", keys: "", run: () => workspace.showView("graph") },
      { id: "all", label: "Show all notes", keys: "", run: () => workspace.showScope({ kind: "all" }) },
      { id: "pinned", label: "Show pinned notes", keys: "", run: () => workspace.showScope({ kind: "pinned" }) },
      { id: "theme", label: night ? "Switch to the day theme" : "Switch to the night theme", keys: "", run: () => theme.toggle() },
      { id: "add-device", label: "Add a device", keys: "", run: () => workspace.open("add-device") },
      { id: "devices", label: "Devices", keys: "", run: () => workspace.open("devices") },
      { id: "recovery", label: "Recovery kit", keys: "", run: () => workspace.open("recovery") },
    ];
    for (const command of commands.filter((c) => !q || c.label.toLowerCase().includes(q))) {
      items.push({ ...command, id: `command:${command.id}`, group: "Commands", detail: "" });
    }
    return items;
  }
}
