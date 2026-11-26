import { IconMinus, IconPlus, IconX } from "@tabler/icons-react";
import { useMemo, useState } from "react";
import { layoutGraph } from "../viewmodels/graphLayout";
import type { WorkspaceState, WorkspaceViewModel } from "../viewmodels/WorkspaceViewModel";
import { plural, when } from "./format";

/** All notes as dots, [[links]] as lines. A click shows a note; "Open" opens it. */
export function GraphPane({ workspace, state }: { workspace: WorkspaceViewModel; state: WorkspaceState }) {
  const [onlyLinked, setOnlyLinked] = useState(false);
  const [tag, setTag] = useState<string | null>(null);
  const [picked, setPicked] = useState<string | null>(state.selectedId);
  const [zoom, setZoom] = useState(1);
  const graph = useMemo(() => layoutGraph(state.notes, onlyLinked, tag), [state.notes, onlyLinked, tag]);
  const tags = workspace.tags.slice(0, 6);
  const pickedNote = picked ? workspace.summaryOf(picked) : undefined;
  const neighbours = new Set(graph.edges.flatMap((e) => (e.from === picked ? [e.to] : e.to === picked ? [e.from] : [])));
  const nodeById = new Map(graph.nodes.map((n) => [n.id, n]));
  const box = { w: graph.width / zoom, h: graph.height / zoom };

  return (
    <section className="graph-pane" aria-label="Graph of linked notes">
      <header>
        <h2>Graph</h2>
        <div className="chips" role="group" aria-label="Show">
          <button aria-pressed={!onlyLinked} onClick={() => setOnlyLinked(false)}>
            All notes
          </button>
          <button aria-pressed={onlyLinked} onClick={() => setOnlyLinked(true)}>
            Only linked
          </button>
          {tags.map(({ tag: t }) => (
            <button key={t} aria-pressed={tag === t} onClick={() => setTag(tag === t ? null : t)}>
              #{t}
            </button>
          ))}
        </div>
        <button className="icon" aria-label="Close the graph" onClick={() => workspace.showView("note")}>
          <IconX size={18} stroke={1.75} aria-hidden />
        </button>
      </header>

      <div className="graph-canvas">
        {graph.nodes.length === 0 ? (
          <p className="muted placeholder-text">{onlyLinked ? "No links yet. Type [[ in a note to link another one." : "No notes yet."}</p>
        ) : (
          <svg
            viewBox={`${(graph.width - box.w) / 2} ${(graph.height - box.h) / 2} ${box.w} ${box.h}`}
            role="img"
            aria-label={`${plural(graph.nodes.length, "note")} and ${plural(graph.edges.length, "link")}`}
          >
            <g className="edges">
              {graph.edges.map((edge) => {
                const a = nodeById.get(edge.from);
                const b = nodeById.get(edge.to);
                if (!a || !b) return null;
                const strong = edge.from === picked || edge.to === picked;
                return <line key={`${edge.from}-${edge.to}`} x1={a.x} y1={a.y} x2={b.x} y2={b.y} className={strong ? "strong" : ""} />;
              })}
            </g>
            <g className="nodes">
              {graph.nodes.map((node) => {
                const kind = node.id === picked ? "picked" : neighbours.has(node.id) ? "near" : node.hasTodos ? "todo" : node.tagged ? "tagged" : "plain";
                const label = graph.nodes.length <= 40 || node.radius > 9 || node.id === picked || neighbours.has(node.id);
                return (
                  <g key={node.id} className={`node ${kind}`} transform={`translate(${node.x} ${node.y})`} onClick={() => setPicked(node.id)}>
                    {node.hasTodos && kind !== "picked" ? (
                      <rect x={-node.radius} y={-node.radius} width={node.radius * 2} height={node.radius * 2} rx={3} />
                    ) : (
                      <circle r={node.radius} />
                    )}
                    {label && (
                      <text y={node.radius + 14} textAnchor="middle">
                        {node.title.length > 28 ? `${node.title.slice(0, 27)}…` : node.title}
                      </text>
                    )}
                  </g>
                );
              })}
            </g>
          </svg>
        )}

        {pickedNote && (
          <div className="graph-card">
            <strong>{pickedNote.title || "Untitled"}</strong>
            {pickedNote.preview && <span className="muted">{pickedNote.preview.slice(0, 90)}</span>}
            <span className="muted small">
              {plural(neighbours.size, "link")} · edited {when(pickedNote.updated_ms)}
            </span>
            <button className="primary" onClick={() => void workspace.select(pickedNote.note_id)}>
              Open
            </button>
          </div>
        )}

        <div className="zoom">
          <button aria-label="Zoom in" onClick={() => setZoom(Math.min(3, zoom * 1.25))}>
            <IconPlus size={16} stroke={1.75} aria-hidden />
          </button>
          <button aria-label="Zoom out" onClick={() => setZoom(Math.max(0.5, zoom / 1.25))}>
            <IconMinus size={16} stroke={1.75} aria-hidden />
          </button>
        </div>
      </div>

      <footer className="status-bar">
        <span>
          {plural(graph.nodes.length, "note")} · {plural(graph.edges.length, "link")}
        </span>
        <span className="spacer" />
        <span>Square: has to-dos · Blue: tagged · Grey: neither</span>
      </footer>
    </section>
  );
}
