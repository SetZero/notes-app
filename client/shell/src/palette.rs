//! The command palette (Ctrl+K): jump to a note, folder or tag, or run a
//! command. Mirrors the web app's PaletteViewModel.

use crate::model::{folder_tree, tag_counts, NoteMeta};

const MAX_NOTES: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Note(String),
    Folder(String),
    Tag(String),
    NewNote,
    Graph,
    AllNotes,
    Pinned,
    Theme,
    Dialog(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub group: &'static str,
    pub label: String,
    pub detail: String,
    pub keys: &'static str,
    pub action: Action,
}

fn count(n: usize) -> String {
    if n == 1 {
        "1 note".into()
    } else {
        format!("{n} notes")
    }
}

/// The entries for `query`. `found` is what the core's search found for it
/// (note ids, most recently changed first); `night` names the theme switch.
pub fn find(notes: &[NoteMeta], query: &str, found: &[String], night: bool) -> Vec<Entry> {
    let q = query.trim().to_lowercase();
    let mut entries = Vec::new();

    // Notes: by title first, then by text, as the core finds them.
    let ids: Vec<&str> = if q.is_empty() {
        notes.iter().map(|n| n.note_id.as_str()).collect()
    } else {
        found.iter().map(String::as_str).collect()
    };
    let by_id = |id: &str| notes.iter().find(|n| n.note_id == id);
    let titled: Vec<&str> = ids
        .iter()
        .copied()
        .filter(|id| by_id(id).is_some_and(|n| n.title.to_lowercase().contains(&q)))
        .collect();
    let rest = ids.iter().copied().filter(|id| !titled.contains(id));
    for id in titled.iter().copied().chain(rest).take(MAX_NOTES) {
        let Some(note) = by_id(id) else {
            continue;
        };
        let place = if note.folder.is_empty() {
            "No folder".to_string()
        } else {
            note.folder.split('/').collect::<Vec<_>>().join(" / ")
        };
        let detail = if titled.contains(&id) || q.is_empty() {
            place
        } else {
            let preview: String = note.preview.chars().take(60).collect();
            format!("{place} · \u{201c}{preview}\u{201d}")
        };
        entries.push(Entry {
            group: "Notes",
            label: if note.title.is_empty() {
                "Untitled".into()
            } else {
                note.title.clone()
            },
            detail,
            keys: "",
            action: Action::Note(note.note_id.clone()),
        });
    }

    for folder in folder_tree(notes)
        .into_iter()
        .filter(|f| q.is_empty() || f.path.to_lowercase().contains(&q))
        .take(4)
    {
        entries.push(Entry {
            group: "Folders and tags",
            label: folder.path.split('/').collect::<Vec<_>>().join(" / "),
            detail: count(folder.count),
            keys: "",
            action: Action::Folder(folder.path),
        });
    }
    let tag_query = q.trim_start_matches('#');
    for (tag, n) in tag_counts(notes)
        .into_iter()
        .filter(|(t, _)| q.is_empty() || t.to_lowercase().contains(tag_query))
        .take(4)
    {
        entries.push(Entry {
            group: "Folders and tags",
            label: format!("#{tag}"),
            detail: count(n),
            keys: "",
            action: Action::Tag(tag),
        });
    }

    let theme = if night {
        "Switch to the day theme"
    } else {
        "Switch to the night theme"
    };
    let commands: [(&str, &'static str, Action); 8] = [
        ("New note", "Alt N", Action::NewNote),
        ("Show the graph of linked notes", "", Action::Graph),
        ("Show all notes", "", Action::AllNotes),
        ("Show pinned notes", "", Action::Pinned),
        (theme, "", Action::Theme),
        ("Add a device", "", Action::Dialog("add-device")),
        ("Devices", "", Action::Dialog("devices")),
        ("Recovery kit", "", Action::Dialog("recovery")),
    ];
    for (label, keys, action) in commands {
        if q.is_empty() || label.to_lowercase().contains(&q) {
            entries.push(Entry {
                group: "Commands",
                label: label.into(),
                detail: String::new(),
                keys,
                action,
            });
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, title: &str, folder: &str, preview: &str, tags: &[&str]) -> NoteMeta {
        NoteMeta {
            note_id: id.into(),
            title: title.into(),
            folder: folder.into(),
            preview: preview.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..NoteMeta::default()
        }
    }

    #[test]
    fn groups_and_order() {
        let notes = [
            note("a", "Trip to Kyoto", "Travel/Kyoto", "temples", &["travel"]),
            note("b", "Packing", "", "kyoto rail pass", &[]),
        ];
        let all = find(&notes, "", &[], false);
        let groups: Vec<&str> = all.iter().map(|e| e.group).collect();
        assert_eq!(&groups[..2], ["Notes", "Notes"]);
        assert!(all.iter().any(|e| e.label == "Travel / Kyoto"));
        assert!(all.iter().any(|e| e.label == "#travel"));
        assert_eq!(all.last().map(|e| e.label.as_str()), Some("Recovery kit"));

        // Title matches before text matches; text matches show the preview.
        let found = vec!["b".to_string(), "a".to_string()];
        let kyoto = find(&notes, "kyoto", &found, true);
        assert_eq!(kyoto[0].action, Action::Note("a".into()));
        assert_eq!(
            kyoto[1].detail,
            "No folder · \u{201c}kyoto rail pass\u{201d}"
        );
        assert!(kyoto
            .iter()
            .any(|e| e.action == Action::Folder("Travel/Kyoto".into())));

        let theme = find(&notes, "theme", &[], true);
        assert_eq!(theme.len(), 1);
        assert_eq!(theme[0].label, "Switch to the day theme");
        assert_eq!(find(&notes, "#trav", &[], false)[0].label, "#travel");
    }
}
