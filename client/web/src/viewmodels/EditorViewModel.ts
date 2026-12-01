// One open note: its title and blocks, and every way to edit them.
//
// Typing changes the state at once and is written to the core a moment
// later; structural edits (new block, delete, merge) are written right away.
// All writes go through one queue, so they reach the core in the order the
// user made them.

import { CoreFailure, type Block, type BlockKind, type Here, type Notes } from "../core";
import { charOffset } from "./textOffsets";
import { ViewModel } from "./ViewModel";

/** Where the caret should go after the next render. */
export interface FocusRequest {
  target: string | "title";
  position: number | "end";
  /** Changes with every request, so the same target can be asked for twice. */
  sequence: number;
}

/** How an attachment is shown. Anything not known to be safe inline is a download. */
export type MediaKind = "image" | "audio" | "video" | "file";

/** The decrypted file of an attachment block, ready for the page to use. */
export interface Media {
  kind: MediaKind;
  /** A blob: URL that lives as long as the note is open. */
  url: string | null;
  problem: string | null;
}

/** One entry of the menu that opens on "/" at the start of an empty block. */
export interface SlashItem {
  kind: BlockKind;
  label: string;
  /** What else can be typed to find it. */
  keywords: string;
  /** The markdown-style prefix that does the same, shown as a hint. */
  hint: string;
}

export const SLASH_ITEMS: SlashItem[] = [
  { kind: "paragraph", label: "Text", keywords: "text paragraph plain", hint: "" },
  { kind: "heading", label: "Heading", keywords: "heading title h1 h2", hint: "#" },
  { kind: "todo", label: "To-do", keywords: "todo task check box list", hint: "[]" },
  { kind: "bullet", label: "Bulleted list", keywords: "bullet list unordered", hint: "-" },
  { kind: "numbered", label: "Numbered list", keywords: "numbered ordered list 1", hint: "1." },
  { kind: "quote", label: "Quote", keywords: "quote blockquote citation", hint: ">" },
  { kind: "callout", label: "Callout", keywords: "callout note info box", hint: "!" },
  { kind: "code", label: "Code", keywords: "code snippet mono", hint: "```" },
];

/** The slash menu, open in the block whose text is "/" plus a filter. */
export interface SlashMenu {
  blockId: string;
  items: SlashItem[];
  /** The highlighted entry. */
  index: number;
}

/** Note titles offered while typing a link: "[[" followed by part of a title. */
export interface LinkMenu {
  blockId: string;
  /** Where the typed part of the title starts in the block's text. */
  start: number;
  /** Where the caret is. */
  end: number;
  titles: string[];
  index: number;
}

export interface EditorState {
  noteId: string;
  title: string;
  /** Folder path like "Work/Plans"; empty for none. */
  folder: string;
  /** Without the leading "#". */
  tags: string[];
  pinned: boolean;
  slash: SlashMenu | null;
  links: LinkMenu | null;
  /** Decrypted attachments by block id, filled as the view asks for them. */
  media: Record<string, Media>;
  /** Files being encrypted and added right now. */
  attaching: number;
  blocks: Block[];
  focus: FocusRequest | null;
  /** The block the caret is in, for the phone's formatting bar. */
  focused: string | null;
  problem: string | null;
  /** The note was deleted, here or on another device. */
  gone: boolean;
}

export class EditorViewModel extends ViewModel<EditorState> {
  private static readonly SAVE_DELAY_MS = 350;
  /** While another device has the note open. */
  private static readonly SAVE_DELAY_TOGETHER_MS = 80;

  /** Whether another device has this note open (set by the workspace). */
  public hurry: () => boolean = () => false;
  private static readonly TITLE = "title";
  private static readonly MAX_ATTACHMENT_BYTES = 24 * 1024 * 1024;

  /**
   * Types the browser may render itself. Everything else, SVG and HTML in
   * particular, is only ever offered as a download with a neutral type, so a
   * file can never run as part of this page.
   */
  private static readonly INLINE: Record<string, MediaKind> = {
    "image/png": "image",
    "image/jpeg": "image",
    "image/gif": "image",
    "image/webp": "image",
    "image/avif": "image",
    "image/bmp": "image",
    "audio/mpeg": "audio",
    "audio/mp4": "audio",
    "audio/x-m4a": "audio",
    "audio/aac": "audio",
    "audio/ogg": "audio",
    "audio/wav": "audio",
    "audio/x-wav": "audio",
    "audio/webm": "audio",
    "audio/flac": "audio",
    "video/mp4": "video",
    "video/webm": "video",
    "video/ogg": "video",
    "video/quicktime": "video",
  };

  /**
   * Blocks added by Enter or a click show up at once, under a local id, and
   * are written to the core in the queue. Once written, the core's id is
   * recorded here; the page keeps using the local one, so nothing re-renders
   * and the caret stays where it is.
   */
  private readonly aliases = new Map<string, string>();
  private localCount = 0;

  /** Pending saves, by block id (or "title"). */
  private readonly timers = new Map<string, number>();
  private queue: Promise<void> = Promise.resolve();
  private focusSequence = 0;
  private disposed = false;
  /**
   * Where the caret is, for the other devices: a block (page id) and a
   * UTF-16 index into its text, or the title (`blockId` null). Not state:
   * moving the caret re-renders nothing.
   */
  private caret: { blockId: string | null; index: number } | null = null;

  /**
   * @param onLocalChange called after every write to the core
   * @param titles the titles of all notes, for link suggestions
   * @param onCaretMoved called when the caret went somewhere else, for presence
   */
  public constructor(
    private readonly notes: Notes,
    noteId: string,
    private readonly onLocalChange: () => void,
    private readonly titles: () => string[] = () => [],
    private readonly onCaretMoved: () => void = () => {},
  ) {
    const note = notes.getNote(noteId);
    super({
      noteId,
      title: note?.title ?? "",
      folder: note?.folder ?? "",
      tags: note?.tags ?? [],
      pinned: note?.pinned ?? false,
      slash: null,
      links: null,
      media: {},
      attaching: 0,
      blocks: note?.blocks ?? [],
      focus: null,
      focused: null,
      problem: null,
      gone: note === null,
    });
  }

  // ------------------------------------------------------------- typing

  public setTitle(title: string): void {
    this.setState({ title: title.replace(/\n/g, " ") });
    this.schedule(EditorViewModel.TITLE);
  }

  /** @param caret where the caret is in `text` */
  public editBlock(blockId: string, text: string, caret: number): void {
    const block = this.find(blockId);
    if (!block) return;
    const shortcut = block.kind === "paragraph" ? EditorViewModel.shortcut(text) : null;
    if (shortcut) {
      this.replace({ ...block, kind: shortcut.kind, text: shortcut.text });
      // The prefix is gone, so the caret moves left by its length.
      const moved = Math.max(0, caret - (text.length - shortcut.text.length));
      this.focus(blockId, moved);
      this.caretMoved(blockId, moved);
    } else {
      this.replace({ ...block, text });
      this.caretMoved(blockId, caret);
    }
    if (shortcut) this.updateMenus(blockId, shortcut.kind, shortcut.text, 0);
    else this.updateMenus(blockId, block.kind, text, caret);
    this.schedule(blockId);
  }

  // ------------------------------------------------------------- menus

  /** Opens, filters or closes the slash menu and the link suggestions. */
  private updateMenus(blockId: string, kind: string, text: string, caret: number): void {
    const slashMatch = kind !== "code" ? /^\/([^\s/]*)$/.exec(text) : null;
    if (slashMatch) {
      const filter = (slashMatch[1] ?? "").toLowerCase();
      const items = SLASH_ITEMS.filter((item) => item.label.toLowerCase().includes(filter) || item.keywords.includes(filter));
      const index = this.state.slash?.blockId === blockId ? Math.min(this.state.slash.index, Math.max(0, items.length - 1)) : 0;
      this.setState({ slash: items.length > 0 ? { blockId, items, index } : null, links: null });
      return;
    }
    const linkMatch = kind !== "code" ? /\[\[([^[\]\n]*)$/.exec(text.slice(0, caret)) : null;
    if (linkMatch) {
      const partial = linkMatch[1] ?? "";
      const typed = partial.trim();
      const query = typed.toLowerCase();
      const own = this.state.title.trim().toLowerCase();
      const seen = new Set<string>();
      const offered: string[] = [];
      for (const title of this.titles()) {
        const key = title.trim().toLowerCase();
        if (!key || key === own || seen.has(key) || !key.includes(query)) continue;
        seen.add(key);
        if (offered.length < 8) offered.push(title.trim());
      }
      // A title that does not exist yet can be linked too; the note is created when the link is opened.
      if (query && !seen.has(query) && query !== own) offered.push(typed);
      const start = caret - partial.length;
      const index = this.state.links?.blockId === blockId ? Math.min(this.state.links.index, Math.max(0, offered.length - 1)) : 0;
      this.setState({ links: offered.length > 0 ? { blockId, start, end: caret, titles: offered, index } : null, slash: null });
      return;
    }
    if (this.state.slash || this.state.links) this.setState({ slash: null, links: null });
  }

  /** Arrow keys in an open menu. */
  public moveMenu(direction: -1 | 1): void {
    const { slash, links } = this.state;
    if (slash) {
      const index = (slash.index + direction + slash.items.length) % slash.items.length;
      this.setState({ slash: { ...slash, index } });
    } else if (links) {
      const index = (links.index + direction + links.titles.length) % links.titles.length;
      this.setState({ links: { ...links, index } });
    }
  }

  public closeMenus(): void {
    if (this.state.slash || this.state.links) this.setState({ slash: null, links: null });
  }

  /** Enter or a click in the slash menu: the block becomes that kind, empty. */
  public pickSlash(index = this.state.slash?.index ?? 0): void {
    const slash = this.state.slash;
    const item = slash?.items[index];
    if (!slash || !item) return;
    const block = this.find(slash.blockId);
    this.setState({ slash: null });
    if (!block) return;
    this.replace({ ...block, kind: item.kind, text: "", attrs: {} });
    this.saveNow(block.block_id);
    this.focus(block.block_id, 0);
  }

  /** Enter or a click in the link suggestions: completes "[[Title]]". */
  public pickLink(index = this.state.links?.index ?? 0): void {
    const links = this.state.links;
    const title = links?.titles[index];
    if (!links || title === undefined) return;
    const block = this.find(links.blockId);
    this.setState({ links: null });
    if (!block) return;
    // A "]]" already typed after the caret is reused, not doubled.
    const rest = block.text.slice(links.end).replace(/^[^[\]\n]*\]\]/, "");
    const text = `${block.text.slice(0, links.start)}${title}]]${rest}`;
    this.replace({ ...block, text });
    this.schedule(block.block_id);
    this.focus(block.block_id, links.start + title.length + 2);
  }

  /** Adds a tag ("#" in front is optional). */
  public addTag(tag: string): void {
    const cleaned = tag.trim().replace(/^#+/, "").trim();
    if (!cleaned || this.state.tags.some((t) => t.toLowerCase() === cleaned.toLowerCase())) return;
    this.setTags([...this.state.tags, cleaned]);
  }

  public removeTag(tag: string): void {
    this.setTags(this.state.tags.filter((t) => t !== tag));
  }

  private setTags(tags: string[]): void {
    this.setState({ tags });
    this.enqueue(() => this.notes.setTags(this.state.noteId, tags));
  }

  public togglePinned(): void {
    const pinned = !this.state.pinned;
    this.setState({ pinned });
    this.enqueue(() => this.notes.setPinned(this.state.noteId, pinned));
  }

  /** Moves the note into a folder ("Work/Plans"), or out of all with "". */
  public setFolder(folder: string): void {
    const cleaned = folder
      .split("/")
      .map((part) => part.trim())
      .filter((part) => part !== "")
      .join("/");
    if (cleaned === this.state.folder) return;
    this.setState({ folder: cleaned });
    this.enqueue(() => this.notes.setFolder(this.state.noteId, cleaned));
  }

  /** Markdown-style prefixes typed at the start of a paragraph. */
  private static shortcut(text: string): { kind: BlockKind; text: string } | null {
    const rules: [RegExp, BlockKind][] = [
      [/^#{1,3} /, "heading"],
      [/^(- )?\[ ?\] /, "todo"],
      [/^```/, "code"],
      [/^[-*] /, "bullet"],
      [/^1[.)] /, "numbered"],
      [/^> /, "quote"],
      [/^! /, "callout"],
    ];
    for (const [pattern, kind] of rules) {
      const match = pattern.exec(text);
      if (match) return { kind, text: text.slice(match[0].length) };
    }
    return null;
  }

  // ---------------------------------------------------------- structure

  public setKind(blockId: string, kind: BlockKind): void {
    const block = this.find(blockId);
    if (!block || block.kind === kind) return;
    this.replace({ ...block, kind, attrs: {} });
    this.saveNow(blockId);
    this.focus(blockId, "end");
  }

  public toggleDone(blockId: string): void {
    const block = this.find(blockId);
    if (!block || block.kind !== "todo") return;
    const done = block.attrs.done === "true";
    this.replace({ ...block, attrs: done ? {} : { done: "true" } });
    this.saveNow(blockId);
  }

  /** Enter: the text after the caret moves into a new block below. */
  public splitBlock(blockId: string, caret: number): void {
    const block = this.find(blockId);
    if (!block) return;
    // Enter in an empty heading or to-do item ends the list instead.
    if (block.text === "" && block.kind !== "paragraph") {
      this.setKind(blockId, "paragraph");
      return;
    }
    const before = block.text.slice(0, caret);
    const after = block.text.slice(caret);
    // Lists go on; everything else is followed by plain text.
    const continues: string[] = ["todo", "bullet", "numbered"];
    const kind: BlockKind = continues.includes(block.kind) ? (block.kind as BlockKind) : "paragraph";
    this.cancel(blockId);
    // The new block is on the page right away, so whatever is typed next lands in it.
    const localId = this.newLocalId();
    const blocks = [...this.state.blocks];
    const index = blocks.findIndex((b) => b.block_id === blockId);
    blocks[index] = { ...block, text: before };
    blocks.splice(index + 1, 0, { block_id: localId, kind, text: after, attrs: {} });
    this.setState({ blocks });
    this.focus(localId, 0);
    this.enqueue(async () => {
      const shortened = this.find(blockId);
      if (shortened) await this.notes.updateBlock(this.forCore(shortened));
      await this.createInCore(localId, blockId, { kind, text: after });
    });
  }

  /** Backspace at the very start of a block. */
  public backspaceAtStart(blockId: string): void {
    const index = this.state.blocks.findIndex((b) => b.block_id === blockId);
    const block = this.state.blocks[index];
    if (!block) return;
    if (block.kind !== "paragraph") {
      this.setKind(blockId, "paragraph");
      this.focus(blockId, 0);
      return;
    }
    const previous = this.state.blocks[index - 1];
    if (!previous) {
      if (block.text === "") this.focus(EditorViewModel.TITLE, "end");
      return;
    }
    // Join with the block above.
    const joined = { ...previous, text: previous.text + block.text };
    this.cancel(blockId);
    this.cancel(previous.block_id);
    this.setState({
      blocks: this.state.blocks.filter((b) => b.block_id !== blockId).map((b) => (b.block_id === joined.block_id ? joined : b)),
    });
    this.focus(previous.block_id, previous.text.length);
    this.enqueue(async () => {
      const latest = this.find(joined.block_id) ?? joined;
      await this.notes.updateBlock(this.forCore(latest));
      await this.notes.deleteBlock(this.coreId(blockId));
    });
  }

  public removeBlock(blockId: string): void {
    const index = this.state.blocks.findIndex((b) => b.block_id === blockId);
    if (index < 0) return;
    this.cancel(blockId);
    const blocks = this.state.blocks.filter((b) => b.block_id !== blockId);
    this.setState({ blocks });
    const neighbour = blocks[index] ?? blocks[index - 1];
    this.focus(neighbour ? neighbour.block_id : EditorViewModel.TITLE, "end");
    this.enqueue(() => this.notes.deleteBlock(this.coreId(blockId)));
  }

  /** A new empty paragraph at the end, for clicking below the last block. */
  public appendBlock(): void {
    const last = this.state.blocks.at(-1);
    if (last && last.kind === "paragraph" && last.text === "") {
      this.focus(last.block_id, 0);
      return;
    }
    const localId = this.newLocalId();
    this.setState({ blocks: [...this.state.blocks, { block_id: localId, kind: "paragraph", text: "", attrs: {} }] });
    this.focus(localId, 0);
    const after = last?.block_id ?? null;
    this.enqueue(() => this.createInCore(localId, after, { kind: "paragraph", text: "" }));
  }

  // -------------------------------------------------------- attachments

  /**
   * Adds files (pasted, dropped or picked) below the block `after`, or at
   * the end of the note without it. Each file is encrypted on this device
   * before anything is stored or sent.
   */
  public attachFiles(files: File[], after: string | null): void {
    let previous = after ?? this.state.blocks.at(-1)?.block_id ?? null;
    for (const file of files) {
      if (file.size > EditorViewModel.MAX_ATTACHMENT_BYTES) {
        this.setState({
          problem: `"${file.name}" is larger than 24 MB and cannot be attached.`,
        });
        continue;
      }
      this.setState({ attaching: this.state.attaching + 1 });
      this.enqueue(async () => {
        try {
          const data = new Uint8Array(await file.arrayBuffer());
          const created = await this.notes.addAttachment(this.state.noteId, previous === null ? null : this.coreId(previous), file.name, file.type, data);
          const blocks = [...this.state.blocks];
          const index = blocks.findIndex((b) => b.block_id === previous);
          blocks.splice(index < 0 ? blocks.length : index + 1, 0, created);
          previous = created.block_id;
          this.setState({ blocks });
        } finally {
          this.setState({ attaching: this.state.attaching - 1 });
        }
      });
    }
  }

  /**
   * Changes how an attachment is shown: `width` (percent of the note's
   * width), `align` (left, center, right) and `caption` ("hidden").
   * An empty value removes the attribute.
   */
  public setDisplay(blockId: string, change: Record<string, string>): void {
    const block = this.find(blockId);
    if (!block || block.kind !== "attachment") return;
    const attrs = { ...block.attrs };
    for (const [name, value] of Object.entries(change)) {
      if (value === "") delete attrs[name];
      else attrs[name] = value;
    }
    this.replace({ ...block, attrs });
    this.saveNow(blockId);
  }

  /** Moves a block to just before or just after another one. */
  public moveBlock(blockId: string, targetId: string, place: "before" | "after"): void {
    if (blockId === targetId) return;
    const moving = this.find(blockId);
    if (!moving) return;
    const blocks = this.state.blocks.filter((b) => b.block_id !== blockId);
    const target = blocks.findIndex((b) => b.block_id === targetId);
    if (target < 0) return;
    const index = place === "before" ? target : target + 1;
    blocks.splice(index, 0, moving);
    if (blocks.every((b, i) => b === this.state.blocks[i])) return;
    const after = blocks[index - 1]?.block_id ?? null;
    // Pending text of the moved block must reach the core before the move.
    if (this.timers.has(blockId)) this.saveNow(blockId);
    this.setState({ blocks });
    this.enqueue(() => this.notes.moveBlock(this.coreId(blockId), after === null ? null : this.coreId(after)));
  }

  /** Decrypts an attachment for display. The view calls this when it shows one. */
  public loadMedia(blockId: string): void {
    const block = this.find(blockId);
    if (!block || block.kind !== "attachment" || this.state.media[blockId]) return;
    const kind = EditorViewModel.INLINE[block.attrs.mime ?? ""] ?? "file";
    this.setMedia(blockId, { kind, url: null, problem: null });
    void this.notes.attachment(this.coreId(blockId)).then(
      (bytes) => {
        if (this.disposed) return;
        const type = kind === "file" ? "application/octet-stream" : block.attrs.mime;
        const url = URL.createObjectURL(new Blob([bytes], { type }));
        this.setMedia(blockId, { kind, url, problem: null });
      },
      (error: unknown) => {
        if (!this.disposed)
          this.setMedia(blockId, {
            kind,
            url: null,
            problem: EditorViewModel.explainMedia(CoreFailure.from(error)),
          });
      },
    );
  }

  private setMedia(blockId: string, media: Media): void {
    this.setState({ media: { ...this.state.media, [blockId]: media } });
  }

  private static explainMedia(failure: CoreFailure): string {
    switch (failure.code) {
      case "not_uploaded":
        return "Not uploaded yet by the device it was added on.";
      case "offline":
      case "network":
        return "Not on this device yet. It will load when you are online.";
      case "corrupt":
        return "This file failed its integrity check and was not opened.";
      default:
        return `The file could not be loaded (${failure.code}).`;
    }
  }

  // -------------------------------------------------------------- caret

  /** For a note that was just created: start typing its title. */
  public focusTitle(): void {
    this.focus(EditorViewModel.TITLE, "end");
  }

  /** Arrow up or down out of a block (or out of the title). */
  public moveFocus(from: string | "title", direction: -1 | 1): void {
    const blocks = this.state.blocks;
    const index = from === EditorViewModel.TITLE ? -1 : blocks.findIndex((b) => b.block_id === from);
    const next = blocks[index + direction];
    if (next) this.focus(next.block_id, direction === 1 ? 0 : "end");
    else if (direction === -1 && index === 0) this.focus(EditorViewModel.TITLE, "end");
  }

  private focus(target: string, position: number | "end"): void {
    this.focusSequence += 1;
    this.setState({
      focus: { target, position, sequence: this.focusSequence },
    });
  }

  // ------------------------------------------------------------ storage

  /** Called after a sync changed this note: show what the other device did. */
  public reload(): void {
    // After the queue, so that our own writes are in the core already.
    this.enqueue(async () => {
      const note = this.notes.getNote(this.state.noteId);
      if (!note) {
        this.setState({ gone: true });
        return;
      }
      // Blocks made here keep their local ids. What the user typed and we
      // have not saved yet stays as typed.
      const local = new Map(this.state.blocks.map((b) => [b.block_id, b]));
      const blocks = note.blocks
        .map((b) => ({ ...b, block_id: this.localId(b.block_id) }))
        .map((b) => (this.timers.has(b.block_id) ? (local.get(b.block_id) ?? b) : b));
      // Attachments that could not be loaded get another try.
      const media = Object.fromEntries(Object.entries(this.state.media).filter(([, m]) => m.problem === null));
      this.setState({
        blocks,
        media,
        folder: note.folder,
        tags: note.tags,
        pinned: note.pinned,
        title: this.timers.has(EditorViewModel.TITLE) ? this.state.title : note.title,
        gone: false,
      });
    }, false);
  }

  /** Writes everything still waiting. Resolves when the core has it all. */
  public flush(): Promise<void> {
    for (const key of [...this.timers.keys()]) this.saveNow(key);
    return this.queue;
  }

  /** Call when the note is closed. */
  public async dispose(): Promise<void> {
    await this.flush();
    this.disposed = true;
    for (const media of Object.values(this.state.media)) {
      if (media.url) URL.revokeObjectURL(media.url);
    }
  }

  public dismissProblem(): void {
    this.setState({ problem: null });
  }

  /** The view reports where the caret is. */
  public setFocused(blockId: string | null): void {
    if (blockId !== this.state.focused) this.setState({ focused: blockId });
    if (blockId !== null && this.caret?.blockId !== blockId) this.caretMoved(blockId, 0);
  }

  /**
   * The view reports a caret move without typing (click, arrow keys,
   * selection): `index` is the textarea's `selectionStart` (UTF-16), and
   * `blockId` null means the title.
   */
  public caretMoved(blockId: string | null, index: number): void {
    if (this.caret?.blockId === blockId && this.caret.index === index) return;
    this.caret = { blockId, index };
    this.onCaretMoved();
  }

  /**
   * Where this device is in the note, for the other devices: core ids and
   * the caret in characters. Only the note while the caret is in the title,
   * in an attachment, or in a block the core does not have yet.
   */
  public here(): Here | null {
    if (this.state.gone) return null;
    const note: Here = { note_id: this.state.noteId, offset: 0 };
    const caret = this.caret;
    if (!caret || caret.blockId === null) return note;
    const block = this.find(caret.blockId);
    const coreId = this.aliases.get(caret.blockId) ?? (caret.blockId.startsWith("local-") ? null : caret.blockId);
    if (!block || block.kind === "attachment" || coreId === null) return note;
    return { ...note, block_id: coreId, offset: charOffset(block.text, caret.index) };
  }

  /**
   * The phone's formatting bar: the block with the caret becomes `kind`, or
   * plain text again if it already is one.
   */
  public toggleKind(kind: BlockKind): void {
    const blockId = this.state.focused ?? this.state.blocks.at(-1)?.block_id;
    const block = blockId ? this.find(blockId) : undefined;
    if (!block || block.kind === "attachment") return;
    this.setKind(block.block_id, block.kind === kind ? "paragraph" : kind);
  }

  /** The phone's "+": a new block below the one with the caret. */
  public addBlockBelow(): void {
    const block = this.state.focused ? this.find(this.state.focused) : undefined;
    if (!block || block.kind === "attachment") {
      this.appendBlock();
      return;
    }
    this.splitBlock(block.block_id, block.text.length);
  }

  /** Puts the caret into a block, e.g. from the outline. */
  public focusBlock(blockId: string): void {
    this.focus(blockId, 0);
  }

  /** The headings, for the outline beside the note. */
  public get outline(): Block[] {
    return this.state.blocks.filter((b) => b.kind === "heading" && b.text.trim() !== "");
  }

  /** The titles this note links to with [[Title]], in order, each once. */
  public get linkTargets(): string[] {
    const found: string[] = [];
    for (const block of this.state.blocks) {
      if (block.kind === "attachment" || block.kind === "code") continue;
      for (const match of block.text.matchAll(/\[\[([^[\]\n]+)\]\]/g)) {
        const target = (match[1] ?? "").trim();
        if (target && !found.some((f) => f.toLowerCase() === target.toLowerCase())) found.push(target);
      }
    }
    return found;
  }

  /** Words in the title and the text blocks. */
  public get wordCount(): number {
    const text = [this.state.title, ...this.state.blocks.filter((b) => b.kind !== "attachment").map((b) => b.text)].join(" ");
    return text.split(/\s+/).filter((w) => w !== "").length;
  }

  /** The id the core knows a block by. Only valid inside a queued job. */
  private coreId(blockId: string): string {
    return this.aliases.get(blockId) ?? blockId;
  }

  /** The id the page knows a block from the core by. */
  public localId(coreId: string): string {
    for (const [local, core] of this.aliases) if (core === coreId) return local;
    return coreId;
  }

  private forCore(block: Block): Block {
    return { ...block, block_id: this.coreId(block.block_id) };
  }

  private newLocalId(): string {
    this.localCount += 1;
    return `local-${this.localCount}`;
  }

  /**
   * Writes a block that so far exists only on the page. Its text and kind
   * are taken when the job runs, so typing that happened meanwhile goes along.
   */
  private async createInCore(localId: string, after: string | null, fallback: { kind: BlockKind; text: string }): Promise<void> {
    const current = this.find(localId);
    const kind = (current?.kind ?? fallback.kind) as BlockKind;
    const text = current?.text ?? fallback.text;
    const created = await this.notes.insertBlock(this.state.noteId, after === null ? null : this.coreId(after), kind, text);
    this.aliases.set(localId, created.block_id);
    // Now the other devices can be told which block the caret is in.
    if (this.caret?.blockId === localId) this.onCaretMoved();
    // Changed again while the core was writing it, with no save on its way.
    const now = this.find(localId);
    if (now && !this.timers.has(localId) && (now.text !== created.text || now.kind !== created.kind || Object.keys(now.attrs).length > 0)) {
      await this.notes.updateBlock(this.forCore(now));
    }
  }

  private find(blockId: string): Block | undefined {
    return this.state.blocks.find((b) => b.block_id === blockId);
  }

  private replace(block: Block): void {
    this.setState({
      blocks: this.state.blocks.map((b) => (b.block_id === block.block_id ? block : b)),
    });
  }

  private schedule(key: string): void {
    this.cancel(key);
    this.timers.set(
      key,
      window.setTimeout(
        () => this.saveNow(key),
        this.hurry() ? EditorViewModel.SAVE_DELAY_TOGETHER_MS : EditorViewModel.SAVE_DELAY_MS,
      ),
    );
  }

  private cancel(key: string): void {
    window.clearTimeout(this.timers.get(key));
    this.timers.delete(key);
  }

  private saveNow(key: string): void {
    this.cancel(key);
    if (key === EditorViewModel.TITLE) {
      const title = this.state.title;
      this.enqueue(() => this.notes.setTitle(this.state.noteId, title));
      return;
    }
    // The block as it is when the save runs: an earlier job in the queue may
    // have changed it meanwhile (a split moves text out of it).
    if (!this.find(key)) return;
    this.enqueue(async () => {
      const block = this.find(key);
      if (block) await this.notes.updateBlock(this.forCore(block));
    });
  }

  private enqueue(job: () => Promise<void>, isLocalChange = true): void {
    this.queue = this.queue
      .then(job)
      .then(() => {
        if (isLocalChange) this.onLocalChange();
      })
      .catch((error: unknown) => {
        if (!this.disposed)
          this.setState({
            problem: EditorViewModel.explain(CoreFailure.from(error)),
          });
      });
  }

  private static explain(failure: CoreFailure): string {
    switch (failure.code) {
      case "too_long":
        return "This block is too long to save. Split it into several blocks.";
      case "too_large":
        return "This file is too large to attach.";
      case "input":
        return "That was not accepted. A tag has at most 40 characters, and a note at most 20 tags.";
      case "not_found":
        return "This part of the note was deleted on another device.";
      case "storage":
        return "The browser could not save your change. Is its storage full or blocked?";
      default:
        return `The change could not be saved (${failure.code}).`;
    }
  }
}
