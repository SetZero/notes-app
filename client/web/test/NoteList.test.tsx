import assert from "node:assert/strict";
import { test } from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { NoteSummary, Peer } from "../src/core";
import type { WorkspaceState, WorkspaceViewModel } from "../src/viewmodels/WorkspaceViewModel";
import { NoteList } from "../src/views/NoteList";
import { editingSentence, PEER_COLOURS, peerColour } from "../src/views/peers";

function summary(note_id: string, title: string): NoteSummary {
  return { note_id, title, folder: "", preview: "", updated_ms: 1_700_000_000_000, tags: [], pinned: false, links: [], todos: 0, todos_done: 0, attachments: 0 };
}

const HOLIDAY = summary("note-holiday", "My Holiday plans");
const GROCERIES = summary("note-groceries", "Groceries");

function render(peers: Peer[]): string {
  const notes = [HOLIDAY, GROCERIES];
  const state = { notes, query: "", filter: "all", selectedId: null, problem: null, dialog: null } as unknown as WorkspaceState;
  const workspace = { visibleNotes: notes, scopeTitle: "All notes" } as unknown as WorkspaceViewModel;
  return renderToStaticMarkup(<NoteList workspace={workspace} state={state} peers={peers} />);
}

/** The markup of the list entry with this title. */
function entry(html: string, title: string): string {
  const found = html.split("<li>").find((part) => part.includes(`<strong>${title}</strong>`));
  assert.ok(found, `no entry for ${title}`);
  return found;
}

const poco: Peer = { device_id: "dev-poco", name: "Poco F2", note_id: HOLIDAY.note_id, block_id: null, offset: 0, age_ms: 0 };
const laptop: Peer = { device_id: "dev-laptop", name: "Laptop", note_id: HOLIDAY.note_id, block_id: null, offset: 0, age_ms: 0 };

test("a note another device is editing shows a chip with its name", () => {
  const html = render([poco]);
  const holiday = entry(html, "My Holiday plans");
  assert.match(holiday, /class="peer-chip peer-\d"[^>]*>Poco F2<\/span>/);
  assert.doesNotMatch(entry(html, "Groceries"), /peer-chip/);
});

test("one chip per editing device", () => {
  const holiday = entry(render([poco, laptop]), "My Holiday plans");
  assert.equal(holiday.match(/peer-chip/g)?.length, 2);
  assert.match(holiday, />Laptop</);
});

test("no chips without peers", () => {
  assert.doesNotMatch(render([]), /peer-chip/);
});

test("each device keeps its colour", () => {
  assert.equal(peerColour("dev-poco"), peerColour("dev-poco"));
  const used = new Set<string>();
  for (let i = 0; i < 200; i += 1) used.add(peerColour(`device-${i}`));
  assert.equal(used.size, PEER_COLOURS);
  for (const colour of used) assert.match(colour, /^peer-[0-5]$/);
});

test("the open note says who else is in it", () => {
  assert.equal(editingSentence([poco]), "Poco F2 is editing");
  assert.equal(editingSentence([poco, laptop]), "Poco F2 and Laptop are editing");
  assert.equal(editingSentence([]), "");
});
