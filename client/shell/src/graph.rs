//! The graph of notes and the [[links]] between them: the same deterministic
//! force layout as the web app (client/web/src/viewmodels/graphLayout.ts),
//! so a note lands in the same place on every device.

use std::collections::{HashMap, HashSet};

use crate::model::NoteMeta;

pub const WIDTH: f64 = 1000.0;
pub const HEIGHT: f64 = 800.0;

#[derive(Clone, Debug, PartialEq)]
pub struct GraphNode {
    pub id: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    /// Grows with the number of links.
    pub radius: f64,
    pub tagged: bool,
    pub has_todos: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// A simple force layout: linked notes pull together, all notes push apart,
/// and a weak pull keeps everything near the middle.
pub fn layout(notes: &[NoteMeta], only_linked: bool, tag: Option<&str>) -> Graph {
    let mut by_title: HashMap<String, &str> = HashMap::new();
    for note in notes {
        let key = note.title.trim().to_lowercase();
        if !key.is_empty() {
            by_title.entry(key).or_insert(note.note_id.as_str());
        }
    }
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for note in notes {
        for link in &note.links {
            let Some(&to) = by_title.get(&link.trim().to_lowercase()) else {
                continue;
            };
            if to == note.note_id {
                continue;
            }
            let key = if note.note_id.as_str() < to {
                (note.note_id.clone(), to.to_string())
            } else {
                (to.to_string(), note.note_id.clone())
            };
            if seen.insert(key) {
                edges.push(GraphEdge {
                    from: note.note_id.clone(),
                    to: to.to_string(),
                });
            }
        }
    }
    let mut degree: HashMap<&str, usize> = HashMap::new();
    for edge in &edges {
        *degree.entry(edge.from.as_str()).or_insert(0) += 1;
        *degree.entry(edge.to.as_str()).or_insert(0) += 1;
    }
    let wanted = tag.map(str::to_lowercase);
    let kept: Vec<&NoteMeta> = notes
        .iter()
        .filter(|n| !only_linked || degree.get(n.note_id.as_str()).copied().unwrap_or(0) > 0)
        .filter(|n| {
            wanted
                .as_ref()
                .is_none_or(|w| n.tags.iter().any(|t| t.to_lowercase() == *w))
        })
        .collect();
    let kept_ids: HashSet<&str> = kept.iter().map(|n| n.note_id.as_str()).collect();
    let kept_edges: Vec<GraphEdge> = edges
        .iter()
        .filter(|e| kept_ids.contains(e.from.as_str()) && kept_ids.contains(e.to.as_str()))
        .cloned()
        .collect();

    // Start on a spiral, so that the layout does not depend on randomness.
    let mut nodes: Vec<GraphNode> = kept
        .iter()
        .enumerate()
        .map(|(i, note)| {
            let angle = i as f64 * 2.399963;
            let r = 30.0 * ((i + 1) as f64).sqrt();
            let d = degree.get(note.note_id.as_str()).copied().unwrap_or(0) as f64;
            GraphNode {
                id: note.note_id.clone(),
                title: if note.title.is_empty() {
                    "Untitled".into()
                } else {
                    note.title.clone()
                },
                x: WIDTH / 2.0 + r * angle.cos(),
                y: HEIGHT / 2.0 + r * angle.sin(),
                radius: 6.0 + (2.0 * d).min(10.0),
                tagged: !note.tags.is_empty(),
                has_todos: note.todos > 0,
            }
        })
        .collect();
    let index: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let pairs: Vec<(usize, usize)> = kept_edges
        .iter()
        .filter_map(|e| Some((*index.get(e.from.as_str())?, *index.get(e.to.as_str())?)))
        .collect();
    drop(index);
    let iterations = if nodes.len() > 300 { 120 } else { 260 };
    let count = nodes.len();
    for step in 0..iterations {
        let cooling = 1.0 - step as f64 / iterations as f64;
        let mut fx = vec![0.0; count];
        let mut fy = vec![0.0; count];
        for i in 0..count {
            for j in i + 1..count {
                let dx = nodes[i].x - nodes[j].x;
                let dy = nodes[i].y - nodes[j].y;
                let d2 = (dx * dx + dy * dy).max(25.0);
                let push = 2400.0 / d2;
                fx[i] += dx * push;
                fy[i] += dy * push;
                fx[j] -= dx * push;
                fy[j] -= dy * push;
            }
        }
        for &(i, j) in &pairs {
            let dx = nodes[j].x - nodes[i].x;
            let dy = nodes[j].y - nodes[i].y;
            let d = (dx * dx + dy * dy).sqrt().max(1.0);
            let pull = (d - 90.0) * 0.04;
            fx[i] += (dx / d) * pull * d * 0.05;
            fy[i] += (dy / d) * pull * d * 0.05;
            fx[j] -= (dx / d) * pull * d * 0.05;
            fy[j] -= (dy / d) * pull * d * 0.05;
        }
        for (i, node) in nodes.iter_mut().enumerate() {
            fx[i] += (WIDTH / 2.0 - node.x) * 0.012;
            fy[i] += (HEIGHT / 2.0 - node.y) * 0.012;
            let limit = 18.0 * cooling + 1.0;
            node.x += fx[i].clamp(-limit, limit);
            node.y += fy[i].clamp(-limit, limit);
        }
    }
    // Fit into the box with a margin for the labels.
    if !nodes.is_empty() {
        let min_x = nodes.iter().map(|n| n.x).fold(f64::INFINITY, f64::min);
        let max_x = nodes.iter().map(|n| n.x).fold(f64::NEG_INFINITY, f64::max);
        let min_y = nodes.iter().map(|n| n.y).fold(f64::INFINITY, f64::min);
        let max_y = nodes.iter().map(|n| n.y).fold(f64::NEG_INFINITY, f64::max);
        let scale = ((WIDTH - 160.0) / (max_x - min_x).max(1.0))
            .min((HEIGHT - 120.0) / (max_y - min_y).max(1.0))
            .min(1.6);
        for node in &mut nodes {
            node.x = WIDTH / 2.0 + (node.x - (min_x + max_x) / 2.0) * scale;
            node.y = HEIGHT / 2.0 + (node.y - (min_y + max_y) / 2.0) * scale;
        }
    }
    Graph {
        nodes,
        edges: kept_edges,
    }
}

/// SVG path commands for these edges ("M x y L x y …").
pub fn edge_path(graph: &Graph, edges: &[&GraphEdge]) -> String {
    let at: HashMap<&str, &GraphNode> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut path = String::new();
    for edge in edges {
        if let (Some(a), Some(b)) = (at.get(edge.from.as_str()), at.get(edge.to.as_str())) {
            path.push_str(&format!("M {:.1} {:.1} L {:.1} {:.1} ", a.x, a.y, b.x, b.y));
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, title: &str, links: &[&str], tags: &[&str]) -> NoteMeta {
        NoteMeta {
            note_id: id.into(),
            title: title.into(),
            links: links.iter().map(|l| l.to_string()).collect(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..NoteMeta::default()
        }
    }

    #[test]
    fn links_become_edges_once_and_layout_is_deterministic() {
        let notes = [
            note("a", "Trip", &["Ryokan", "ryokan", "Missing"], &["travel"]),
            note("b", "Ryokan", &["Trip"], &[]),
            note("c", "Alone", &[], &[]),
        ];
        let graph = layout(&notes, false, None);
        assert_eq!(graph.nodes.len(), 3);
        assert_eq!(
            graph.edges,
            [GraphEdge {
                from: "a".into(),
                to: "b".into()
            }]
        );
        assert_eq!(graph.nodes, layout(&notes, false, None).nodes);
        for node in &graph.nodes {
            assert!((0.0..=WIDTH).contains(&node.x) && (0.0..=HEIGHT).contains(&node.y));
        }
        assert_eq!(graph.nodes[0].radius, 8.0);
        assert_eq!(layout(&notes, true, None).nodes.len(), 2);
        assert_eq!(layout(&notes, false, Some("TRAVEL")).nodes.len(), 1);
        assert!(edge_path(&graph, &graph.edges.iter().collect::<Vec<_>>()).starts_with("M "));
    }
}
