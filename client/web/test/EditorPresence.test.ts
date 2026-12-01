import assert from "node:assert/strict";
import { test } from "node:test";
import type { Block, Note, Notes } from "../src/core";
import { EditorViewModel } from "../src/viewmodels/EditorViewModel";

const NOTE = "0b9f5a3c-8a1e-4a52-9a43-3f0f1b8d2e01";
const FIRST = "6c2d7e0f-1a2b-4c3d-8e4f-5a6b7c8d9e0f";
const CREATED = "9d8c7b6a-5f4e-4d3c-8b2a-1f0e9d8c7b6a";

/** Just enough of the core for one note. */
function fakeNotes(text: string): Notes {
  const note: Note = {
    note_id: NOTE,
    title: "Holiday",
    folder: "",
    updated_ms: 0,
    tags: [],
    pinned: false,
    blocks: [{ block_id: FIRST, kind: "paragraph", text, attrs: {} }],
  };
  return {
    getNote: () => note,
    updateBlock: async () => {},
    insertBlock: async (_note: string, _after: string | null, kind: string, text: string): Promise<Block> => ({ block_id: CREATED, kind: kind as Block["kind"], text, attrs: {} }),
  } as unknown as Notes;
}

// The editor saves with window.setTimeout.
(globalThis as { window?: unknown }).window ??= globalThis;

test("only the note while no block has the caret", () => {
  const editor = new EditorViewModel(fakeNotes("Hi"), NOTE, () => {});
  assert.deepEqual(editor.here(), { note_id: NOTE, offset: 0 });
  editor.caretMoved(null, 0);
  assert.deepEqual(editor.here(), { note_id: NOTE, offset: 0 });
});

test("caret moves are reported in characters, with the core's block id", () => {
  let moves = 0;
  const editor = new EditorViewModel(fakeNotes("a😀b"), NOTE, () => {}, () => [], () => (moves += 1));
  editor.caretMoved(FIRST, 3); // after the emoji, in UTF-16 units
  assert.deepEqual(editor.here(), { note_id: NOTE, block_id: FIRST, offset: 2 });
  assert.equal(moves, 1);
  // The same place again is no news.
  editor.caretMoved(FIRST, 3);
  assert.equal(moves, 1);
});

test("typing moves the caret too", () => {
  const editor = new EditorViewModel(fakeNotes(""), NOTE, () => {});
  editor.editBlock(FIRST, "über", 4);
  assert.deepEqual(editor.here(), { note_id: NOTE, block_id: FIRST, offset: 4 });
  void editor.dispose();
});

test("a block the core does not have yet is not named, until it has it", async () => {
  let moves = 0;
  const editor = new EditorViewModel(fakeNotes("one"), NOTE, () => {}, () => [], () => (moves += 1));
  editor.appendBlock();
  const local = editor.state.blocks.at(-1)?.block_id ?? "";
  assert.match(local, /^local-/);
  editor.caretMoved(local, 0);
  assert.deepEqual(editor.here(), { note_id: NOTE, offset: 0 });
  await editor.flush();
  assert.deepEqual(editor.here(), { note_id: NOTE, block_id: CREATED, offset: 0 });
  assert.equal(moves, 2);
  // A peer in that block is drawn in the page's block.
  assert.equal(editor.localId(CREATED), local);
});
