// The signed-in app: the lists of notes, which ones are open, and the dialogs.

import { CoreFailure, type Device, type Here, type NoteSummary, type Notes, type RecoveryKit, type SyncReport } from "../core";
import { EditorViewModel } from "./EditorViewModel";
import { PaletteViewModel } from "./PaletteViewModel";
import { PresenceController } from "./PresenceController";
import { SyncController } from "./SyncController";
import { ViewModel } from "./ViewModel";

export type Dialog = "devices" | "add-device" | "recovery" | "sign-out" | "delete-account" | null;

/** Which notes the list shows: everything, a folder (and below), a tag, or the pinned ones. */
export type Scope = { kind: "all" } | { kind: "pinned" } | { kind: "folder"; path: string } | { kind: "tag"; tag: string };

/** A second filter inside the scope, by what the notes contain. */
export type ListFilter = "all" | "todos" | "files" | "links";

/** What the main pane shows. */
export type PaneView = "note" | "graph";

/** Adding a device: show the QR code, look up the new device's number, confirm, done. */
export interface AddDevice {
  /** What the QR code holds: this app's address with the pairing secret in the fragment. */
  link: string;
  step: "show" | "confirm" | "done";
  /** The name the new device gave itself, once its number was looked up. */
  deviceName: string | null;
  busy: boolean;
}

export interface Folder {
  path: string;
  name: string;
  depth: number;
  /** Notes in this folder and below. */
  count: number;
}

export interface Tag {
  tag: string;
  count: number;
}

export interface WorkspaceState {
  notes: NoteSummary[];
  query: string;
  scope: Scope;
  filter: ListFilter;
  /** Open notes, in tab order. */
  tabs: string[];
  selectedId: string | null;
  /** The editor of the selected note. Replaced when another note is opened. */
  editor: EditorViewModel | null;
  view: PaneView;
  /** Phones only: the sidebar slides in over the list. */
  drawer: boolean;
  /** Folders whose subfolders are hidden in the sidebar. */
  collapsed: string[];
  dialog: Dialog;
  devices: Device[] | null;
  addDevice: AddDevice | null;
  /** Shown in the recovery dialog only after the user asks for it. */
  kit: RecoveryKit | null;
  problem: string | null;
}

export class WorkspaceViewModel extends ViewModel<WorkspaceState> {
  private static readonly MAX_TABS = 8;
  public readonly sync: SyncController;
  public readonly palette: PaletteViewModel;
  /** Where the account's other devices are editing. */
  public readonly presence: PresenceController;
  /** The secret in the QR code that is on screen. */
  private pairingSecret: string | null = null;

  /** @param onSignedOut called after the account was removed from this browser */
  public constructor(
    private readonly notes: Notes,
    private readonly onSignedOut: () => void,
  ) {
    super({
      notes: notes.listNotes(),
      query: "",
      scope: { kind: "all" },
      filter: "all",
      tabs: [],
      selectedId: null,
      editor: null,
      view: "note",
      drawer: false,
      collapsed: [],
      dialog: null,
      devices: null,
      addDevice: null,
      kit: null,
      problem: null,
    });
    this.presence = new PresenceController(notes, () => this.here());
    this.sync = new SyncController(
      notes,
      (report) => this.applyRemoteChanges(report),
      () => this.presence.request(),
    );
    // Typing goes out at once while another device has the note open.
    this.sync.hurry = () => this.othersHere();
    this.palette = new PaletteViewModel(notes, this);
  }

  public start(): void {
    this.sync.start();
    this.presence.start();
  }

  public stop(): void {
    this.sync.stop();
    void this.presence.stop();
  }

  /** Whether another device has the open note. */
  private othersHere(): boolean {
    const editor = this.state.editor;
    return editor !== null && this.presence.peersIn(editor.state.noteId).length > 0;
  }

  /** Where this device is, for the others: the note on screen and the caret in it. */
  private here(): Here | null {
    return this.state.view === "note" ? (this.state.editor?.here() ?? null) : null;
  }

  public get accountId(): string {
    return this.notes.status().account_id;
  }

  // ---------------------------------------------------------------- lists

  /** The notes in the chosen scope matching the filter and the search box; pinned ones first. */
  public get visibleNotes(): NoteSummary[] {
    const { scope, filter } = this.state;
    const query = this.state.query.trim();
    const found = query ? new Set(this.notes.search(query)) : null;
    const listed = this.state.notes.filter(
      (n) =>
        WorkspaceViewModel.inScope(n, scope) &&
        (filter === "all" ||
          (filter === "todos" && n.todos > 0) ||
          (filter === "files" && n.attachments > 0) ||
          (filter === "links" && n.links.length > 0)) &&
        (found === null || found.has(n.note_id)),
    );
    return [...listed.filter((n) => n.pinned), ...listed.filter((n) => !n.pinned)];
  }

  private static inScope(note: NoteSummary, scope: Scope): boolean {
    switch (scope.kind) {
      case "all":
        return true;
      case "pinned":
        return note.pinned;
      case "folder":
        return note.folder === scope.path || note.folder.startsWith(`${scope.path}/`);
      case "tag":
        return note.tags.some((t) => t.toLowerCase() === scope.tag.toLowerCase());
    }
  }

  /** A heading for the list: the folder's name, the tag, "Pinned" or "All notes". */
  public get scopeTitle(): string {
    const scope = this.state.scope;
    switch (scope.kind) {
      case "all":
        return "All notes";
      case "pinned":
        return "Pinned";
      case "folder":
        return scope.path.split("/").at(-1) ?? scope.path;
      case "tag":
        return `#${scope.tag}`;
    }
  }

  public get pinnedNotes(): NoteSummary[] {
    return this.state.notes.filter((n) => n.pinned);
  }

  /**
   * Every folder that has a note in it or below it, sorted so that a folder
   * comes right before its subfolders. Folders are not stored on their own.
   */
  public get folders(): Folder[] {
    const counts = new Map<string, number>();
    for (const note of this.state.notes) {
      const parts = note.folder ? note.folder.split("/") : [];
      for (let depth = 1; depth <= parts.length; depth += 1) {
        const path = parts.slice(0, depth).join("/");
        counts.set(path, (counts.get(path) ?? 0) + 1);
      }
    }
    return [...counts.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([path, count]) => ({
        path,
        name: path.split("/").at(-1) ?? path,
        depth: path.split("/").length - 1,
        count,
      }));
  }

  /** Folders not hidden inside a collapsed one. */
  public get shownFolders(): Folder[] {
    const collapsed = this.state.collapsed;
    return this.folders.filter((f) => !collapsed.some((c) => f.path.startsWith(`${c}/`)));
  }

  public hasSubfolders(path: string): boolean {
    return this.state.notes.some((n) => n.folder.startsWith(`${path}/`));
  }

  public toggleFolder(path: string): void {
    const collapsed = this.state.collapsed;
    this.setState({
      collapsed: collapsed.includes(path) ? collapsed.filter((c) => c !== path) : [...collapsed, path],
    });
  }

  /** Every tag in use, most used first. */
  public get tags(): Tag[] {
    const counts = new Map<string, Tag>();
    for (const note of this.state.notes) {
      for (const tag of note.tags) {
        const key = tag.toLowerCase();
        const entry = counts.get(key) ?? { tag, count: 0 };
        entry.count += 1;
        counts.set(key, entry);
      }
    }
    return [...counts.values()].sort((a, b) => b.count - a.count || a.tag.localeCompare(b.tag));
  }

  public showScope(scope: Scope): void {
    this.setState({ scope, drawer: false, view: "note" });
  }

  public setFilter(filter: ListFilter): void {
    this.setState({ filter });
  }

  public setQuery(query: string): void {
    this.setState({ query });
  }

  public setDrawer(drawer: boolean): void {
    this.setState({ drawer });
  }

  public showView(view: PaneView): void {
    this.setState({ view, drawer: false });
    this.presence.request();
  }

  // ---------------------------------------------------------------- links

  public summaryOf(noteId: string): NoteSummary | undefined {
    return this.state.notes.find((n) => n.note_id === noteId);
  }

  /** The note a link "[[title]]" goes to: the newest one with that title. */
  public findByTitle(title: string): NoteSummary | undefined {
    const key = title.trim().toLowerCase();
    return this.state.notes.find((n) => n.title.trim().toLowerCase() === key);
  }

  /** Notes that link to this one. */
  public backlinks(noteId: string): NoteSummary[] {
    const title = this.summaryOf(noteId)?.title.trim().toLowerCase();
    if (!title) return [];
    return this.state.notes.filter((n) => n.note_id !== noteId && n.links.some((l) => l.trim().toLowerCase() === title));
  }

  /** Follows a link: opens the note with that title, or creates it. */
  public async openLink(title: string): Promise<void> {
    const target = this.findByTitle(title);
    if (target) {
      await this.select(target.note_id);
      return;
    }
    try {
      const note = await this.notes.createNote(this.state.editor?.state.folder ?? "");
      await this.notes.setTitle(note.note_id, title.trim());
      this.afterLocalChange();
      await this.select(note.note_id);
    } catch (error) {
      this.setState({ problem: `The linked note could not be created (${CoreFailure.from(error).code}).` });
    }
  }

  // ---------------------------------------------------------------- notes

  public async select(noteId: string | null): Promise<void> {
    if (noteId === this.state.selectedId) {
      if (this.state.view !== "note") this.setState({ view: "note" });
      return;
    }
    const previous = this.state.editor;
    let tabs = this.state.tabs;
    if (noteId && !tabs.includes(noteId)) {
      // A new tab goes right of the current one; the oldest one beyond the limit closes.
      const at = this.state.selectedId ? tabs.indexOf(this.state.selectedId) + 1 : tabs.length;
      tabs = [...tabs.slice(0, at), noteId, ...tabs.slice(at)];
      if (tabs.length > WorkspaceViewModel.MAX_TABS) tabs = tabs.filter((t) => t !== tabs.find((x) => x !== noteId));
    }
    this.setState({
      selectedId: noteId,
      tabs,
      view: "note",
      drawer: false,
      editor: noteId
        ? new EditorViewModel(
            this.notes,
            noteId,
            () => this.afterLocalChange(),
            () => this.state.notes.map((n) => n.title),
            () => this.presence.request(),
          )
        : null,
    });
    const editor = this.state.editor;
    if (editor) editor.hurry = () => this.othersHere();
    this.presence.request();
    await previous?.dispose();
  }

  public async closeTab(noteId: string): Promise<void> {
    const tabs = this.state.tabs;
    const index = tabs.indexOf(noteId);
    if (index < 0) return;
    const remaining = tabs.filter((t) => t !== noteId);
    if (noteId === this.state.selectedId) {
      this.setState({ tabs: remaining });
      // The neighbour takes over, as in a browser.
      await this.select(remaining[index] ?? remaining[index - 1] ?? null);
    } else {
      this.setState({ tabs: remaining });
    }
  }

  /** The first few to-dos of a note, for its card on the phone's home screen. */
  public todoPreview(noteId: string, count = 3): { text: string; done: boolean }[] {
    const note = this.notes.getNote(noteId);
    if (!note) return [];
    return note.blocks
      .filter((b) => b.kind === "todo" && b.text.trim() !== "")
      .slice(0, count)
      .map((b) => ({ text: b.text, done: b.attrs.done === "true" }));
  }

  /** "Thu 26 Nov 2026": the title of today's page. */
  public static todayTitle(date = new Date()): string {
    return new Intl.DateTimeFormat("en-GB", { weekday: "short", day: "numeric", month: "short", year: "numeric" }).format(date).replace(/,/g, "");
  }

  /** Opens today's page in the Journal folder, making it first if needed. */
  public async openToday(): Promise<void> {
    const title = WorkspaceViewModel.todayTitle();
    const existing = this.state.notes.find((n) => n.folder === "Journal" && n.title === title);
    if (existing) {
      await this.select(existing.note_id);
      return;
    }
    try {
      const note = await this.notes.createNote("Journal");
      await this.notes.setTitle(note.note_id, title);
      this.afterLocalChange();
      await this.select(note.note_id);
      this.state.editor?.focusBlock(note.blocks[0]?.block_id ?? "title");
    } catch (error) {
      this.setState({ problem: `Today's page could not be created (${CoreFailure.from(error).code}).` });
    }
  }

  /** A new note that starts as a to-do list. */
  public async createTodoNote(): Promise<void> {
    await this.createNote();
    const editor = this.state.editor;
    const first = editor?.state.blocks[0];
    if (editor && first) {
      editor.setKind(first.block_id, "todo");
      editor.focusTitle();
    }
  }

  public async createNote(): Promise<void> {
    try {
      const scope = this.state.scope;
      const note = await this.notes.createNote(scope.kind === "folder" ? scope.path : "");
      if (scope.kind === "tag") await this.notes.setTags(note.note_id, [scope.tag]);
      if (scope.kind === "pinned") await this.notes.setPinned(note.note_id, true);
      this.setState({ query: "", filter: "all" });
      this.afterLocalChange();
      await this.select(note.note_id);
      this.state.editor?.focusTitle();
    } catch (error) {
      this.setState({
        problem: `The note could not be created (${CoreFailure.from(error).code}).`,
      });
    }
  }

  public async deleteSelected(): Promise<void> {
    const noteId = this.state.selectedId;
    if (!noteId) return;
    try {
      await this.closeTab(noteId);
      await this.notes.deleteNote(noteId);
      this.afterLocalChange();
    } catch (error) {
      this.setState({
        problem: `The note could not be deleted (${CoreFailure.from(error).code}).`,
      });
    }
  }

  private afterLocalChange(): void {
    this.refreshNotes();
    this.sync.noteLocalChange();
  }

  private refreshNotes(): void {
    const notes = this.notes.listNotes();
    // A folder or tag disappears with its last note; do not keep showing it empty.
    const scope = this.state.scope;
    const exists = scope.kind === "all" || scope.kind === "pinned" || notes.some((n) => WorkspaceViewModel.inScope(n, scope));
    const live = new Set(notes.map((n) => n.note_id));
    this.setState({
      notes,
      scope: exists ? scope : { kind: "all" },
      tabs: this.state.tabs.filter((t) => live.has(t) || t === this.state.selectedId),
    });
  }

  private applyRemoteChanges(report: SyncReport): void {
    this.refreshNotes();
    const selected = this.state.selectedId;
    if (selected && (report.changed_notes.includes(selected) || report.full_resync)) this.state.editor?.reload();
  }

  // -------------------------------------------------------------- dialogs

  public open(dialog: Dialog): void {
    this.endPairing();
    this.setState({ dialog, kit: null, devices: null, problem: null, drawer: false });
    if (dialog === "devices") void this.loadDevices();
    if (dialog === "add-device") this.showPairingCode();
  }

  public close(): void {
    // Do not keep the recovery phrase or a pairing secret in memory longer than shown.
    this.endPairing();
    this.setState({ dialog: null, kit: null, devices: null });
  }

  // ---------------------------------------------------------- add a device

  /** A new secret and its QR code. Every opening of the dialog has its own. */
  private showPairingCode(): void {
    try {
      this.pairingSecret = this.notes.newPairingSecret();
      const link = `${window.location.origin}${window.location.pathname}#join=${this.pairingSecret}`;
      this.setState({
        addDevice: { link, step: "show", deviceName: null, busy: false },
      });
    } catch (error) {
      this.setState({
        problem: WorkspaceViewModel.explain(CoreFailure.from(error)),
      });
    }
  }

  private endPairing(): void {
    if (this.pairingSecret) this.notes.pairingCancel();
    this.pairingSecret = null;
    if (this.state.addDevice) this.setState({ addDevice: null });
  }

  /** Looks up the device that shows `code`, to ask the user about it. */
  public async findNewDevice(code: string): Promise<void> {
    await this.pairingStep(async (current) => {
      const found = await this.notes.pairingClaim(code);
      this.setState({
        addDevice: {
          ...current,
          step: "confirm",
          deviceName: found.device_name,
          busy: false,
        },
      });
    });
  }

  /** The user said yes: the new device gets the account key. */
  public async approveNewDevice(): Promise<void> {
    const secret = this.pairingSecret;
    if (!secret) return;
    await this.pairingStep(async (current) => {
      await this.notes.pairingApprove(secret);
      this.pairingSecret = null;
      this.setState({ addDevice: { ...current, step: "done", busy: false } });
    });
  }

  private async pairingStep(action: (current: AddDevice) => Promise<void>): Promise<void> {
    const current = this.state.addDevice;
    if (!current || current.busy) return;
    this.setState({ addDevice: { ...current, busy: true }, problem: null });
    try {
      await action(current);
    } catch (error) {
      // Still open? Then the user may try again with the same QR code.
      if (this.state.addDevice)
        this.setState({
          addDevice: {
            ...current,
            step: "show",
            deviceName: null,
            busy: false,
          },
        });
      this.setState({
        problem: WorkspaceViewModel.explain(CoreFailure.from(error)),
      });
    }
  }

  public revealRecoveryKit(): void {
    this.setState({ kit: this.notes.recoveryKit() });
  }

  private async loadDevices(): Promise<void> {
    try {
      this.setState({ devices: await this.notes.listDevices() });
    } catch (error) {
      this.setState({
        problem: WorkspaceViewModel.explain(CoreFailure.from(error)),
      });
    }
  }

  public async revokeDevice(deviceId: string): Promise<void> {
    try {
      await this.notes.revokeDevice(deviceId);
      await this.loadDevices();
    } catch (error) {
      this.setState({
        problem: WorkspaceViewModel.explain(CoreFailure.from(error)),
      });
    }
  }

  /** Removes the account from this browser and tells the server to forget this device. */
  public async signOut(): Promise<void> {
    await this.state.editor?.dispose();
    this.sync.stop();
    // While the session still exists: tell the other devices we left.
    await this.presence.stop();
    await this.notes.signOut(true);
    this.onSignedOut();
  }

  /**
   * Deletes the whole account on the server (every note, every device, the
   * link to a sign-in) and this browser's copy. Only reachable while signed
   * in, from the menu, after typing a confirmation.
   */
  public async deleteAccount(): Promise<void> {
    await this.state.editor?.dispose();
    this.sync.stop();
    await this.presence.stop();
    try {
      await this.notes.deleteAccount();
    } catch (error) {
      this.sync.start();
      this.presence.start();
      this.setState({ problem: WorkspaceViewModel.explain(CoreFailure.from(error)) });
      return;
    }
    this.onSignedOut();
  }

  public dismissProblem(): void {
    this.setState({ problem: null });
  }

  private static explain(failure: CoreFailure): string {
    switch (failure.code) {
      case "bad_pairing_code":
        return "The code has six digits.";
      case "not_found":
        return "No device shows this code right now. Check the six digits on the new device.";
      case "pairing_state_conflict":
        return "This code was already used. Scan the QR code again on the new device to get a new one.";
      case "pairing_expired":
        return "That took too long. Scan the QR code again on the new device.";
      case "pairing_failed":
        return "The new device sent something invalid. Scan the QR code again on the new device.";
      case "rate_limited":
        return failure.retryAfter ? `Too many attempts. Try again in ${failure.retryAfter} seconds.` : "Too many attempts. Try again in a minute.";
      case "offline":
      case "network":
        return "The server cannot be reached right now.";
      case "unauthorized":
        return "This device was removed from the account.";
      default:
        return `That did not work (${failure.code}).`;
    }
  }
}
