// Typed access to the shared core (Rust, compiled to WebAssembly).
//
// Everything about accounts, encryption, the note model and sync happens
// behind this class. The rest of the web app never sees a key or a
// ciphertext.

import { WebHal } from "./hal/WebHal";
import type { EventsRequest } from "./hal/ChangeListener";
import init, { NotesApp, recoveryKitQrText } from "./pkg/notes_web.js";

/** What a recovery kit's QR code holds: the format every app reads (from the core). */
export function kitQrText(kit: RecoveryKit): string {
  return recoveryKitQrText(kit.server_url, kit.account_id, kit.phrase);
}
import wasmUrl from "./pkg/notes_web_bg.wasm?url";

export interface Status {
  signed_in: boolean;
  server_url: string;
  account_id: string;
  device_id: string;
  online: boolean;
  /** Blocks changed here that the server does not have yet. */
  pending: number;
  notes: number;
}

export interface RecoveryKit {
  server_url: string;
  account_id: string;
  /** 24 words. Whoever has them can read every note. */
  phrase: string;
}

export interface NoteSummary {
  note_id: string;
  title: string;
  /** Folder path like "Work/Plans"; empty outside of all folders. */
  folder: string;
  preview: string;
  updated_ms: number;
  /** Without the leading "#". */
  tags: string[];
  pinned: boolean;
  /** Titles this note links to with [[Title]], as written. */
  links: string[];
  todos: number;
  todos_done: number;
  attachments: number;
}

export type BlockKind = "paragraph" | "heading" | "todo" | "code" | "quote" | "callout" | "bullet" | "numbered";

export interface Block {
  block_id: string;
  kind: BlockKind | "attachment";
  text: string;
  attrs: Record<string, string>;
}

export interface Note {
  note_id: string;
  title: string;
  folder: string;
  updated_ms: number;
  tags: string[];
  pinned: boolean;
  blocks: Block[];
}

export interface SyncReport {
  pushed: number;
  pulled: number;
  changed_notes: string[];
  rejected: number;
  clock_skew: boolean;
  undecryptable: number;
  full_resync: boolean;
}

export interface Device {
  device_id: string;
  name: string;
  created_at: string;
  last_seen_at: string;
  current: boolean;
}

/** Where this device is: the open note and, while typing, the block and caret. */
export interface Here {
  /** Core ids, never the editor's local ones. */
  note_id: string;
  block_id?: string;
  /** The caret in characters (Unicode scalar values), not UTF-16 units. */
  offset: number;
}

/** Another device of the account and where it is (from the core). */
export interface Peer {
  device_id: string;
  name: string;
  note_id: string;
  block_id: string | null;
  /** In characters, as in `Here`. */
  offset: number;
  /** How long ago it said so. */
  age_ms: number;
}

/** An error from the core. `code` is stable; switch on it, not on the text. */
export class CoreFailure {
  private constructor(
    public readonly code: string,
    public readonly message: string,
    /** Seconds the server asked us to wait, if it did. */
    public readonly retryAfter: number | null,
    /** With `account_exists`: the account the sign-in already owns. */
    public readonly accountId: string | null = null,
  ) {}

  public static from(error: unknown): CoreFailure {
    const raw = error as { code?: unknown; message?: unknown; retryAfter?: unknown; accountId?: unknown } | null | undefined;
    return new CoreFailure(
      typeof raw?.code === "string" ? raw.code : "unknown",
      typeof raw?.message === "string" ? raw.message : String(error),
      typeof raw?.retryAfter === "number" ? raw.retryAfter : null,
      typeof raw?.accountId === "string" ? raw.accountId : null,
    );
  }
}

export class Notes {
  private constructor(private readonly app: NotesApp) {}

  /** Loads the WebAssembly core and the account stored in this browser. */
  public static async open(): Promise<Notes> {
    await init({ module_or_path: wasmUrl });
    const hal = await WebHal.create();
    return new Notes(await NotesApp.open(hal as never));
  }

  private static parse<T>(json: unknown): T {
    return JSON.parse(json as string) as T;
  }

  public status(): Status {
    return Notes.parse(this.app.status());
  }

  public async createAccount(serverUrl: string, inviteCode: string, deviceName: string): Promise<RecoveryKit> {
    return Notes.parse(await this.app.createAccount(serverUrl, inviteCode, deviceName));
  }

  /** A new account for someone who signed in at the server's identity provider. */
  public async createAccountWithLogin(serverUrl: string, login: { provider: string; idToken: string }, deviceName: string): Promise<RecoveryKit> {
    return Notes.parse(await this.app.createAccountWithLogin(serverUrl, login.provider, login.idToken, deviceName));
  }

  /** `login` is needed for an account that was created with a sign-in. */
  public async recover(
    serverUrl: string,
    accountId: string,
    phrase: string,
    deviceName: string,
    login: { provider: string; idToken: string } | null = null,
  ): Promise<void> {
    await this.app.recover(serverUrl, accountId, phrase, deviceName, login?.provider, login?.idToken);
  }

  public recoveryKit(): RecoveryKit {
    return Notes.parse(this.app.recoveryKit());
  }

  /** Deletes the whole account on the server (notes, devices, sign-in link) and this browser's copy. */
  public async deleteAccount(): Promise<void> {
    await this.app.deleteAccount();
  }

  public async signOut(revoke: boolean): Promise<void> {
    await this.app.signOut(revoke);
  }

  /** A fresh secret for adding a device. This device shows it in a QR code. */
  public newPairingSecret(): string {
    return this.app.newPairingSecret();
  }

  /** New device: starts a pairing. `channel` is typed on the other device. */
  public async pairingBegin(serverUrl: string, secret: string, deviceName: string): Promise<{ channel: string; expires_in: number }> {
    return Notes.parse(await this.app.pairingBegin(serverUrl, secret, deviceName));
  }

  /** New device: `true` once the other device approved and the account is here. */
  public async pairingPoll(): Promise<boolean> {
    return (await this.app.pairingPoll()) as boolean;
  }

  public pairingCancel(): void {
    this.app.pairingCancel();
  }

  /** Existing device: looks up the pairing with this number. */
  public async pairingClaim(channel: string): Promise<{ device_name: string }> {
    return Notes.parse(await this.app.pairingClaim(channel));
  }

  /** Existing device: hands the account key to the device that read `secret`. */
  public async pairingApprove(secret: string): Promise<void> {
    await this.app.pairingApprove(secret);
  }

  public async listDevices(): Promise<Device[]> {
    return Notes.parse(await this.app.listDevices());
  }

  public async revokeDevice(deviceId: string): Promise<void> {
    await this.app.revokeDevice(deviceId);
  }

  public listNotes(): NoteSummary[] {
    return Notes.parse(this.app.listNotes());
  }

  public getNote(noteId: string): Note | null {
    return Notes.parse(this.app.getNote(noteId));
  }

  /** Ids of the notes whose title or text contains `query`, newest first. */
  public search(query: string): string[] {
    return Notes.parse(this.app.search(query));
  }

  public async setTags(noteId: string, tags: string[]): Promise<void> {
    await this.app.setTags(noteId, JSON.stringify(tags));
  }

  public async setPinned(noteId: string, pinned: boolean): Promise<void> {
    await this.app.setPinned(noteId, pinned);
  }

  public async createNote(folder: string): Promise<Note> {
    return Notes.parse(await this.app.createNote(folder));
  }

  public async setFolder(noteId: string, folder: string): Promise<void> {
    await this.app.setFolder(noteId, folder);
  }

  /** Encrypts a file and adds it to the note after `after` (or at the top). */
  public async addAttachment(noteId: string, after: string | null, name: string, mime: string, data: Uint8Array): Promise<Block> {
    return Notes.parse(await this.app.addAttachment(noteId, after ?? undefined, name, mime, data));
  }

  /** The decrypted file of an attachment block. */
  public async attachment(blockId: string): Promise<Uint8Array<ArrayBuffer>> {
    return (await this.app.attachment(blockId)) as Uint8Array<ArrayBuffer>;
  }

  public async setTitle(noteId: string, title: string): Promise<void> {
    await this.app.setTitle(noteId, title);
  }

  /** Adds a block after `after`, or at the top of the note without it. */
  public async insertBlock(noteId: string, after: string | null, kind: BlockKind, text: string): Promise<Block> {
    return Notes.parse(await this.app.insertBlock(noteId, after ?? undefined, kind, text));
  }

  public async updateBlock(block: Block): Promise<void> {
    await this.app.updateBlock(block.block_id, block.kind, block.text, JSON.stringify(block.attrs));
  }

  /** Moves a block behind `after`, or to the top of its note without it. */
  public async moveBlock(blockId: string, after: string | null): Promise<void> {
    await this.app.moveBlock(blockId, after ?? undefined);
  }

  public async deleteBlock(blockId: string): Promise<void> {
    await this.app.deleteBlock(blockId);
  }

  public async deleteNote(noteId: string): Promise<void> {
    await this.app.deleteNote(noteId);
  }

  public async sync(): Promise<SyncReport> {
    return Notes.parse(await this.app.sync());
  }

  /**
   * Says where this device is (`null`: no note open) and returns where the
   * account's other devices are. Cheap to call often: the core sends the
   * place only when it changed or is about to expire, and otherwise asks.
   */
  public async presence(here: Here | null): Promise<Peer[]> {
    return Notes.parse(await this.app.presence(here));
  }

  public eventsRequest(): EventsRequest {
    return Notes.parse(this.app.eventsRequest());
  }
}
