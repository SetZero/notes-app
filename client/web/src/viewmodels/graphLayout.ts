// The graph of notes and the [[links]] between them, laid out once per change.

import type { NoteSummary } from "../core";

export interface GraphNode {
  id: string;
  title: string;
  x: number;
  y: number;
  /** Grows with the number of links. */
  radius: number;
  tagged: boolean;
  hasTodos: boolean;
}

export interface GraphEdge {
  from: string;
  to: string;
}

export interface Graph {
  nodes: GraphNode[];
  edges: GraphEdge[];
  width: number;
  height: number;
}

/**
 * A simple force layout: linked notes pull together, all notes push apart,
 * and a weak pull keeps everything near the middle. Deterministic, so the
 * same notes always land in the same places.
 */
export function layoutGraph(notes: NoteSummary[], onlyLinked: boolean, tag: string | null): Graph {
  const width = 1000;
  const height = 800;
  const byTitle = new Map<string, string>();
  for (const note of notes) {
    const key = note.title.trim().toLowerCase();
    if (key && !byTitle.has(key)) byTitle.set(key, note.note_id);
  }

  const edges: GraphEdge[] = [];
  const seen = new Set<string>();
  for (const note of notes) {
    for (const link of note.links) {
      const to = byTitle.get(link.trim().toLowerCase());
      if (!to || to === note.note_id) continue;
      const key = [note.note_id, to].sort().join(" ");
      if (seen.has(key)) continue;
      seen.add(key);
      edges.push({ from: note.note_id, to });
    }
  }

  const degree = new Map<string, number>();
  for (const edge of edges) {
    degree.set(edge.from, (degree.get(edge.from) ?? 0) + 1);
    degree.set(edge.to, (degree.get(edge.to) ?? 0) + 1);
  }
  const wanted = tag?.toLowerCase() ?? null;
  const kept = notes.filter(
    (n) => (!onlyLinked || (degree.get(n.note_id) ?? 0) > 0) && (wanted === null || n.tags.some((t) => t.toLowerCase() === wanted)),
  );
  const keptIds = new Set(kept.map((n) => n.note_id));
  const keptEdges = edges.filter((e) => keptIds.has(e.from) && keptIds.has(e.to));

  // Start on a spiral, so that the layout does not depend on randomness.
  const nodes: GraphNode[] = kept.map((note, i) => {
    const angle = i * 2.399963;
    const r = 30 * Math.sqrt(i + 1);
    return {
      id: note.note_id,
      title: note.title || "Untitled",
      x: width / 2 + r * Math.cos(angle),
      y: height / 2 + r * Math.sin(angle),
      radius: 6 + Math.min(10, 2 * (degree.get(note.note_id) ?? 0)),
      tagged: note.tags.length > 0,
      hasTodos: note.todos > 0,
    };
  });
  const index = new Map(nodes.map((n, i) => [n.id, i]));

  const iterations = nodes.length > 300 ? 120 : 260;
  for (let step = 0; step < iterations; step += 1) {
    const cooling = 1 - step / iterations;
    const fx = new Float64Array(nodes.length);
    const fy = new Float64Array(nodes.length);
    for (let i = 0; i < nodes.length; i += 1) {
      const a = nodes[i]!;
      for (let j = i + 1; j < nodes.length; j += 1) {
        const b = nodes[j]!;
        const dx = a.x - b.x;
        const dy = a.y - b.y;
        const d2 = Math.max(dx * dx + dy * dy, 25);
        const push = 2400 / d2;
        fx[i]! += dx * push;
        fy[i]! += dy * push;
        fx[j]! -= dx * push;
        fy[j]! -= dy * push;
      }
    }
    for (const edge of keptEdges) {
      const i = index.get(edge.from)!;
      const j = index.get(edge.to)!;
      const a = nodes[i]!;
      const b = nodes[j]!;
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const d = Math.max(Math.sqrt(dx * dx + dy * dy), 1);
      const pull = (d - 90) * 0.04;
      fx[i]! += (dx / d) * pull * d * 0.05;
      fy[i]! += (dy / d) * pull * d * 0.05;
      fx[j]! -= (dx / d) * pull * d * 0.05;
      fy[j]! -= (dy / d) * pull * d * 0.05;
    }
    for (let i = 0; i < nodes.length; i += 1) {
      const node = nodes[i]!;
      fx[i]! += (width / 2 - node.x) * 0.012;
      fy[i]! += (height / 2 - node.y) * 0.012;
      const limit = 18 * cooling + 1;
      node.x += Math.max(-limit, Math.min(limit, fx[i]!));
      node.y += Math.max(-limit, Math.min(limit, fy[i]!));
    }
  }

  // Fit into the box with a margin for the labels.
  if (nodes.length > 0) {
    const xs = nodes.map((n) => n.x);
    const ys = nodes.map((n) => n.y);
    const [minX, maxX, minY, maxY] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
    const scale = Math.min((width - 160) / Math.max(maxX - minX, 1), (height - 120) / Math.max(maxY - minY, 1), 1.6);
    for (const node of nodes) {
      node.x = width / 2 + (node.x - (minX + maxX) / 2) * scale;
      node.y = height / 2 + (node.y - (minY + maxY) / 2) * scale;
    }
  }
  return { nodes, edges: keptEdges, width, height };
}
