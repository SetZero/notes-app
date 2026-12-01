import { useEffect } from "react";
import { theme } from "../viewmodels/ThemeViewModel";
import { useViewModel } from "../viewmodels/ViewModel";
import type { WorkspaceViewModel } from "../viewmodels/WorkspaceViewModel";
import { Dialogs } from "./Dialogs";
import { GraphPane } from "./GraphPane";
import { NoteList } from "./NoteList";
import { NotePane } from "./NotePane";
import { Palette } from "./Palette";
import { PhoneHome } from "./PhoneHome";
import { Sidebar } from "./Sidebar";

/** The signed-in app: sidebar, list of notes, and the open note or the graph. */
export function Workspace({ workspace }: { workspace: WorkspaceViewModel }) {
  const state = useViewModel(workspace);
  const sync = useViewModel(workspace.sync);
  const presence = useViewModel(workspace.presence);
  const look = useViewModel(theme);

  // Ctrl K (Cmd K) anywhere opens the palette; Alt N starts a note.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && !event.shiftKey && event.key.toLowerCase() === "k") {
        event.preventDefault();
        if (workspace.palette.state.open) workspace.palette.hide();
        else workspace.palette.show();
      } else if (event.altKey && !event.ctrlKey && event.key.toLowerCase() === "n") {
        event.preventDefault();
        void workspace.createNote();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [workspace]);

  const paneOpen = state.view === "graph" || state.selectedId !== null;
  return (
    <div className={`workspace${paneOpen ? " has-note" : ""}`}>
      <Sidebar workspace={workspace} state={state} sync={sync} look={look} />
      {state.drawer && <button className="scrim" aria-label="Close the menu" onClick={() => workspace.setDrawer(false)} />}
      <NoteList workspace={workspace} state={state} peers={presence.peers} />
      <PhoneHome workspace={workspace} state={state} sync={sync} />
      <main className="pane">{state.view === "graph" ? <GraphPane workspace={workspace} state={state} /> : <NotePane workspace={workspace} state={state} sync={sync} peers={presence.peers} />}</main>
      <Dialogs workspace={workspace} state={state} sync={sync} />
      <Palette palette={workspace.palette} />
    </div>
  );
}
