//! View logic that needs neither the core nor the window: what the lists
//! show, how text fields are read back, what the sync pill says. Mirrors
//! the web app's WorkspaceViewModel, EditorViewModel and views/format.ts.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use notes_core::{BlockView, NoteSummary};

/// The part of a note summary the lists show.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct NoteMeta {
    pub note_id: String,
    pub title: String,
    pub folder: String,
    pub preview: String,
    pub updated_ms: i64,
    pub tags: Vec<String>,
    pub pinned: bool,
    /// Titles this note links to with [[Title]].
    pub links: Vec<String>,
    pub todos: usize,
    pub todos_done: usize,
    pub attachments: usize,
}

impl From<NoteSummary> for NoteMeta {
    fn from(note: NoteSummary) -> Self {
        Self {
            note_id: note.note_id,
            title: note.title,
            folder: note.folder,
            preview: note.preview,
            updated_ms: note.updated_ms,
            tags: note.tags,
            pinned: note.pinned,
            links: note.links,
            todos: note.todos,
            todos_done: note.todos_done,
            attachments: note.attachments,
        }
    }
}

/// Which notes the list shows (the web app's "scope").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Pinned,
    /// A folder and its subfolders.
    Folder(String),
    Tag(String),
}

impl Filter {
    pub fn matches(&self, note: &NoteMeta) -> bool {
        match self {
            Filter::All => true,
            Filter::Pinned => note.pinned,
            Filter::Folder(folder) => in_folder(&note.folder, folder),
            Filter::Tag(tag) => note.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)),
        }
    }

    /// Whether the scope still makes sense; a folder or tag disappears with its last note.
    pub fn exists(&self, notes: &[NoteMeta]) -> bool {
        match self {
            Filter::All | Filter::Pinned => true,
            _ => notes.iter().any(|n| self.matches(n)),
        }
    }

    pub fn title(&self) -> String {
        match self {
            Filter::All => "All notes".into(),
            Filter::Pinned => "Pinned".into(),
            Filter::Folder(folder) => folder.rsplit('/').next().unwrap_or(folder).to_string(),
            Filter::Tag(tag) => format!("#{tag}"),
        }
    }

    /// The kind and value the sidebar uses to highlight the current entry.
    pub fn key(&self) -> (&'static str, &str) {
        match self {
            Filter::All => ("all", ""),
            Filter::Pinned => ("pinned", ""),
            Filter::Folder(folder) => ("folder", folder),
            Filter::Tag(tag) => ("tag", tag),
        }
    }

    /// The folder a new note goes into.
    pub fn folder_for_new_note(&self) -> &str {
        match self {
            Filter::Folder(folder) => folder,
            _ => "",
        }
    }
}

/// The chips above the list: show only notes with to-dos, files or links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListFilter {
    All,
    Todos,
    Files,
    Links,
}

impl ListFilter {
    pub fn parse(name: &str) -> Self {
        match name {
            "todos" => Self::Todos,
            "files" => Self::Files,
            "links" => Self::Links,
            _ => Self::All,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Todos => "todos",
            Self::Files => "files",
            Self::Links => "links",
        }
    }

    pub fn matches(self, note: &NoteMeta) -> bool {
        match self {
            Self::All => true,
            Self::Todos => note.todos > 0,
            Self::Files => note.attachments > 0,
            Self::Links => !note.links.is_empty(),
        }
    }
}

fn in_folder(note_folder: &str, folder: &str) -> bool {
    note_folder == folder
        || note_folder
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// A folder in the sidebar tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderEntry {
    pub path: String,
    pub name: String,
    pub depth: usize,
    /// Notes in the folder and below it.
    pub count: usize,
    pub has_children: bool,
}

/// Every folder that has a note in it or below it, each right before its
/// subfolders. Folders are not stored on their own.
pub fn folder_tree(notes: &[NoteMeta]) -> Vec<FolderEntry> {
    // Keyed by the parts, so "A/B" sorts right after "A" and before "A B".
    let mut counts: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    for note in notes {
        if note.folder.is_empty() {
            continue;
        }
        let parts: Vec<String> = note.folder.split('/').map(str::to_string).collect();
        for depth in 1..=parts.len() {
            *counts.entry(parts[..depth].to_vec()).or_insert(0) += 1;
        }
    }
    let keys: Vec<Vec<String>> = counts.keys().cloned().collect();
    counts
        .into_iter()
        .map(|(parts, count)| FolderEntry {
            path: parts.join("/"),
            name: parts.last().cloned().unwrap_or_default(),
            depth: parts.len() - 1,
            count,
            has_children: keys
                .iter()
                .any(|k| k.len() == parts.len() + 1 && k.starts_with(&parts)),
        })
        .collect()
}

/// The folders the sidebar shows: none below a collapsed one.
pub fn shown_folders(tree: Vec<FolderEntry>, collapsed: &BTreeSet<String>) -> Vec<FolderEntry> {
    tree.into_iter()
        .filter(|f| {
            !collapsed.iter().any(|c| {
                f.path
                    .strip_prefix(c.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
            })
        })
        .collect()
}

/// Every tag with the number of notes that have it, by name.
pub fn tag_counts(notes: &[NoteMeta]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for note in notes {
        let unique: BTreeSet<&String> = note.tags.iter().collect();
        for tag in unique {
            *counts.entry(tag.clone()).or_insert(0) += 1;
        }
    }
    let mut tags: Vec<(String, usize)> = counts.into_iter().collect();
    tags.sort_by_cached_key(|(name, _)| (name.to_lowercase(), name.clone()));
    tags
}

/// The notes the list shows: in the scope, through the chip filter and,
/// when there is a search, found by it. Pinned notes first; otherwise the
/// order of `notes` (most recently changed first) stays.
pub fn visible_notes(
    notes: &[NoteMeta],
    filter: &Filter,
    chips: ListFilter,
    found: Option<&HashSet<String>>,
) -> Vec<NoteMeta> {
    let mut visible: Vec<NoteMeta> = notes
        .iter()
        .filter(|n| filter.matches(n) && chips.matches(n))
        .filter(|n| found.is_none_or(|ids| ids.contains(&n.note_id)))
        .cloned()
        .collect();
    visible.sort_by_key(|n| !n.pinned);
    visible
}

/// Notes that link to the note with `title`.
pub fn backlinks<'a>(notes: &'a [NoteMeta], note_id: &str, title: &str) -> Vec<&'a NoteMeta> {
    let title = title.trim().to_lowercase();
    if title.is_empty() {
        return Vec::new();
    }
    notes
        .iter()
        .filter(|n| {
            n.note_id != note_id && n.links.iter().any(|l| l.trim().to_lowercase() == title)
        })
        .collect()
}

/// The note with this title (ignoring case), for following a link.
pub fn find_by_title<'a>(notes: &'a [NoteMeta], title: &str) -> Option<&'a NoteMeta> {
    let key = title.trim().to_lowercase();
    notes.iter().find(|n| n.title.trim().to_lowercase() == key)
}

/// The titles a note links to with [[Title]], in order, each once.
pub fn link_targets(blocks: &[BlockView]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for block in blocks {
        if block.kind == "attachment" || block.kind == "code" {
            continue;
        }
        let mut rest = block.text.as_str();
        while let Some(start) = rest.find("[[") {
            let after = &rest[start + 2..];
            let Some(end) = after.find("]]") else {
                break;
            };
            let target = after[..end].trim();
            if !target.is_empty()
                && !target.contains(['[', ']', '\n'])
                && !found.iter().any(|f| f.eq_ignore_ascii_case(target))
            {
                found.push(target.to_string());
            }
            rest = &after[end + 2..];
        }
    }
    found
}

/// Words in the title and the text blocks.
pub fn word_count(title: &str, blocks: &[BlockView]) -> usize {
    title.split_whitespace().count()
        + blocks
            .iter()
            .filter(|b| b.kind != "attachment")
            .map(|b| b.text.split_whitespace().count())
            .sum::<usize>()
}

pub fn plural(count: usize, one: &str) -> String {
    if count == 1 {
        format!("{count} {one}")
    } else {
        format!("{count} {one}s")
    }
}

/// "idea, #travel, idea" as typed: ["idea", "travel"].
pub fn parse_tags(typed: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in typed.split([',', ' ']) {
        let tag = tag.trim().trim_start_matches('#').trim();
        if !tag.is_empty() && !tags.iter().any(|t| t == tag) {
            tags.push(tag.to_string());
        }
    }
    tags
}

/// "Work / Plans/ " as typed, as the core wants it: "Work/Plans".
pub fn clean_folder(typed: &str) -> String {
    typed
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// The server and the pairing secret in a link from another device:
/// `<origin><path>#join=<secret>`, the web app's format.
pub fn parse_pairing_link(link: &str) -> Option<(String, String)> {
    let link = link.trim();
    let (address, fragment) = link.split_once('#')?;
    let secret = fragment
        .split('&')
        .find_map(|pair| pair.strip_prefix("join="))?
        .trim();
    if secret.is_empty() {
        return None;
    }
    let scheme_end = address.find("://")? + 3;
    let host_len = address[scheme_end..]
        .find(['/', '?'])
        .unwrap_or(address.len() - scheme_end);
    if host_len == 0 {
        return None;
    }
    let origin = &address[..scheme_end + host_len];
    Some((origin.to_string(), secret.to_string()))
}

/// How sync is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncPhase {
    Idle,
    Syncing,
    Offline,
    Error,
    Revoked,
}

/// The text of the sync pill and its tone ("ok", "busy" or "warn").
pub fn sync_label(phase: SyncPhase, pending: usize) -> (String, &'static str) {
    match phase {
        SyncPhase::Syncing => ("Syncing…".into(), "busy"),
        SyncPhase::Offline if pending > 0 => (format!("Offline · {pending} to send"), "busy"),
        SyncPhase::Offline => ("Offline".into(), "busy"),
        SyncPhase::Error => ("Sync problem".into(), "warn"),
        SyncPhase::Revoked => ("Device removed".into(), "warn"),
        SyncPhase::Idle if pending > 0 => (format!("{pending} to send"), "busy"),
        SyncPhase::Idle => ("Synced".into(), "ok"),
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// When a note changed, as the web app shows it: the time for today
/// ("6:04 PM"), the day otherwise ("Nov 25", with the year if not this
/// year). `offset_minutes` is the local time zone's offset from UTC.
pub fn when(updated_ms: i64, now_ms: i64, offset_minutes: i32) -> String {
    if updated_ms <= 0 {
        return String::new();
    }
    let offset = i64::from(offset_minutes) * 60_000;
    let local = updated_ms + offset;
    let (year, month, day) = civil(local.div_euclid(86_400_000));
    let today = civil((now_ms + offset).div_euclid(86_400_000));
    if (year, month, day) == today {
        let minutes = local.rem_euclid(86_400_000) / 60_000;
        let (hour, minute) = (minutes / 60, minutes % 60);
        let half = if hour < 12 { "AM" } else { "PM" };
        let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
        format!("{hour12}:{minute:02} {half}")
    } else if year == today.0 {
        format!("{} {day}", MONTHS[(month - 1) as usize])
    } else {
        format!("{} {day}, {year}", MONTHS[(month - 1) as usize])
    }
}

/// The title of a day's journal note, e.g. "Thu 26 Nov" (local time).
pub fn day_title(now_ms: i64, offset_minutes: i32) -> String {
    let days = (now_ms + i64::from(offset_minutes) * 60_000).div_euclid(86_400_000);
    // 1 January 1970 was a Thursday.
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let (_, month, day) = civil(days);
    format!(
        "{} {day} {}",
        WEEKDAYS[days.rem_euclid(7) as usize],
        MONTHS[(month - 1) as usize]
    )
}

/// Year, month and day of a day number since 1970 (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// What stands in front of each block: "•" for bullets, "1.", "2.", … for a
/// run of numbered items, nothing for the rest.
pub fn block_markers<'a>(kinds: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut number = 0;
    kinds
        .into_iter()
        .map(|kind| match kind {
            "bullet" => {
                number = 0;
                "•".to_string()
            }
            "numbered" => {
                number += 1;
                format!("{number}.")
            }
            _ => {
                number = 0;
                String::new()
            }
        })
        .collect()
}

/// The calendar day of a server timestamp, e.g. "2026-11-26T10:00:00Z" → "2026-11-26".
pub fn day_of(timestamp: &str) -> &str {
    timestamp.get(..10).unwrap_or(timestamp)
}

/// The largest char boundary at or below `offset`.
pub fn floor_char_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// A markdown-style prefix typed at the start of a paragraph: the kind it
/// stands for and the text without it.
pub fn shortcut(text: &str) -> Option<(&'static str, &str)> {
    let heading = text.trim_start_matches('#');
    if (1..=3).contains(&(text.len() - heading.len())) {
        if let Some(rest) = heading.strip_prefix(' ') {
            return Some(("heading", rest));
        }
    }
    let todo = text.strip_prefix("- ").unwrap_or(text);
    for prefix in ["[] ", "[ ] "] {
        if let Some(rest) = todo.strip_prefix(prefix) {
            return Some(("todo", rest));
        }
    }
    if let Some(rest) = text.strip_prefix("```") {
        return Some(("code", rest));
    }
    for (prefix, kind) in [
        ("- ", "bullet"),
        ("* ", "bullet"),
        ("1. ", "numbered"),
        ("1) ", "numbered"),
        ("> ", "quote"),
        ("! ", "callout"),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return Some((kind, rest));
        }
    }
    None
}

/// An entry of the slash menu (SLASH_ITEMS in the web app).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlashItem {
    pub kind: &'static str,
    pub label: &'static str,
    pub keywords: &'static str,
    pub hint: &'static str,
}

pub const SLASH_ITEMS: [SlashItem; 8] = [
    SlashItem {
        kind: "paragraph",
        label: "Text",
        keywords: "text paragraph plain",
        hint: "",
    },
    SlashItem {
        kind: "heading",
        label: "Heading",
        keywords: "heading title h1 h2",
        hint: "#",
    },
    SlashItem {
        kind: "todo",
        label: "To-do",
        keywords: "todo task check box list",
        hint: "[]",
    },
    SlashItem {
        kind: "bullet",
        label: "Bulleted list",
        keywords: "bullet list unordered",
        hint: "-",
    },
    SlashItem {
        kind: "numbered",
        label: "Numbered list",
        keywords: "numbered ordered list 1",
        hint: "1.",
    },
    SlashItem {
        kind: "quote",
        label: "Quote",
        keywords: "quote blockquote citation",
        hint: ">",
    },
    SlashItem {
        kind: "callout",
        label: "Callout",
        keywords: "callout note info box",
        hint: "!",
    },
    SlashItem {
        kind: "code",
        label: "Code",
        keywords: "code snippet mono",
        hint: "```",
    },
];

/// The slash menu for a block's text: "/" plus a filter, nothing else.
pub fn slash_items(text: &str) -> Option<Vec<SlashItem>> {
    let filter = text.strip_prefix('/')?;
    if filter.contains(|c: char| c.is_whitespace() || c == '/') {
        return None;
    }
    let filter = filter.to_lowercase();
    let items: Vec<SlashItem> = SLASH_ITEMS
        .iter()
        .filter(|i| i.label.to_lowercase().contains(&filter) || i.keywords.contains(&filter))
        .copied()
        .collect();
    (!items.is_empty()).then_some(items)
}

/// "[[" followed by part of a title right before the caret: where the typed
/// part starts (a byte offset) and the titles to offer. A title that does
/// not exist yet is offered too; the note is created when the link is opened.
pub fn link_suggestions<'a>(
    text: &str,
    caret: usize,
    titles: impl IntoIterator<Item = &'a str>,
    own_title: &str,
) -> Option<(usize, Vec<String>)> {
    let before = &text[..floor_char_boundary(text, caret)];
    let open = before.rfind("[[")?;
    let partial = &before[open + 2..];
    if partial.contains(['[', ']', '\n']) {
        return None;
    }
    let typed = partial.trim();
    let query = typed.to_lowercase();
    let own = own_title.trim().to_lowercase();
    let mut seen: HashSet<String> = HashSet::new();
    let mut offered: Vec<String> = Vec::new();
    for title in titles {
        let key = title.trim().to_lowercase();
        if key.is_empty() || key == own || seen.contains(&key) || !key.contains(&query) {
            continue;
        }
        seen.insert(key);
        if offered.len() < 8 {
            offered.push(title.trim().to_string());
        }
    }
    if !query.is_empty() && !seen.contains(&query) && query != own {
        offered.push(typed.to_string());
    }
    (!offered.is_empty()).then_some((open + 2, offered))
}

/// The text after picking `title` for the link typed from `start` to `end`:
/// "[[Title]]", reusing a "]]" already typed after the caret. Also returns
/// where the caret goes.
pub fn complete_link(text: &str, start: usize, end: usize, title: &str) -> (String, usize) {
    let start = floor_char_boundary(text, start);
    let end = floor_char_boundary(text, end.max(start));
    let mut rest = &text[end..];
    if let Some(close) = rest.find("]]") {
        if !rest[..close].contains(['[', ']', '\n']) {
            rest = &rest[close + 2..];
        }
    }
    let completed = format!("{}{}]]{}", &text[..start], title, rest);
    (completed, start + title.len() + 2)
}

/// "512 B", "12 KB", "1.5 MB", as the web app writes file sizes.
pub fn readable_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round())
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// The media type of a file by its name, for the core (which decides how it
/// is shown from it). Unknown types are a plain download.
pub fn mime_for(name: &str) -> &'static str {
    let extension = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "txt" | "md" => "text/plain",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, folder: &str, tags: &[&str], pinned: bool) -> NoteMeta {
        NoteMeta {
            note_id: id.into(),
            title: id.into(),
            folder: folder.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            pinned,
            ..NoteMeta::default()
        }
    }

    fn block(kind: &str, text: &str) -> BlockView {
        BlockView {
            block_id: String::new(),
            kind: kind.into(),
            text: text.into(),
            attrs: BTreeMap::new(),
        }
    }

    #[test]
    fn folders_form_a_tree_with_counts() {
        let notes = [
            note("a", "Work/Plans", &[], false),
            note("b", "Work", &[], false),
            note("c", "Work B", &[], false),
            note("d", "", &[], false),
            note("e", "Home/Garden/Beds", &[], false),
        ];
        let tree = folder_tree(&notes);
        let paths: Vec<(&str, usize, usize, bool)> = tree
            .iter()
            .map(|f| (f.path.as_str(), f.depth, f.count, f.has_children))
            .collect();
        assert_eq!(
            paths,
            [
                ("Home", 0, 1, true),
                ("Home/Garden", 1, 1, true),
                ("Home/Garden/Beds", 2, 1, false),
                ("Work", 0, 2, true),
                ("Work/Plans", 1, 1, false),
                ("Work B", 0, 1, false),
            ]
        );
        assert_eq!(tree[2].name, "Beds");
        let collapsed: BTreeSet<String> = ["Home".to_string()].into();
        let shown: Vec<String> = shown_folders(tree, &collapsed)
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(shown, ["Home", "Work", "Work/Plans", "Work B"]);
    }

    #[test]
    fn folder_filter_includes_subfolders_only() {
        let filter = Filter::Folder("Work".into());
        assert!(filter.matches(&note("a", "Work", &[], false)));
        assert!(filter.matches(&note("a", "Work/Plans", &[], false)));
        assert!(!filter.matches(&note("a", "Workshop", &[], false)));
        assert!(!filter.matches(&note("a", "", &[], false)));
    }

    #[test]
    fn tags_are_counted_once_per_note_and_sorted() {
        let notes = [
            note("a", "", &["travel", "Idea", "travel"], false),
            note("b", "", &["idea"], false),
        ];
        assert_eq!(
            tag_counts(&notes),
            [
                ("Idea".to_string(), 1),
                ("idea".to_string(), 1),
                ("travel".to_string(), 1)
            ]
        );
    }

    #[test]
    fn pinned_notes_come_first_and_chips_filter() {
        let mut notes = vec![
            note("a", "", &[], false),
            note("b", "", &["x"], true),
            note("c", "", &[], false),
            note("d", "", &["x"], true),
        ];
        notes[2].todos = 2;
        notes[3].links = vec!["a".into()];
        let ids = |list: Vec<NoteMeta>| list.into_iter().map(|n| n.note_id).collect::<Vec<_>>();
        assert_eq!(
            ids(visible_notes(&notes, &Filter::All, ListFilter::All, None)),
            ["b", "d", "a", "c"]
        );
        assert_eq!(
            ids(visible_notes(
                &notes,
                &Filter::Tag("X".into()),
                ListFilter::All,
                None
            )),
            ["b", "d"]
        );
        assert_eq!(
            ids(visible_notes(
                &notes,
                &Filter::Pinned,
                ListFilter::All,
                None
            )),
            ["b", "d"]
        );
        assert_eq!(
            ids(visible_notes(&notes, &Filter::All, ListFilter::Todos, None)),
            ["c"]
        );
        assert_eq!(
            ids(visible_notes(&notes, &Filter::All, ListFilter::Links, None)),
            ["d"]
        );
        let found: HashSet<String> = ["c".to_string(), "d".to_string()].into();
        assert_eq!(
            ids(visible_notes(
                &notes,
                &Filter::All,
                ListFilter::All,
                Some(&found)
            )),
            ["d", "c"]
        );
    }

    #[test]
    fn links_backlinks_and_words() {
        let blocks = [
            block(
                "paragraph",
                "See [[Ryokan shortlist]] and [[ryokan shortlist]] and [[ Packing ]].",
            ),
            block("code", "[[not a link]]"),
            block("todo", "[[open"),
        ];
        assert_eq!(link_targets(&blocks), ["Ryokan shortlist", "Packing"]);
        assert_eq!(word_count("Two words", &blocks), 2 + 10 + 3 + 1);
        let mut a = note("a", "", &[], false);
        a.links = vec!["Trip".into()];
        let notes = [a, note("trip", "", &[], false)];
        assert_eq!(backlinks(&notes, "trip", " trip ").len(), 1);
        assert_eq!(
            find_by_title(&notes, "TRIP").map(|n| n.note_id.as_str()),
            Some("trip")
        );
    }

    #[test]
    fn typed_folders_and_tags_are_cleaned() {
        assert_eq!(clean_folder(" Work / Plans/ "), "Work/Plans");
        assert_eq!(clean_folder("  "), "");
        assert_eq!(parse_tags("idea, #travel,, idea ,"), ["idea", "travel"]);
        assert_eq!(parse_tags("two words"), ["two", "words"]);
    }

    #[test]
    fn pairing_links_are_read() {
        assert_eq!(
            parse_pairing_link(" https://notes.example.org/app/#join=abc_DEF-1 "),
            Some(("https://notes.example.org".into(), "abc_DEF-1".into()))
        );
        assert_eq!(
            parse_pairing_link("http://localhost:5173#join=s"),
            Some(("http://localhost:5173".into(), "s".into()))
        );
        assert_eq!(
            parse_pairing_link("https://h.example/?x=1#a=b&join=s"),
            Some(("https://h.example".into(), "s".into()))
        );
        assert_eq!(parse_pairing_link("https://notes.example.org/app/"), None);
        assert_eq!(parse_pairing_link("https://notes.example.org/#join="), None);
        assert_eq!(parse_pairing_link("notes.example.org#join=s"), None);
        assert_eq!(parse_pairing_link("https://#join=s"), None);
    }

    #[test]
    fn sync_labels_match_the_web_app() {
        assert_eq!(sync_label(SyncPhase::Idle, 0), ("Synced".into(), "ok"));
        assert_eq!(sync_label(SyncPhase::Idle, 3).0, "3 to send");
        assert_eq!(sync_label(SyncPhase::Offline, 2).0, "Offline · 2 to send");
        assert_eq!(sync_label(SyncPhase::Offline, 0).0, "Offline");
        assert_eq!(sync_label(SyncPhase::Syncing, 0).0, "Syncing…");
        assert_eq!(sync_label(SyncPhase::Revoked, 0).0, "Device removed");
    }

    #[test]
    fn times_today_and_days_before() {
        let now = 1_764_000_000_000; // 2025-11-24T16:00:00Z
        assert_eq!(when(now - 10_000, now, 0), "3:59 PM");
        assert_eq!(when(now - 15 * 3_600_000, now, 0), "1:00 AM");
        // An hour east of UTC it is 17:00.
        assert_eq!(when(now, now, 60), "5:00 PM");
        assert_eq!(when(now - 30 * 86_400_000, now, 0), "Oct 25");
        assert_eq!(when(now - 400 * 86_400_000, now, 0), "Oct 20, 2024");
        assert_eq!(when(0, now, 0), "");
        assert_eq!(civil(11_016), (2000, 2, 29));
    }

    #[test]
    fn journal_titles() {
        let now = 1_764_000_000_000; // Monday, 24 November 2025, 16:00 UTC
        assert_eq!(day_title(now, 0), "Mon 24 Nov");
        assert_eq!(day_title(now, 9 * 60), "Tue 25 Nov");
    }

    #[test]
    fn numbered_items_count_per_run() {
        let kinds = [
            "numbered",
            "numbered",
            "paragraph",
            "numbered",
            "bullet",
            "todo",
        ];
        assert_eq!(block_markers(kinds), ["1.", "2.", "", "1.", "•", ""]);
    }

    #[test]
    fn offsets_land_on_characters() {
        assert_eq!(floor_char_boundary("aé", 2), 1);
        assert_eq!(floor_char_boundary("aé", 9), 3);
    }
    #[test]
    fn markdown_shortcuts() {
        assert_eq!(shortcut("# Hi"), Some(("heading", "Hi")));
        assert_eq!(shortcut("### Hi"), Some(("heading", "Hi")));
        assert_eq!(shortcut("#### Hi"), None);
        assert_eq!(shortcut("#Hi"), None);
        assert_eq!(shortcut("[] a"), Some(("todo", "a")));
        assert_eq!(shortcut("- [ ] a"), Some(("todo", "a")));
        assert_eq!(shortcut("- a"), Some(("bullet", "a")));
        assert_eq!(shortcut("* "), Some(("bullet", "")));
        assert_eq!(shortcut("1. a"), Some(("numbered", "a")));
        assert_eq!(shortcut("> a"), Some(("quote", "a")));
        assert_eq!(shortcut("! a"), Some(("callout", "a")));
        assert_eq!(shortcut("```"), Some(("code", "")));
        assert_eq!(shortcut("plain"), None);
    }

    #[test]
    fn slash_menu_filters() {
        assert_eq!(slash_items("/").map(|i| i.len()), Some(8));
        let list: Vec<&str> = slash_items("/list")
            .unwrap()
            .iter()
            .map(|i| i.kind)
            .collect();
        assert_eq!(list, ["todo", "bullet", "numbered"]);
        assert_eq!(slash_items("/zzz"), None);
        assert_eq!(slash_items("/a b"), None);
        assert_eq!(slash_items("x/"), None);
    }

    #[test]
    fn link_suggestions_and_completion() {
        let titles = ["Ryokan shortlist", "Packing list", "Trip"];
        let (start, offered) = link_suggestions("See [[ry", 8, titles, "Trip").unwrap();
        assert_eq!(start, 6);
        assert_eq!(offered, ["Ryokan shortlist", "ry"]);
        let (_, all) = link_suggestions("[[", 2, titles, "Trip").unwrap();
        assert_eq!(all, ["Ryokan shortlist", "Packing list"]);
        assert_eq!(link_suggestions("[[done]] x", 10, titles, ""), None);
        assert_eq!(
            complete_link("See [[ry", 6, 8, "Ryokan shortlist"),
            ("See [[Ryokan shortlist]]".to_string(), 24)
        );
        assert_eq!(
            complete_link("See [[ry]] now", 6, 8, "Ryokan").0,
            "See [[Ryokan]] now"
        );
    }

    #[test]
    fn sizes_and_types() {
        assert_eq!(readable_size(512), "512 B");
        assert_eq!(readable_size(12 * 1024), "12 KB");
        assert_eq!(readable_size(1536 * 1024), "1.5 MB");
        assert_eq!(mime_for("Photo.JPG"), "image/jpeg");
        assert_eq!(mime_for("notes"), "application/octet-stream");
    }
}
