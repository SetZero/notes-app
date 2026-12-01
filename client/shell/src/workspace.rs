//! The signed-in app: sidebar, note list, the open notes as tabs, and the
//! dialogs. Mirrors the web app's WorkspaceViewModel.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use notes_core::hal::Platform;
use notes_core::{Core, SyncReport};
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, VecModel};

use crate::editor::{Editor, EditorHooks, PeerCaret};
use crate::graph;
use crate::model::{
    backlinks, day_of, find_by_title, folder_tree, shown_folders, tag_counts, visible_notes, when,
    Filter, ListFilter, NoteMeta,
};
use crate::palette::{self, Action, Entry};
use crate::presence::{peer_color, Presence};
use crate::stream::ServerEvent;

thread_local! {
    /// Takes the news of the event stream on the window's thread (the
    /// stream's reader runs on its own and can only wake this thread).
    static ON_SERVER_EVENT: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}
use crate::sync::SyncController;
use crate::tasks::spawn;
use crate::ui::{
    AppWindow, BlockItem, DeviceItem, FolderItem, GraphDot, LinkCard, NoteItem, PaletteRow,
    PhoneCard, Shell, TabItem, TagItem, TagRow, Theme, TodoPreview,
};
use crate::{explain, now_ms};

/// Room for tag chips in one row of the sidebar, in logical pixels.
const TAG_ROW_WIDTH: f32 = 228.0;

pub struct Workspace<P: Platform + 'static> {
    core: Rc<Core<P>>,
    ui: slint::Weak<AppWindow>,
    me: Weak<Self>,
    sync: Rc<SyncController<P>>,
    presence: Rc<Presence<P>>,
    /// What the server's event stream said, not yet acted on.
    server_events: RefCell<Option<std::sync::mpsc::Receiver<ServerEvent>>>,
    /// The event stream is open.
    streaming: Cell<bool>,
    utc_offset_minutes: i32,
    notes: RefCell<Vec<NoteMeta>>,
    filter: RefCell<Filter>,
    list_filter: Cell<ListFilter>,
    query: RefCell<String>,
    collapsed: RefCell<BTreeSet<String>>,
    selected: RefCell<Option<String>>,
    /// The open notes, in the order they were opened.
    tabs: RefCell<Vec<String>>,
    editor: RefCell<Option<Rc<Editor<P>>>>,
    blocks: Rc<VecModel<BlockItem>>,
    focus_reset: Timer,
    busy: Cell<bool>,
    on_signed_out: Box<dyn Fn()>,
    palette: RefCell<Vec<Entry>>,
    palette_index: Cell<usize>,
    graph_only_linked: Cell<bool>,
    graph_tag: RefCell<Option<String>>,
    graph_picked: RefCell<Option<String>>,
    /// The secret in the QR code on screen, while adding a device.
    pairing_secret: RefCell<Option<String>>,
    extras: Rc<crate::ShellExtras>,
    /// The first picture of a note, for the phone's cards; None while it
    /// loads or when it cannot be shown. By attachment block id.
    pictures: RefCell<HashMap<String, Option<Image>>>,
}

impl<P: Platform + 'static> Workspace<P> {
    pub fn new(
        core: Rc<Core<P>>,
        ui: slint::Weak<AppWindow>,
        utc_offset_minutes: i32,
        extras: Rc<crate::ShellExtras>,
        on_signed_out: impl Fn() + 'static,
    ) -> Rc<Self> {
        let sync = SyncController::new(core.clone(), ui.clone());
        let presence = Presence::new(core.clone());
        let workspace = Rc::new_cyclic(|me: &Weak<Self>| Self {
            core,
            ui,
            me: me.clone(),
            sync,
            presence,
            server_events: RefCell::new(None),
            streaming: Cell::new(false),
            utc_offset_minutes,
            notes: RefCell::new(Vec::new()),
            filter: RefCell::new(Filter::All),
            list_filter: Cell::new(ListFilter::All),
            query: RefCell::new(String::new()),
            collapsed: RefCell::new(BTreeSet::new()),
            selected: RefCell::new(None),
            tabs: RefCell::new(Vec::new()),
            editor: RefCell::new(None),
            blocks: Rc::new(VecModel::default()),
            focus_reset: Timer::default(),
            busy: Cell::new(false),
            on_signed_out: Box::new(on_signed_out),
            palette: RefCell::new(Vec::new()),
            palette_index: Cell::new(0),
            graph_only_linked: Cell::new(false),
            graph_tag: RefCell::new(None),
            graph_picked: RefCell::new(None),
            pairing_secret: RefCell::new(None),
            extras,
            pictures: RefCell::new(HashMap::new()),
        });
        let me = workspace.me.clone();
        workspace.sync.set_on_remote(move |report| {
            if let Some(me) = me.upgrade() {
                me.apply_remote_changes(report);
            }
        });
        let me = workspace.me.clone();
        workspace.presence.set_on_peers(move |peers| {
            if let Some(me) = me.upgrade() {
                me.show_presence(peers);
            }
        });
        workspace
    }

    pub fn start(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_blocks(ModelRc::from(self.blocks.clone()));
            shell.set_has_note(false);
            shell.set_selected_id("".into());
            shell.set_view("note".into());
            shell.set_dialog("".into());
            shell.set_workspace_problem("".into());
            shell.set_tabs(ModelRc::default());
            shell.set_palette_open(false);
            shell.set_can_attach(self.extras.pick_files.is_some());
            shell.set_can_save(self.extras.save_file.is_some());
        }
        self.refresh_notes();
        self.sync.start();
        self.presence.start();
        self.listen();
    }

    pub fn stop(&self) {
        self.sync.stop();
        self.presence.stop();
        self.stop_listening();
    }

    /// Opens the server's event stream, if the platform can read it.
    fn listen(&self) {
        let Some(stream) = self.extras.events.as_ref() else {
            return;
        };
        let Ok(request) = self.core.events_request() else {
            return;
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        *self.server_events.borrow_mut() = Some(receiver);
        let me = self.me.clone();
        ON_SERVER_EVENT.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                if let Some(me) = me.upgrade() {
                    me.take_server_events();
                }
            }));
        });
        stream.open(
            request.url,
            request.authorization,
            Box::new(move |event| {
                if sender.send(event).is_ok() {
                    let _ = slint::invoke_from_event_loop(|| {
                        ON_SERVER_EVENT.with(|slot| {
                            if let Some(take) = slot.borrow().as_ref() {
                                take();
                            }
                        });
                    });
                }
            }),
        );
    }

    fn stop_listening(&self) {
        if let Some(stream) = self.extras.events.as_ref() {
            stream.close();
        }
        ON_SERVER_EVENT.with(|slot| slot.borrow_mut().take());
        self.server_events.borrow_mut().take();
        self.streaming.set(false);
        self.presence.set_streaming(false);
    }

    fn take_server_events(&self) {
        let events: Vec<ServerEvent> = match self.server_events.borrow().as_ref() {
            Some(receiver) => receiver.try_iter().collect(),
            None => return,
        };
        let mut sync = false;
        let mut ask = false;
        for event in events {
            match event {
                ServerEvent::Connected => {
                    self.streaming.set(true);
                    self.presence.set_streaming(true);
                    // What happened while it was down.
                    sync = true;
                    ask = true;
                }
                ServerEvent::Disconnected => {
                    self.streaming.set(false);
                    self.presence.set_streaming(false);
                }
                ServerEvent::Changed => sync = true,
                ServerEvent::Presence => ask = true,
            }
        }
        if sync {
            self.sync.request(Duration::ZERO);
        }
        if ask {
            self.presence.ask_now();
        }
    }

    #[cfg(test)]
    pub fn presence(&self) -> Rc<Presence<P>> {
        self.presence.clone()
    }

    /// Tells the other devices where this one is: the open note, and the
    /// block and caret in it.
    fn update_here(&self) {
        self.presence.set_here(self.editor().map(|e| e.here()));
    }

    /// Other devices moved: chips in the lists, carets in the open note,
    /// and their edits fetched soon when they are in it.
    fn show_presence(&self, peers: &[notes_core::Peer]) {
        self.refresh_notes();
        let Some(editor) = self.editor() else {
            self.sync.set_hurry(false);
            if let Some(ui) = self.ui.upgrade() {
                ui.global::<Shell>().set_editing_here("".into());
            }
            return;
        };
        let here: Vec<&notes_core::Peer> = peers
            .iter()
            .filter(|p| p.note_id == editor.note_id())
            .collect();
        // Typing goes out at once while another device watches.
        self.sync.set_hurry(!here.is_empty());
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_editing_here(names(&here).into());
            if let Some(first) = here.first() {
                shell.set_editing_here_color(peer_color(&first.device_id));
            }
        }
        editor.set_peers(
            here.iter()
                .filter_map(|p| {
                    Some(PeerCaret {
                        block_id: p.block_id.clone()?,
                        name: p.name.clone(),
                        offset: p.offset as usize,
                        color: peer_color(&p.device_id),
                    })
                })
                .collect(),
        );
        // Without the event stream, a move of a device in this note is the
        // best hint that it changed something.
        if !here.is_empty() && !self.streaming.get() {
            self.sync.request(Duration::ZERO);
        }
    }

    /// Who of the other devices is in a note, for its chip.
    fn editing(&self, note_id: &str) -> (SharedString, slint::Color) {
        let peers = self.presence.peers();
        let here: Vec<&notes_core::Peer> = peers.iter().filter(|p| p.note_id == note_id).collect();
        let color = here
            .first()
            .map(|p| peer_color(&p.device_id))
            .unwrap_or_default();
        (names(&here).into(), color)
    }

    pub fn editor(&self) -> Option<Rc<Editor<P>>> {
        self.editor.borrow().clone()
    }

    pub fn sync_now(&self) {
        self.sync.request(Duration::ZERO);
    }

    // ------------------------------------------------------------- lists

    pub fn show_filter(&self, filter: Filter) {
        *self.filter.borrow_mut() = filter;
        self.set_view("note");
        self.refresh_notes();
    }

    pub fn show_graph(&self) {
        if self.graph_picked.borrow().is_none() {
            *self.graph_picked.borrow_mut() = self.selected.borrow().clone();
        }
        self.set_view("graph");
        self.show_graph_view();
    }

    /// Back from the graph to the notes as they were.
    pub fn show_notes(&self) {
        self.set_view("note");
    }

    fn set_view(&self, view: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_view(view.into());
        }
    }

    fn view_is(&self, view: &str) -> bool {
        self.ui
            .upgrade()
            .is_some_and(|ui| ui.global::<Shell>().get_view() == view)
    }

    pub fn set_list_filter(&self, name: &str) {
        self.list_filter.set(ListFilter::parse(name));
        self.refresh_notes();
    }

    pub fn toggle_folder(&self, path: &str) {
        {
            let mut collapsed = self.collapsed.borrow_mut();
            if !collapsed.remove(path) {
                collapsed.insert(path.to_string());
            }
        }
        self.refresh_notes();
    }

    pub fn search(&self, query: &str) {
        *self.query.borrow_mut() = query.to_string();
        self.refresh_notes();
    }

    // ------------------------------------------------------------- notes

    pub fn select(&self, note_id: Option<String>) {
        self.set_view("note");
        if *self.selected.borrow() == note_id {
            return;
        }
        let previous = self.editor.borrow_mut().take();
        if let Some(previous) = previous {
            // Its pending writes still go out, in the background.
            previous.close();
        }
        *self.selected.borrow_mut() = note_id.clone();
        if let Some(id) = &note_id {
            let mut tabs = self.tabs.borrow_mut();
            if !tabs.contains(id) {
                tabs.push(id.clone());
            }
        }
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_selected_id(note_id.clone().unwrap_or_default().into());
            // On a phone the note replaces the list.
            shell.set_phone_note_open(note_id.is_some());
            shell.set_editor_problem("".into());
            shell.set_has_note(note_id.is_some());
        }
        match note_id {
            Some(note_id) => {
                let editor = Editor::open(
                    self.core.clone(),
                    self.ui.clone(),
                    self.blocks.clone(),
                    &note_id,
                    self.editor_hooks(),
                );
                *self.editor.borrow_mut() = Some(editor);
            }
            None => self.blocks.set_vec(Vec::new()),
        }
        self.update_here();
        let peers = self.presence.peers();
        self.show_presence(&peers);
        self.show_tabs();
        self.show_backlinks();
    }

    fn editor_hooks(&self) -> EditorHooks {
        let me = self.me.clone();
        let local_change = move || {
            if let Some(me) = me.upgrade() {
                me.after_local_change();
            }
        };
        let me = self.me.clone();
        let focus = move |target: &str, offset: usize| {
            if let Some(me) = me.upgrade() {
                me.focus(target, offset);
            }
        };
        let me = self.me.clone();
        let title_changed = move || {
            if let Some(me) = me.upgrade() {
                me.show_tabs();
                me.show_backlinks();
            }
        };
        let me = self.me.clone();
        let title_exists = move |title: &str| {
            me.upgrade()
                .is_some_and(|me| find_by_title(&me.notes.borrow(), title).is_some())
        };
        let me = self.me.clone();
        let titles = move || {
            me.upgrade()
                .map(|me| me.notes.borrow().iter().map(|n| n.title.clone()).collect())
                .unwrap_or_default()
        };
        let me = self.me.clone();
        let caret_moved = move || {
            if let Some(me) = me.upgrade() {
                me.update_here();
            }
        };
        EditorHooks {
            local_change: Box::new(local_change),
            focus: Box::new(focus),
            title_changed: Box::new(title_changed),
            title_exists: Box::new(title_exists),
            titles: Box::new(titles),
            caret_moved: Box::new(caret_moved),
        }
    }

    /// Puts the caret into a block of the open note (or its title).
    fn focus(&self, target: &str, offset: usize) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let shell = ui.global::<Shell>();
        shell.set_focus_target(target.into());
        shell.set_focus_offset(i32::try_from(offset).unwrap_or(i32::MAX));
        shell.set_focus_seq(shell.get_focus_seq().wrapping_add(1));
        // A block created later (the list is rebuilt) must not take it again.
        let ui = self.ui.clone();
        self.focus_reset.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(400),
            move || {
                if let Some(ui) = ui.upgrade() {
                    ui.global::<Shell>().set_focus_target("".into());
                }
            },
        );
    }

    pub fn close_tab(&self, note_id: &str) {
        let next = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(index) = tabs.iter().position(|t| t == note_id) else {
                return;
            };
            tabs.remove(index);
            tabs.get(index).or_else(|| tabs.last()).cloned()
        };
        let selected = self.selected.borrow().clone();
        if selected.as_deref() == Some(note_id) {
            self.select(next);
        } else {
            self.show_tabs();
        }
    }

    pub fn new_note(&self) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let folder = self.filter.borrow().folder_for_new_note().to_string();
        spawn(async move {
            match me.core.create_note(&folder).await {
                Ok(note) => {
                    me.after_local_change();
                    me.select(Some(note.note_id));
                    me.focus(crate::editor::TITLE, usize::MAX);
                }
                Err(error) => {
                    me.show_problem(&format!("The note could not be created ({}).", error.code))
                }
            }
        });
    }

    /// Follows a [[link]]: opens the note with that title, or creates it.
    pub fn open_link(&self, title: &str) {
        let found = find_by_title(&self.notes.borrow(), title).map(|n| n.note_id.clone());
        if let Some(note_id) = found {
            self.select(Some(note_id));
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let title = title.trim().to_string();
        let folder = self.filter.borrow().folder_for_new_note().to_string();
        spawn(async move {
            let created = match me.core.create_note(&folder).await {
                Ok(note) => note,
                Err(error) => {
                    me.show_problem(&format!("The note could not be created ({}).", error.code));
                    return;
                }
            };
            if let Err(error) = me.core.set_title(&created.note_id, &title).await {
                me.show_problem(&format!("The note could not be created ({}).", error.code));
            }
            me.after_local_change();
            me.select(Some(created.note_id));
        });
    }

    pub fn delete_selected(&self) {
        let Some(note_id) = self.selected.borrow().clone() else {
            return;
        };
        let Some(me) = self.me.upgrade() else {
            return;
        };
        self.close_dialog();
        let editor = self.editor();
        self.close_tab(&note_id);
        if self.selected.borrow().as_deref() == Some(note_id.as_str()) {
            self.select(None);
        }
        spawn(async move {
            if let Some(editor) = editor {
                editor.flush().await;
            }
            match me.core.delete_note(&note_id).await {
                Ok(()) => me.after_local_change(),
                Err(error) => {
                    me.show_problem(&format!("The note could not be deleted ({}).", error.code))
                }
            }
        });
    }

    fn after_local_change(&self) {
        self.refresh_notes();
        self.sync.note_local_change();
    }

    fn apply_remote_changes(&self, report: &SyncReport) {
        self.refresh_notes();
        let selected = self.selected.borrow().clone();
        if let Some(selected) = selected {
            if report.full_resync || report.changed_notes.contains(&selected) {
                if let Some(editor) = self.editor() {
                    editor.reload();
                }
            }
        }
    }

    fn note_item(&self, note: &NoteMeta, now: i64) -> NoteItem {
        let (editing, editing_color) = self.editing(&note.note_id);
        let tags: Vec<SharedString> = note
            .tags
            .iter()
            .take(3)
            .map(|t| format!("#{t}").into())
            .collect();
        NoteItem {
            id: note.note_id.as_str().into(),
            title: note.title.as_str().into(),
            preview: note.preview.as_str().into(),
            time: when(note.updated_ms, now, self.utc_offset_minutes).into(),
            tags: ModelRc::new(VecModel::from(tags)),
            pinned: note.pinned,
            todos: count(note.todos),
            todos_done: count(note.todos_done),
            files: count(note.attachments),
            links: count(note.links.len()),
            editing,
            editing_color,
        }
    }

    /// Reads the notes from the core and puts the lists on screen.
    fn refresh_notes(&self) {
        let notes: Vec<NoteMeta> = self
            .core
            .list_notes()
            .into_iter()
            .map(NoteMeta::from)
            .collect();
        let filter = {
            let mut filter = self.filter.borrow_mut();
            if !filter.exists(&notes) {
                *filter = Filter::All;
            }
            filter.clone()
        };
        let chips = self.list_filter.get();
        let query = self.query.borrow().trim().to_string();
        let found: Option<HashSet<String>> =
            (!query.is_empty()).then(|| self.core.search(&query).into_iter().collect());
        let visible = visible_notes(&notes, &filter, chips, found.as_ref());
        let now = now_ms();
        let rows: Vec<NoteItem> = visible.iter().map(|n| self.note_item(n, now)).collect();
        let pinned_all: Vec<&NoteMeta> = notes.iter().filter(|n| n.pinned).collect();
        let pinned: Vec<NoteItem> = pinned_all
            .iter()
            .take(6)
            .map(|n| self.note_item(n, now))
            .collect();
        let collapsed = self.collapsed.borrow().clone();
        let folders: Vec<FolderItem> = shown_folders(folder_tree(&notes), &collapsed)
            .into_iter()
            .map(|f| FolderItem {
                collapsed: collapsed.contains(&f.path),
                path: f.path.into(),
                name: f.name.into(),
                depth: count(f.depth),
                count: count(f.count),
                has_children: f.has_children,
            })
            .collect();
        let tag_rows = tag_rows(tag_counts(&notes));
        let empty = if !query.is_empty() || chips != ListFilter::All {
            "No note matches."
        } else if notes.is_empty() {
            "No notes yet. Write the first one."
        } else {
            "Nothing here yet."
        };
        let all_count = count(notes.len());
        let pinned_count = count(pinned_all.len());
        *self.notes.borrow_mut() = notes;

        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let shell = ui.global::<Shell>();
        let (kind, value) = filter.key();
        shell.set_filter_kind(kind.into());
        shell.set_filter_value(value.into());
        shell.set_list_title(filter.title().into());
        shell.set_list_filter(chips.name().into());
        shell.set_empty_text(empty.into());
        shell.set_all_count(all_count);
        shell.set_pinned_count(pinned_count);
        shell.set_notes(ModelRc::new(VecModel::from(rows)));
        shell.set_pinned_notes(ModelRc::new(VecModel::from(pinned)));
        shell.set_folders(ModelRc::new(VecModel::from(folders)));
        shell.set_tag_rows(ModelRc::new(VecModel::from(tag_rows)));
        drop(shell);
        drop(ui);
        self.show_phone_home(&visible, now);
        self.show_tabs();
        self.show_backlinks();
        if self.view_is("graph") {
            self.show_graph_view();
        }
    }

    fn show_tabs(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let notes = self.notes.borrow();
        let open_title = self.editor().map(|e| e.title());
        let selected = self.selected.borrow().clone();
        let tabs: Vec<TabItem> = self
            .tabs
            .borrow()
            .iter()
            .map(|id| {
                // The open note's title as typed; the others as stored.
                let title = if selected.as_deref() == Some(id.as_str()) {
                    open_title.clone().unwrap_or_default()
                } else {
                    notes
                        .iter()
                        .find(|n| &n.note_id == id)
                        .map(|n| n.title.clone())
                        .unwrap_or_default()
                };
                TabItem {
                    id: id.as_str().into(),
                    title: title.into(),
                }
            })
            .collect();
        ui.global::<Shell>()
            .set_tabs(ModelRc::new(VecModel::from(tabs)));
    }

    /// The notes that link to the open one, for the side panel.
    fn show_backlinks(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let cards: Vec<LinkCard> = match (self.selected.borrow().clone(), self.editor()) {
            (Some(id), Some(editor)) => {
                let notes = self.notes.borrow();
                let now = now_ms();
                backlinks(&notes, &id, &editor.title())
                    .into_iter()
                    .map(|n| LinkCard {
                        id: n.note_id.as_str().into(),
                        title: n.title.as_str().into(),
                        detail: if n.preview.is_empty() {
                            when(n.updated_ms, now, self.utc_offset_minutes).into()
                        } else {
                            n.preview.as_str().into()
                        },
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        ui.global::<Shell>()
            .set_backlinks(ModelRc::new(VecModel::from(cards)));
    }

    fn show_problem(&self, problem: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_workspace_problem(problem.into());
        }
    }

    // ------------------------------------------------------------ phone

    /// The phone's home: the first folders as tiles, the notes as cards in
    /// two columns (each card goes into the shorter one).
    fn show_phone_home(&self, visible: &[NoteMeta], now: i64) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let notes = self.notes.borrow();
        let tree = folder_tree(&notes);
        let tops: Vec<FolderItem> = tree
            .iter()
            .filter(|f| f.depth == 0)
            .take(3)
            .map(|f| FolderItem {
                collapsed: false,
                path: f.path.as_str().into(),
                name: f.name.as_str().into(),
                depth: 0,
                count: count(f.count),
                has_children: f.has_children,
            })
            .collect();
        let folder_count = tree.iter().filter(|f| f.depth == 0).count();
        drop(notes);
        let mut left: Vec<PhoneCard> = Vec::new();
        let mut right: Vec<PhoneCard> = Vec::new();
        let (mut left_height, mut right_height) = (0usize, 0usize);
        let mut wanted: Vec<String> = Vec::new();
        for note in visible.iter().take(40) {
            let (card, height, picture_block) = self.phone_card(note, now);
            if let Some(block) = picture_block {
                wanted.push(block);
            }
            if left_height <= right_height {
                left_height += height;
                left.push(card);
            } else {
                right_height += height;
                right.push(card);
            }
        }
        let shell = ui.global::<Shell>();
        shell.set_phone_folders(ModelRc::new(VecModel::from(tops)));
        shell.set_folder_count(count(folder_count));
        shell.set_phone_left(ModelRc::new(VecModel::from(left)));
        shell.set_phone_right(ModelRc::new(VecModel::from(right)));
        self.load_pictures(wanted);
    }

    /// A card, its rough height (for the columns), and the picture to load.
    fn phone_card(&self, note: &NoteMeta, now: i64) -> (PhoneCard, usize, Option<String>) {
        let view = self.core.get_note(&note.note_id);
        let blocks = view
            .as_ref()
            .map(|v| v.blocks.as_slice())
            .unwrap_or_default();
        let todos: Vec<TodoPreview> = blocks
            .iter()
            .filter(|b| b.kind == "todo")
            .take(3)
            .map(|b| TodoPreview {
                text: b.text.as_str().into(),
                done: b.attrs.get("done").is_some_and(|d| d == "true"),
            })
            .collect();
        let picture_block = blocks
            .iter()
            .find(|b| {
                b.kind == "attachment"
                    && b.attrs.get("mime").is_some_and(|m| m.starts_with("image/"))
            })
            .map(|b| b.block_id.clone());
        let picture = picture_block
            .as_ref()
            .and_then(|id| self.pictures.borrow().get(id).cloned().flatten());
        let when = when(note.updated_ms, now, self.utc_offset_minutes);
        let meta = if note.todos > 0 {
            format!("{} of {} · {}", note.todos_done, note.todos, when)
        } else {
            match note.tags.first() {
                Some(tag) => format!("{when} · #{tag}"),
                None => when,
            }
        };
        let height = 3
            + todos.len()
            + usize::from(picture.is_some()) * 3
            + usize::from(!note.preview.is_empty() && todos.is_empty()) * 2;
        let to_load = picture_block.filter(|id| !self.pictures.borrow().contains_key(id));
        let (editing, editing_color) = self.editing(&note.note_id);
        let card = PhoneCard {
            editing,
            editing_color,
            id: note.note_id.as_str().into(),
            title: note.title.as_str().into(),
            preview: note.preview.as_str().into(),
            meta: meta.into(),
            pinned: note.pinned,
            todos: ModelRc::new(VecModel::from(todos)),
            has_picture: picture.is_some(),
            picture: picture.unwrap_or_default(),
        };
        (card, height, to_load)
    }

    fn load_pictures(&self, wanted: Vec<String>) {
        if wanted.is_empty() {
            return;
        }
        for id in &wanted {
            self.pictures.borrow_mut().insert(id.clone(), None);
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        spawn(async move {
            for id in wanted {
                if let Ok(bytes) = me.core.attachment(&id).await {
                    let image = crate::editor::decode_picture(&bytes);
                    me.pictures.borrow_mut().insert(id, image);
                }
            }
            me.refresh_notes();
        });
    }

    /// A new note whose first block is a to-do item.
    pub fn new_todo_note(&self) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let folder = self.filter.borrow().folder_for_new_note().to_string();
        spawn(async move {
            let note = match me.core.create_note(&folder).await {
                Ok(note) => note,
                Err(error) => {
                    me.show_problem(&format!("The note could not be created ({}).", error.code));
                    return;
                }
            };
            if let Some(first) = note.blocks.first() {
                let _ = me
                    .core
                    .update_block(&first.block_id, "todo", "", Default::default())
                    .await;
            }
            me.after_local_change();
            let first = note.blocks.first().map(|b| b.block_id.clone());
            me.select(Some(note.note_id));
            if let Some(first) = first {
                me.focus(&first, 0);
            }
        });
    }

    /// Today's note in the "Journal" folder, titled with the date
    /// ("Thu 26 Nov"); made if there is none yet.
    pub fn open_today(&self) {
        let title = crate::model::day_title(now_ms(), self.utc_offset_minutes);
        let found = self
            .notes
            .borrow()
            .iter()
            .find(|n| n.folder == "Journal" && n.title == title)
            .map(|n| n.note_id.clone());
        if let Some(id) = found {
            self.select(Some(id));
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        spawn(async move {
            match me.core.create_note("Journal").await {
                Ok(note) => {
                    let _ = me.core.set_title(&note.note_id, &title).await;
                    me.after_local_change();
                    let first = note.blocks.first().map(|b| b.block_id.clone());
                    me.select(Some(note.note_id));
                    if let Some(first) = first {
                        me.focus(&first, 0);
                    }
                }
                Err(error) => {
                    me.show_problem(&format!("The note could not be created ({}).", error.code))
                }
            }
        });
    }

    // ---------------------------------------------------------- palette

    pub fn open_palette(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_palette_open(true);
            shell.set_palette_query("".into());
            shell.set_palette_rev(shell.get_palette_rev().wrapping_add(1));
        }
        self.palette_query("");
    }

    pub fn close_palette(&self) {
        self.palette.borrow_mut().clear();
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_palette_open(false);
            shell.set_palette_rows(ModelRc::default());
        }
    }

    pub fn palette_query(&self, query: &str) {
        let found = if query.trim().is_empty() {
            Vec::new()
        } else {
            self.core.search(query.trim())
        };
        let night = self
            .ui
            .upgrade()
            .is_some_and(|ui| ui.global::<Theme>().get_night());
        let entries = palette::find(&self.notes.borrow(), query, &found, night);
        *self.palette.borrow_mut() = entries;
        self.palette_index.set(0);
        self.show_palette();
    }

    pub fn palette_move(&self, direction: i32) {
        let count = self.palette.borrow().len();
        if count == 0 {
            return;
        }
        let index = (self.palette_index.get() as i32 + direction).rem_euclid(count as i32) as usize;
        self.palette_index.set(index);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>()
                .set_palette_index(i32::try_from(index).unwrap_or(0));
        }
    }

    /// Enter or a click; `index` -1 for the highlighted entry.
    pub fn palette_run(&self, index: i32) {
        let index = if index < 0 {
            self.palette_index.get()
        } else {
            index as usize
        };
        let Some(entry) = self.palette.borrow().get(index).cloned() else {
            return;
        };
        self.close_palette();
        match entry.action {
            Action::Note(id) => self.select(Some(id)),
            Action::Folder(path) => self.show_filter(Filter::Folder(path)),
            Action::Tag(tag) => self.show_filter(Filter::Tag(tag)),
            Action::NewNote => self.new_note(),
            Action::Graph => self.show_graph(),
            Action::AllNotes => self.show_filter(Filter::All),
            Action::Pinned => self.show_filter(Filter::Pinned),
            Action::Theme => {
                if let Some(ui) = self.ui.upgrade() {
                    let theme = ui.global::<Theme>();
                    theme.set_night(!theme.get_night());
                }
            }
            Action::Dialog(dialog) => self.open_dialog(dialog),
        }
    }

    fn show_palette(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let entries = self.palette.borrow();
        let mut previous = "";
        let rows: Vec<PaletteRow> = entries
            .iter()
            .map(|e| {
                let first = e.group != previous;
                previous = e.group;
                PaletteRow {
                    group: e.group.into(),
                    first_in_group: first,
                    label: e.label.as_str().into(),
                    detail: e.detail.as_str().into(),
                    keys: e.keys.into(),
                    note: matches!(e.action, Action::Note(_)),
                }
            })
            .collect();
        let shell = ui.global::<Shell>();
        shell.set_palette_rows(ModelRc::new(VecModel::from(rows)));
        shell.set_palette_index(i32::try_from(self.palette_index.get()).unwrap_or(0));
    }

    // ------------------------------------------------------------ graph

    pub fn graph_only_linked(&self, only: bool) {
        self.graph_only_linked.set(only);
        self.show_graph_view();
    }

    pub fn graph_tag(&self, tag: &str) {
        {
            let mut current = self.graph_tag.borrow_mut();
            *current = if current.as_deref() == Some(tag) {
                None
            } else {
                Some(tag.to_string())
            };
        }
        self.show_graph_view();
    }

    pub fn graph_pick(&self, id: &str) {
        *self.graph_picked.borrow_mut() = Some(id.to_string());
        self.show_graph_view();
    }

    fn show_graph_view(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let notes = self.notes.borrow();
        let tag = self.graph_tag.borrow().clone();
        let laid = graph::layout(&notes, self.graph_only_linked.get(), tag.as_deref());
        let picked = self.graph_picked.borrow().clone();
        let picked = picked.filter(|p| laid.nodes.iter().any(|n| &n.id == p));
        let neighbours: HashSet<&str> = laid
            .edges
            .iter()
            .filter_map(|e| match &picked {
                Some(p) if &e.from == p => Some(e.to.as_str()),
                Some(p) if &e.to == p => Some(e.from.as_str()),
                _ => None,
            })
            .collect();
        let (strong, weak): (Vec<&graph::GraphEdge>, Vec<&graph::GraphEdge>) = laid
            .edges
            .iter()
            .partition(|e| picked.as_ref().is_some_and(|p| &e.from == p || &e.to == p));
        let many = laid.nodes.len() > 40;
        let dots: Vec<GraphDot> = laid
            .nodes
            .iter()
            .map(|n| {
                let is_picked = picked.as_deref() == Some(n.id.as_str());
                let near = neighbours.contains(n.id.as_str());
                let kind = if is_picked {
                    "picked"
                } else if near {
                    "near"
                } else if n.has_todos {
                    "todo"
                } else if n.tagged {
                    "tagged"
                } else {
                    "plain"
                };
                let title: String = if n.title.chars().count() > 28 {
                    n.title.chars().take(27).chain(['…']).collect()
                } else {
                    n.title.clone()
                };
                GraphDot {
                    id: n.id.as_str().into(),
                    title: title.into(),
                    x: n.x as f32,
                    y: n.y as f32,
                    radius: n.radius as f32,
                    kind: kind.into(),
                    square: n.has_todos && !is_picked,
                    labelled: !many || n.radius > 9.0 || is_picked || near,
                }
            })
            .collect();
        let shell = ui.global::<Shell>();
        shell.set_graph_dots(ModelRc::new(VecModel::from(dots)));
        shell.set_graph_edges(graph::edge_path(&laid, &weak).into());
        shell.set_graph_strong_edges(graph::edge_path(&laid, &strong).into());
        shell.set_graph_only_linked(self.graph_only_linked.get());
        shell.set_graph_tag(tag.clone().unwrap_or_default().into());
        let tags: Vec<SharedString> = tag_counts(&notes)
            .into_iter()
            .take(6)
            .map(|(t, _)| t.into())
            .collect();
        shell.set_graph_tags(ModelRc::new(VecModel::from(tags)));
        shell.set_graph_status(
            format!(
                "{} · {}",
                crate::model::plural(laid.nodes.len(), "note"),
                crate::model::plural(laid.edges.len(), "link")
            )
            .into(),
        );
        let card = picked
            .as_ref()
            .and_then(|p| notes.iter().find(|n| &n.note_id == p));
        shell.set_graph_has_card(card.is_some());
        if let Some(note) = card {
            shell.set_graph_card_id(note.note_id.as_str().into());
            shell.set_graph_card_title(if note.title.is_empty() {
                "Untitled".into()
            } else {
                note.title.as_str().into()
            });
            shell.set_graph_card_preview(note.preview.chars().take(90).collect::<String>().into());
            shell.set_graph_card_detail(
                format!(
                    "{} · edited {}",
                    crate::model::plural(neighbours.len(), "link"),
                    when(note.updated_ms, now_ms(), self.utc_offset_minutes)
                )
                .into(),
            );
        }
        shell.set_graph_empty(
            if laid.nodes.is_empty() {
                if self.graph_only_linked.get() {
                    "No links yet. Type [[ in a note to link another one."
                } else {
                    "No notes yet."
                }
            } else {
                ""
            }
            .into(),
        );
    }

    // ------------------------------------------------------- the editor

    pub fn focus_block(&self, block_id: &str) {
        if let Some(editor) = self.editor() {
            editor.focus_block(block_id);
        }
    }

    /// "Save a copy": the attachment, decrypted, where the user chooses.
    pub fn save_attachment(&self, block_id: &str) {
        let (Some(save), Some(editor)) = (self.extras.save_file.clone(), self.editor()) else {
            return;
        };
        editor.save_attachment(block_id, save);
    }

    /// The attach button: the platform's file picker, then into the note.
    pub fn attach(&self) {
        let (Some(pick), Some(editor)) = (self.extras.pick_files.clone(), self.editor()) else {
            return;
        };
        spawn(async move {
            let files = pick().await;
            if !files.is_empty() {
                editor.attach(files);
            }
        });
    }

    // ------------------------------------------------------ add a device

    /// A new secret and its QR code. Every opening of the dialog has its own.
    fn show_pairing_code(&self) {
        let secret = match self.core.new_pairing_secret() {
            Ok(secret) => secret,
            Err(error) => {
                self.show_dialog_problem(&explain::workspace(&error));
                return;
            }
        };
        // What a phone camera can open: the web app on this account's server.
        let server = self.core.status().server_url;
        let link = format!("{server}/app/#join={secret}");
        *self.pairing_secret.borrow_mut() = Some(secret);
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_pairing_step("show".into());
            shell.set_pairing_link(link.as_str().into());
            shell.set_pairing_qr(crate::qr::qr_image(&link));
            shell.set_pairing_device("".into());
            shell.set_pairing_busy(false);
        }
    }

    fn end_pairing(&self) {
        if self.pairing_secret.borrow_mut().take().is_some() {
            self.core.pairing_cancel();
        }
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_pairing_link("".into());
            shell.set_pairing_qr(Image::default());
        }
    }

    fn set_pairing(&self, step: Option<&str>, device: Option<&str>, busy: bool) {
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            if let Some(step) = step {
                shell.set_pairing_step(step.into());
            }
            if let Some(device) = device {
                shell.set_pairing_device(device.into());
            }
            shell.set_pairing_busy(busy);
        }
    }

    /// Looks up the device that shows `code`, to ask the user about it.
    pub fn find_new_device(&self, code: &str) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let code = code.to_string();
        self.set_pairing(None, None, true);
        self.show_dialog_problem("");
        spawn(async move {
            match me.core.pairing_claim(&code).await {
                Ok(found) => me.set_pairing(Some("confirm"), Some(&found.device_name), false),
                Err(error) => {
                    me.set_pairing(Some("show"), None, false);
                    me.show_dialog_problem(&explain::pairing(&error));
                }
            }
        });
    }

    /// The user said yes: the new device gets the account key.
    pub fn approve_new_device(&self) {
        let Some(secret) = self.pairing_secret.borrow().clone() else {
            return;
        };
        let Some(me) = self.me.upgrade() else {
            return;
        };
        self.set_pairing(None, None, true);
        spawn(async move {
            match me.core.pairing_approve(&secret).await {
                Ok(()) => {
                    *me.pairing_secret.borrow_mut() = None;
                    me.set_pairing(Some("done"), None, false);
                }
                Err(error) => {
                    me.set_pairing(Some("show"), None, false);
                    me.show_dialog_problem(&explain::pairing(&error));
                }
            }
        });
    }

    // ----------------------------------------------------------- dialogs

    pub fn open_dialog(&self, dialog: &str) {
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_dialog(dialog.into());
            shell.set_dialog_problem("".into());
            shell.set_kit_revealed(false);
            shell.set_devices(ModelRc::default());
        }
        if dialog == "devices" {
            self.load_devices();
        }
        if dialog == "add-device" {
            self.show_pairing_code();
        }
    }

    pub fn close_dialog(&self) {
        self.end_pairing();
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_dialog("".into());
            // Do not keep the recovery phrase on screen longer than shown.
            shell.set_kit_revealed(false);
            shell.set_kit_phrase("".into());
            shell.set_kit_qr(slint::Image::default());
            shell.set_kit_account("".into());
            shell.set_kit_server("".into());
        }
    }

    fn show_dialog_problem(&self, problem: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_dialog_problem(problem.into());
        }
    }

    pub fn reveal_kit(&self) {
        match self.core.recovery_kit() {
            Ok(kit) => {
                if let Some(ui) = self.ui.upgrade() {
                    let shell = ui.global::<Shell>();
                    shell.set_kit_server(kit.server_url.as_str().into());
                    shell.set_kit_account(kit.account_id.as_str().into());
                    shell.set_kit_phrase(kit.phrase.as_str().into());
                    shell.set_kit_qr(crate::qr::qr_image(&kit.qr_text()));
                    shell.set_kit_revealed(true);
                }
            }
            Err(error) => self.show_dialog_problem(&explain::workspace(&error)),
        }
    }

    fn load_devices(&self) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_devices_loading(true);
        }
        spawn(async move {
            let result = me.core.list_devices().await;
            let Some(ui) = me.ui.upgrade() else {
                return;
            };
            let shell = ui.global::<Shell>();
            shell.set_devices_loading(false);
            match result {
                Ok(devices) => {
                    let rows: Vec<DeviceItem> = devices
                        .into_iter()
                        .map(|d| DeviceItem {
                            detail: format!(
                                "Added {} · last seen {}",
                                day_of(&d.created_at),
                                day_of(&d.last_seen_at)
                            )
                            .into(),
                            id: d.device_id.into(),
                            name: d.name.into(),
                            current: d.current,
                        })
                        .collect();
                    shell.set_devices(ModelRc::new(VecModel::from(rows)));
                }
                Err(error) => shell.set_dialog_problem(explain::workspace(&error).into()),
            }
        });
    }

    pub fn revoke_device(&self, device_id: &str) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let device_id = device_id.to_string();
        spawn(async move {
            match me.core.revoke_device(&device_id).await {
                Ok(()) => me.load_devices(),
                Err(error) => me.show_dialog_problem(&explain::workspace(&error)),
            }
        });
    }

    /// Deletes the whole account on the server, then leaves to the welcome
    /// screen. On failure (offline, an older server) nothing changes here.
    pub fn delete_account(&self) {
        if self.busy.replace(true) {
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_busy(true);
            shell.set_dialog_problem("".into());
        }
        spawn(async move {
            if let Some(editor) = me.editor() {
                editor.flush().await;
            }
            me.sync.stop();
            let result = me.core.delete_account().await;
            me.busy.set(false);
            if let Some(ui) = me.ui.upgrade() {
                ui.global::<Shell>().set_busy(false);
            }
            match result {
                Ok(()) => {
                    me.close_dialog();
                    me.tabs.borrow_mut().clear();
                    me.select(None);
                    (me.on_signed_out)();
                }
                Err(error) => {
                    me.sync.start();
                    me.show_dialog_problem(&explain::delete_account(&error));
                }
            }
        });
    }

    /// Removes the account from this computer and tells the server to
    /// forget this device.
    pub fn sign_out(&self) {
        if self.busy.replace(true) {
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_busy(true);
        }
        spawn(async move {
            if let Some(editor) = me.editor() {
                editor.flush().await;
            }
            me.sync.stop();
            me.presence.stop();
            me.stop_listening();
            let result = me.core.sign_out(true).await;
            me.busy.set(false);
            if let Some(ui) = me.ui.upgrade() {
                ui.global::<Shell>().set_busy(false);
            }
            match result {
                Ok(()) => {
                    me.close_dialog();
                    me.tabs.borrow_mut().clear();
                    me.select(None);
                    (me.on_signed_out)();
                }
                Err(error) => {
                    me.sync.start();
                    me.show_dialog_problem(&explain::workspace(&error));
                }
            }
        });
    }
}

fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Tags in rows that fit the sidebar; Slint has no wrapping layout. The
/// width of a chip is estimated from its characters (12.5px text, padding).
fn tag_rows(tags: Vec<(String, usize)>) -> Vec<TagRow> {
    let mut rows: Vec<Vec<TagItem>> = Vec::new();
    let mut width = 0.0;
    for (name, n) in tags {
        let chip = 7.0 * (name.chars().count() + 1) as f32 + 19.0;
        if rows.is_empty() || width + chip > TAG_ROW_WIDTH {
            rows.push(Vec::new());
            width = 0.0;
        }
        width += chip + 5.6;
        if let Some(row) = rows.last_mut() {
            row.push(TagItem {
                name: name.into(),
                count: count(n),
            });
        }
    }
    rows.into_iter()
        .map(|tags| TagRow {
            tags: ModelRc::new(VecModel::from(tags)),
        })
        .collect()
}

/// "Poco F2" or "Poco F2, PC123": the devices in a note, for its chip.
fn names(peers: &[&notes_core::Peer]) -> String {
    let mut names: Vec<&str> = peers.iter().map(|p| p.name.as_str()).collect();
    names.dedup();
    names.join(", ")
}
