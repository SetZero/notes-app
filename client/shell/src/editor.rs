//! One open note: its title, folder, tags, pin and blocks, and every way to
//! change them. Mirrors the web app's EditorViewModel.
//!
//! Typing changes the state here at once and is written to the core a moment
//! later; structural edits (new block, split, join, delete, kind) are written
//! right away. All writes go through one queue, so they reach the core in the
//! order the user made them.
//!
//! A new block (Enter, a click below the note) is on screen at once under a
//! local id, so whatever is typed next lands in it; the queue creates it in
//! the core and remembers the core's id for it. Jobs read a block's latest
//! text when they run, not when they were queued.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::Duration;

use notes_core::hal::Platform;
use notes_core::{BlockView, Core, CoreError, MAX_ATTACHMENT_BYTES};
use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer,
    TimerMode, VecModel,
};

use crate::explain;
use crate::model::{
    block_markers, clean_folder, complete_link, floor_char_boundary, link_suggestions,
    link_targets, parse_tags, plural, readable_size, shortcut, slash_items, word_count, SlashItem,
};
use crate::tasks::{sleep, spawn};
use crate::ui::{AppWindow, BlockItem, LinkTarget, MenuOption, OutlineItem, Shell};
use crate::PickedFile;

const SAVE_DELAY: Duration = Duration::from_millis(350);
/// While another device has the note open: it sees the typing as it goes.
const SAVE_DELAY_TOGETHER: Duration = Duration::from_millis(80);
/// The key of the title among the pending saves; block ids are UUIDs.
pub const TITLE: &str = "title";
/// Kinds that continue on the next line after Enter, as lists do.
const CONTINUING: [&str; 3] = ["todo", "bullet", "numbered"];
/// Pictures larger than this are shown scaled down.
const MAX_PICTURE_PIXELS: u32 = 1600;

struct EditorState {
    title: String,
    folder: String,
    tags: Vec<String>,
    pinned: bool,
    blocks: Vec<BlockView>,
    gone: bool,
}

enum Menu {
    Slash {
        block: String,
        items: Vec<SlashItem>,
        index: usize,
    },
    Links {
        block: String,
        start: usize,
        end: usize,
        titles: Vec<String>,
        index: usize,
    },
}

/// A decrypted picture, or why there is none.
enum Media {
    Loading,
    Picture(Image),
    Problem(String),
}

enum Job {
    Title,
    /// Writes the block's latest content.
    Block(String),
    Folder(String),
    Tags(Vec<String>),
    Pinned(bool),
    /// Creates the block that is on screen under a local id.
    Create {
        local: String,
        after: Option<String>,
    },
    Attach {
        after: Option<String>,
        file: PickedFile,
    },
    Delete(String),
    /// Show what another device changed. Not a local change.
    Reload,
}

type FocusHook = Box<dyn Fn(&str, usize)>;

/// What the editor needs from the workspace around it.
pub struct EditorHooks {
    /// After every write to the core.
    pub local_change: Box<dyn Fn()>,
    /// Put the caret into a block (or [`TITLE`]) at a byte offset.
    pub focus: FocusHook,
    /// The title of this note was saved: the tabs and backlinks change.
    pub title_changed: Box<dyn Fn()>,
    /// Whether a note with this title exists (for links).
    pub title_exists: Box<dyn Fn(&str) -> bool>,
    /// The titles of all notes, for link suggestions.
    pub titles: Box<dyn Fn() -> Vec<String>>,
    /// The caret moved (typing, keys, a click, another block).
    pub caret_moved: Box<dyn Fn()>,
}

/// Another device's caret, for the block it is in.
#[derive(Clone)]
pub struct PeerCaret {
    /// The core's id of the block.
    pub block_id: String,
    pub name: String,
    /// In characters.
    pub offset: usize,
    pub color: slint::Color,
}

pub struct Editor<P: Platform + 'static> {
    core: Rc<Core<P>>,
    ui: slint::Weak<AppWindow>,
    me: Weak<Self>,
    /// The window's list of blocks, shared by whichever note is open.
    model: Rc<VecModel<BlockItem>>,
    note_id: String,
    state: RefCell<EditorState>,
    /// Core ids of blocks created here, by their local id.
    aliases: RefCell<HashMap<String, String>>,
    next_local: Cell<u32>,
    menu: RefCell<Option<Menu>>,
    media: RefCell<HashMap<String, Media>>,
    /// Pending saves, by block id (or [`TITLE`]).
    timers: RefCell<HashMap<String, Timer>>,
    queue: RefCell<VecDeque<Job>>,
    running: Cell<bool>,
    /// False once another note was opened: then nothing here touches the window.
    shown: Cell<bool>,
    hooks: EditorHooks,
    /// The block with the caret, for the phone's formatting bar.
    focused: RefCell<Option<String>>,
    /// Where the caret is in the focused block, in characters.
    caret: Cell<usize>,
    /// Other devices' carets in this note.
    peers: RefCell<Vec<PeerCaret>>,
}

impl<P: Platform + 'static> Editor<P> {
    /// Saves sooner while other devices have the note open.
    fn save_delay(&self) -> Duration {
        if self.peers.borrow().is_empty() {
            SAVE_DELAY
        } else {
            SAVE_DELAY_TOGETHER
        }
    }
}

impl<P: Platform + 'static> Editor<P> {
    /// Opens the note and shows it.
    pub fn open(
        core: Rc<Core<P>>,
        ui: slint::Weak<AppWindow>,
        model: Rc<VecModel<BlockItem>>,
        note_id: &str,
        hooks: EditorHooks,
    ) -> Rc<Self> {
        let state = match core.get_note(note_id) {
            Some(note) => EditorState {
                title: note.title,
                folder: note.folder,
                tags: note.tags,
                pinned: note.pinned,
                blocks: note.blocks,
                gone: false,
            },
            None => EditorState {
                title: String::new(),
                folder: String::new(),
                tags: Vec::new(),
                pinned: false,
                blocks: Vec::new(),
                gone: true,
            },
        };
        let editor = Rc::new_cyclic(|me| Self {
            core,
            ui,
            me: me.clone(),
            model,
            note_id: note_id.to_string(),
            state: RefCell::new(state),
            aliases: RefCell::new(HashMap::new()),
            next_local: Cell::new(0),
            menu: RefCell::new(None),
            media: RefCell::new(HashMap::new()),
            timers: RefCell::new(HashMap::new()),
            queue: RefCell::new(VecDeque::new()),
            running: Cell::new(false),
            shown: Cell::new(true),
            hooks,
            focused: RefCell::new(None),
            caret: Cell::new(0),
            peers: RefCell::new(Vec::new()),
        });
        editor.show_fields();
        editor.show_blocks();
        editor.show_menu();
        editor
    }

    pub fn title(&self) -> String {
        self.state.borrow().title.clone()
    }

    pub fn note_id(&self) -> &str {
        &self.note_id
    }

    /// Where this device is in the note, for the other devices: the block
    /// with the caret (once the core knows it) and the caret in it.
    pub fn here(&self) -> notes_core::Here {
        let block_id = self
            .focused
            .borrow()
            .as_ref()
            .filter(|id| !self.is_pending_local(id) && self.index_of(id).is_some())
            .map(|id| self.core_id(id));
        notes_core::Here {
            note_id: self.note_id.clone(),
            offset: if block_id.is_some() {
                u32::try_from(self.caret.get()).unwrap_or(u32::MAX)
            } else {
                0
            },
            block_id,
        }
    }

    /// Shows the other devices' carets that are in this note.
    pub fn set_peers(&self, peers: Vec<PeerCaret>) {
        *self.peers.borrow_mut() = peers;
        self.show_blocks();
    }

    /// The caret moved in a block without typing; `caret` is a byte offset.
    pub fn block_caret(&self, block_id: &str, caret: usize) {
        let Some(block) = self.latest(block_id) else {
            return;
        };
        *self.focused.borrow_mut() = Some(block_id.to_string());
        self.caret.set(chars_before(&block.text, caret));
        (self.hooks.caret_moved)();
    }

    fn new_local_id(&self) -> String {
        let n = self.next_local.get() + 1;
        self.next_local.set(n);
        format!("local-{n}")
    }

    /// The id the core knows a block by.
    fn core_id(&self, block_id: &str) -> String {
        self.aliases
            .borrow()
            .get(block_id)
            .cloned()
            .unwrap_or_else(|| block_id.to_string())
    }

    /// The id the window knows a block from the core by.
    fn view_id(&self, core_id: &str) -> String {
        self.aliases
            .borrow()
            .iter()
            .find(|(_, c)| c.as_str() == core_id)
            .map(|(local, _)| local.clone())
            .unwrap_or_else(|| core_id.to_string())
    }

    fn index_of(&self, block_id: &str) -> Option<usize> {
        self.state
            .borrow()
            .blocks
            .iter()
            .position(|b| b.block_id == block_id)
    }

    // ------------------------------------------------------------ typing

    pub fn title_edited(&self, title: &str) {
        self.state.borrow_mut().title = title.replace(['\r', '\n'], " ");
        self.schedule(TITLE);
        self.show_side();
    }

    /// `caret` is a byte offset into `text`.
    pub fn block_edited(&self, block_id: &str, text: &str, caret: usize) {
        let Some(index) = self.index_of(block_id) else {
            return;
        };
        let kind = self.state.borrow().blocks[index].kind.clone();
        let converted = if kind == "paragraph" {
            shortcut(text)
        } else {
            None
        };
        match converted {
            Some((new_kind, rest)) => {
                let removed = text.len() - rest.len();
                {
                    let mut state = self.state.borrow_mut();
                    let block = &mut state.blocks[index];
                    block.kind = new_kind.to_string();
                    block.text = rest.to_string();
                }
                self.show_blocks();
                (self.hooks.focus)(block_id, caret.saturating_sub(removed));
                self.update_menus(block_id, new_kind, rest, 0);
            }
            None => {
                self.state.borrow_mut().blocks[index].text = text.to_string();
                self.update_menus(block_id, &kind, text, caret);
            }
        }
        *self.focused.borrow_mut() = Some(block_id.to_string());
        self.caret.set(chars_before(text, caret));
        (self.hooks.caret_moved)();
        self.schedule(block_id);
        self.show_side();
    }

    /// Moves the note into a folder ("Work/Plans"), or out of all with "".
    pub fn folder_committed(&self, typed: &str) {
        let folder = clean_folder(typed);
        if folder == self.state.borrow().folder {
            return;
        }
        self.state.borrow_mut().folder = folder.clone();
        if folder != typed {
            self.show_fields();
        }
        self.enqueue(Job::Folder(folder));
    }

    pub fn add_tag(&self, typed: &str) {
        let tags = {
            let state = self.state.borrow();
            let mut tags = state.tags.clone();
            for tag in parse_tags(typed) {
                if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                    tags.push(tag);
                }
            }
            if tags == state.tags {
                return;
            }
            tags
        };
        self.state.borrow_mut().tags = tags.clone();
        self.show_tags();
        self.enqueue(Job::Tags(tags));
    }

    pub fn remove_tag(&self, tag: &str) {
        let tags: Vec<String> = {
            let state = self.state.borrow();
            state.tags.iter().filter(|t| *t != tag).cloned().collect()
        };
        self.state.borrow_mut().tags = tags.clone();
        self.show_tags();
        self.enqueue(Job::Tags(tags));
    }

    pub fn toggle_pin(&self) {
        let pinned = {
            let mut state = self.state.borrow_mut();
            state.pinned = !state.pinned;
            state.pinned
        };
        if let Some(ui) = self.visible_ui() {
            ui.global::<Shell>().set_note_pinned(pinned);
        }
        self.enqueue(Job::Pinned(pinned));
    }

    // ------------------------------------------------------------- menus

    /// Opens, filters or closes the slash menu and the link suggestions.
    fn update_menus(&self, block_id: &str, kind: &str, text: &str, caret: usize) {
        let previous_index = |same: bool, index: usize, len: usize| {
            if same {
                index.min(len.saturating_sub(1))
            } else {
                0
            }
        };
        let old = self.menu.borrow_mut().take();
        let mut menu = None;
        if kind != "code" && kind != "attachment" {
            if let Some(items) = slash_items(text) {
                let index = match &old {
                    Some(Menu::Slash { block, index, .. }) => {
                        previous_index(block == block_id, *index, items.len())
                    }
                    _ => 0,
                };
                menu = Some(Menu::Slash {
                    block: block_id.to_string(),
                    items,
                    index,
                });
            } else {
                let titles = (self.hooks.titles)();
                let own = self.title();
                if let Some((start, offered)) =
                    link_suggestions(text, caret, titles.iter().map(String::as_str), &own)
                {
                    let index = match &old {
                        Some(Menu::Links { block, index, .. }) => {
                            previous_index(block == block_id, *index, offered.len())
                        }
                        _ => 0,
                    };
                    menu = Some(Menu::Links {
                        block: block_id.to_string(),
                        start,
                        end: floor_char_boundary(text, caret),
                        titles: offered,
                        index,
                    });
                }
            }
        }
        *self.menu.borrow_mut() = menu;
        self.show_menu();
    }

    /// Arrow keys in an open menu.
    pub fn move_menu(&self, direction: i32) {
        {
            let mut menu = self.menu.borrow_mut();
            let (index, len) = match menu.as_mut() {
                Some(Menu::Slash { index, items, .. }) => (index, items.len()),
                Some(Menu::Links { index, titles, .. }) => (index, titles.len()),
                None => return,
            };
            if len == 0 {
                return;
            }
            *index = (*index as i32 + direction).rem_euclid(len as i32) as usize;
        }
        self.show_menu();
    }

    pub fn close_menu(&self) {
        if self.menu.borrow_mut().take().is_some() {
            self.show_menu();
        }
    }

    /// Enter or a click in a menu; `index` -1 for the highlighted entry.
    pub fn pick_menu(&self, index: i32) {
        let Some(menu) = self.menu.borrow_mut().take() else {
            return;
        };
        self.show_menu();
        match menu {
            Menu::Slash {
                block,
                items,
                index: current,
            } => {
                let pick = if index < 0 { current } else { index as usize };
                let Some(item) = items.get(pick) else {
                    return;
                };
                {
                    let mut state = self.state.borrow_mut();
                    let Some(target) = state.blocks.iter_mut().find(|b| b.block_id == block) else {
                        return;
                    };
                    target.kind = item.kind.to_string();
                    target.text.clear();
                    target.attrs = BTreeMap::new();
                }
                self.show_blocks();
                self.save_now(&block);
                (self.hooks.focus)(&block, 0);
            }
            Menu::Links {
                block,
                start,
                end,
                titles,
                index: current,
            } => {
                let pick = if index < 0 { current } else { index as usize };
                let Some(title) = titles.get(pick) else {
                    return;
                };
                let caret = {
                    let mut state = self.state.borrow_mut();
                    let Some(target) = state.blocks.iter_mut().find(|b| b.block_id == block) else {
                        return;
                    };
                    let (text, caret) = complete_link(&target.text, start, end, title);
                    target.text = text;
                    caret
                };
                self.show_blocks();
                self.schedule(&block);
                (self.hooks.focus)(&block, caret);
            }
        }
    }

    fn show_menu(&self) {
        let Some(ui) = self.visible_ui() else {
            return;
        };
        let shell = ui.global::<Shell>();
        let menu = self.menu.borrow();
        let (kind, block, options, index): (&str, String, Vec<MenuOption>, usize) =
            match menu.as_ref() {
                Some(Menu::Slash {
                    block,
                    items,
                    index,
                }) => (
                    "slash",
                    block.clone(),
                    items
                        .iter()
                        .map(|i| MenuOption {
                            label: i.label.into(),
                            hint: i.hint.into(),
                        })
                        .collect(),
                    *index,
                ),
                Some(Menu::Links {
                    block,
                    titles,
                    index,
                    ..
                }) => (
                    "links",
                    block.clone(),
                    titles
                        .iter()
                        .map(|t| MenuOption {
                            label: t.as_str().into(),
                            hint: SharedString::new(),
                        })
                        .collect(),
                    *index,
                ),
                None => ("", String::new(), Vec::new(), 0),
            };
        shell.set_menu_kind(kind.into());
        shell.set_menu_block(block.into());
        shell.set_menu_options(ModelRc::new(VecModel::from(options)));
        shell.set_menu_index(i32::try_from(index).unwrap_or(0));
    }

    // --------------------------------------------------------- structure

    pub fn set_kind(&self, block_id: &str, kind: &str) {
        let changed = {
            let mut state = self.state.borrow_mut();
            match state.blocks.iter_mut().find(|b| b.block_id == block_id) {
                Some(block) if block.kind != kind && block.kind != "attachment" => {
                    block.kind = kind.to_string();
                    block.attrs = BTreeMap::new();
                    true
                }
                _ => false,
            }
        };
        if changed {
            // The markers of the following blocks may change too.
            self.show_blocks();
            self.save_now(block_id);
            (self.hooks.focus)(block_id, usize::MAX);
        }
    }

    pub fn toggle_done(&self, block_id: &str) {
        let index = {
            let mut state = self.state.borrow_mut();
            let Some(index) = state
                .blocks
                .iter()
                .position(|b| b.block_id == block_id && b.kind == "todo")
            else {
                return;
            };
            let block = &mut state.blocks[index];
            if block.attrs.get("done").is_some_and(|d| d == "true") {
                block.attrs.remove("done");
            } else {
                block.attrs.insert("done".into(), "true".into());
            }
            index
        };
        self.show_block(index);
        self.save_now(block_id);
    }

    /// Enter: the text after the caret moves into a new block below, which
    /// is on screen (and focused) at once. In an empty list item or heading,
    /// Enter turns it into text instead, which ends the list.
    pub fn split_block(&self, block_id: &str, offset: usize) {
        let Some(index) = self.index_of(block_id) else {
            return;
        };
        self.close_menu();
        let (empty_item, kind) = {
            let state = self.state.borrow();
            let block = &state.blocks[index];
            (
                block.text.is_empty() && block.kind != "paragraph",
                block.kind.clone(),
            )
        };
        if empty_item {
            self.set_kind(block_id, "paragraph");
            (self.hooks.focus)(block_id, 0);
            return;
        }
        let local = self.new_local_id();
        {
            let mut state = self.state.borrow_mut();
            let block = &mut state.blocks[index];
            let offset = floor_char_boundary(&block.text, offset);
            let after_text = block.text.split_off(offset);
            let new_kind = if CONTINUING.contains(&kind.as_str()) {
                kind
            } else {
                "paragraph".to_string()
            };
            state.blocks.insert(
                index + 1,
                BlockView {
                    block_id: local.clone(),
                    kind: new_kind,
                    text: after_text,
                    attrs: BTreeMap::new(),
                },
            );
        }
        self.show_blocks();
        (self.hooks.focus)(&local, 0);
        self.save_now(block_id);
        self.enqueue(Job::Create {
            local,
            after: Some(block_id.to_string()),
        });
    }

    /// Backspace at the very start of a block: a list item or heading turns
    /// into text; text joins the block above.
    pub fn merge_block(&self, block_id: &str) {
        let Some(index) = self.index_of(block_id) else {
            return;
        };
        self.close_menu();
        let kind = self.state.borrow().blocks[index].kind.clone();
        if kind == "attachment" {
            return;
        }
        if kind != "paragraph" {
            self.set_kind(block_id, "paragraph");
            (self.hooks.focus)(block_id, 0);
            return;
        }
        if index == 0 {
            if self.state.borrow().blocks[0].text.is_empty() {
                (self.hooks.focus)(TITLE, usize::MAX);
            }
            return;
        }
        let (previous_id, caret) = {
            let mut state = self.state.borrow_mut();
            if state.blocks[index - 1].kind == "attachment" {
                return;
            }
            let removed = state.blocks.remove(index);
            let previous = &mut state.blocks[index - 1];
            let caret = previous.text.len();
            previous.text.push_str(&removed.text);
            (previous.block_id.clone(), caret)
        };
        self.cancel(block_id);
        self.show_blocks();
        (self.hooks.focus)(&previous_id, caret);
        self.save_now(&previous_id);
        self.enqueue(Job::Delete(block_id.to_string()));
    }

    /// A new empty paragraph at the end, for clicking below the last block.
    pub fn add_at_end(&self) {
        let (last, reuse) = {
            let state = self.state.borrow();
            match state.blocks.last() {
                Some(b) => (
                    Some(b.block_id.clone()),
                    b.kind == "paragraph" && b.text.is_empty(),
                ),
                None => (None, false),
            }
        };
        if let (Some(id), true) = (&last, reuse) {
            (self.hooks.focus)(id, 0);
            return;
        }
        let local = self.new_local_id();
        self.state.borrow_mut().blocks.push(BlockView {
            block_id: local.clone(),
            kind: "paragraph".into(),
            text: String::new(),
            attrs: BTreeMap::new(),
        });
        self.show_blocks();
        (self.hooks.focus)(&local, 0);
        self.enqueue(Job::Create { local, after: last });
    }

    pub fn delete_block(&self, block_id: &str) {
        self.cancel(block_id);
        let neighbour = {
            let mut state = self.state.borrow_mut();
            let Some(index) = state.blocks.iter().position(|b| b.block_id == block_id) else {
                return;
            };
            state.blocks.remove(index);
            state
                .blocks
                .get(index)
                .or_else(|| index.checked_sub(1).and_then(|i| state.blocks.get(i)))
                .map(|b| b.block_id.clone())
        };
        self.show_blocks();
        (self.hooks.focus)(neighbour.as_deref().unwrap_or(TITLE), usize::MAX);
        self.enqueue(Job::Delete(block_id.to_string()));
    }

    /// The caret went into a block.
    pub fn block_focused(&self, block_id: &str) {
        let moved = self.focused.borrow().as_deref() != Some(block_id);
        *self.focused.borrow_mut() = Some(block_id.to_string());
        self.show_focused_kind();
        if moved {
            (self.hooks.caret_moved)();
        }
    }

    fn show_focused_kind(&self) {
        let kind = self
            .focused
            .borrow()
            .as_ref()
            .and_then(|id| self.latest(id))
            .map(|b| b.kind)
            .unwrap_or_default();
        if let Some(ui) = self.visible_ui() {
            ui.global::<Shell>().set_focused_kind(kind.into());
        }
    }

    /// The formatting bar: the focused block becomes `kind`, or text again
    /// if it is that already.
    pub fn format_focused(&self, kind: &str) {
        let Some(id) = self.focused.borrow().clone() else {
            return;
        };
        let Some(block) = self.latest(&id) else {
            return;
        };
        let target = if block.kind == kind {
            "paragraph"
        } else {
            kind
        };
        self.set_kind(&id, target);
        self.show_focused_kind();
    }

    /// The formatting bar's +: a new block of `kind` below the focused one
    /// (or at the end), with the caret in it.
    pub fn insert_kind(&self, kind: &str) {
        let after = self
            .focused
            .borrow()
            .clone()
            .filter(|id| self.index_of(id).is_some())
            .or_else(|| {
                self.state
                    .borrow()
                    .blocks
                    .last()
                    .map(|b| b.block_id.clone())
            });
        let local = self.new_local_id();
        {
            let mut state = self.state.borrow_mut();
            let index = after
                .as_ref()
                .and_then(|a| state.blocks.iter().position(|b| &b.block_id == a))
                .map_or(state.blocks.len(), |i| i + 1);
            state.blocks.insert(
                index,
                BlockView {
                    block_id: local.clone(),
                    kind: kind.to_string(),
                    text: String::new(),
                    attrs: BTreeMap::new(),
                },
            );
        }
        self.show_blocks();
        (self.hooks.focus)(&local, 0);
        self.enqueue(Job::Create { local, after });
    }

    /// Decrypts an attachment and hands it to `save` with its file name.
    pub fn save_attachment(&self, block_id: &str, save: crate::FileSaver) {
        let Some(block) = self.latest(block_id).filter(|b| b.kind == "attachment") else {
            return;
        };
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let core_id = self.core_id(block_id);
        spawn(async move {
            let bytes = match me.core.attachment(&core_id).await {
                Ok(bytes) => bytes,
                Err(error) => {
                    me.show_problem(&explain_media(&error));
                    return;
                }
            };
            if let Err(error) = save(block.text.clone(), bytes).await {
                me.show_problem(&format!("The file could not be saved ({error})."));
            }
        });
    }

    /// Puts the caret at the start of a block (from the outline).
    pub fn focus_block(&self, block_id: &str) {
        (self.hooks.focus)(block_id, 0);
    }

    /// Adds files at the end of the note. Each is encrypted here before
    /// anything is stored or sent.
    pub fn attach(&self, files: Vec<PickedFile>) {
        let mut after = self
            .state
            .borrow()
            .blocks
            .last()
            .map(|b| b.block_id.clone());
        for file in files {
            if file.data.len() > MAX_ATTACHMENT_BYTES {
                self.show_problem(&format!(
                    "\u{201c}{}\u{201d} is larger than 24 MB and cannot be attached.",
                    file.name
                ));
                continue;
            }
            self.enqueue(Job::Attach {
                after: after.take(),
                file,
            });
        }
    }

    // ----------------------------------------------------------- storage

    /// After a sync changed this note: show what the other device did.
    pub fn reload(&self) {
        // Through the queue, so that our own writes are in the core already.
        self.enqueue(Job::Reload);
    }

    /// Another note is opened: write what is still waiting, and stop showing.
    pub fn close(&self) {
        self.shown.set(false);
        self.save_pending();
    }

    /// Writes everything still waiting; returns when the core has it all.
    pub async fn flush(&self) {
        self.save_pending();
        while self.running.get() || !self.queue.borrow().is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    }

    fn save_pending(&self) {
        let keys: Vec<String> = self.timers.borrow().keys().cloned().collect();
        for key in keys {
            self.save_now(&key);
        }
    }

    fn schedule(&self, key: &str) {
        let me = self.me.clone();
        let owned = key.to_string();
        let timer = Timer::default();
        timer.start(TimerMode::SingleShot, self.save_delay(), move || {
            if let Some(me) = me.upgrade() {
                me.save_now(&owned);
            }
        });
        // Replacing the old timer stops it.
        self.timers.borrow_mut().insert(key.to_string(), timer);
    }

    fn cancel(&self, key: &str) {
        self.timers.borrow_mut().remove(key);
    }

    fn save_now(&self, key: &str) {
        self.cancel(key);
        if key == TITLE {
            self.enqueue(Job::Title);
        } else {
            self.enqueue(Job::Block(key.to_string()));
        }
    }

    fn enqueue(&self, job: Job) {
        self.queue.borrow_mut().push_back(job);
        if self.running.replace(true) {
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        spawn(async move {
            loop {
                let next = me.queue.borrow_mut().pop_front();
                let Some(job) = next else {
                    break;
                };
                let local = !matches!(job, Job::Reload);
                let title = matches!(job, Job::Title);
                match me.run(job).await {
                    Ok(()) if local => {
                        (me.hooks.local_change)();
                        if title {
                            (me.hooks.title_changed)();
                        }
                    }
                    Ok(()) => {}
                    Err(error) => me.show_problem(&explain::editor(&error)),
                }
            }
            me.running.set(false);
        });
    }

    fn latest(&self, block_id: &str) -> Option<BlockView> {
        self.state
            .borrow()
            .blocks
            .iter()
            .find(|b| b.block_id == block_id)
            .cloned()
    }

    /// A block id that still waits for its creation in the core.
    fn is_pending_local(&self, block_id: &str) -> bool {
        block_id.starts_with("local-") && !self.aliases.borrow().contains_key(block_id)
    }

    async fn run(&self, job: Job) -> Result<(), CoreError> {
        let core = &self.core;
        match job {
            Job::Title => {
                let title = self.title();
                core.set_title(&self.note_id, &title).await
            }
            Job::Block(block_id) => {
                // Gone (deleted or joined), or not created yet: nothing to write.
                let Some(block) = self.latest(&block_id) else {
                    return Ok(());
                };
                if self.is_pending_local(&block_id) {
                    return Ok(());
                }
                core.update_block(
                    &self.core_id(&block_id),
                    &block.kind,
                    &block.text,
                    block.attrs,
                )
                .await
            }
            Job::Folder(folder) => core.set_folder(&self.note_id, &folder).await,
            Job::Tags(tags) => core.set_tags(&self.note_id, &tags).await,
            Job::Pinned(pinned) => core.set_pinned(&self.note_id, pinned).await,
            Job::Delete(block_id) => {
                if self.is_pending_local(&block_id) {
                    return Ok(());
                }
                core.delete_block(&self.core_id(&block_id)).await
            }
            Job::Create { local, after } => {
                // Deleted again before it reached the core.
                let Some(block) = self.latest(&local) else {
                    return Ok(());
                };
                let after = after.map(|a| self.core_id(&a));
                let kind = if block.kind == "attachment" {
                    "paragraph".to_string()
                } else {
                    block.kind.clone()
                };
                let created = core
                    .insert_block(&self.note_id, after.as_deref(), &kind, &block.text)
                    .await?;
                self.aliases
                    .borrow_mut()
                    .insert(local.clone(), created.block_id.clone());
                // Typed or changed while the creation waited in the queue.
                let now = self.latest(&local).unwrap_or(block);
                if now.kind != created.kind || now.text != created.text || !now.attrs.is_empty() {
                    core.update_block(&created.block_id, &now.kind, &now.text, now.attrs)
                        .await?;
                }
                Ok(())
            }
            Job::Attach { after, file } => {
                let after_core = after.as_ref().map(|a| self.core_id(a));
                let mime = crate::model::mime_for(&file.name);
                let created = core
                    .add_attachment(
                        &self.note_id,
                        after_core.as_deref(),
                        &file.name,
                        mime,
                        &file.data,
                    )
                    .await?;
                {
                    let mut state = self.state.borrow_mut();
                    let index = after
                        .as_ref()
                        .and_then(|a| state.blocks.iter().position(|b| &b.block_id == a))
                        .map_or(state.blocks.len(), |i| i + 1);
                    state.blocks.insert(index, created);
                }
                self.show_blocks();
                Ok(())
            }
            Job::Reload => {
                self.apply_reload();
                Ok(())
            }
        }
    }

    fn apply_reload(&self) {
        let Some(note) = self.core.get_note(&self.note_id) else {
            self.state.borrow_mut().gone = true;
            self.show_fields();
            return;
        };
        {
            let timers = self.timers.borrow();
            let mut blocks: Vec<BlockView> = note
                .blocks
                .into_iter()
                .map(|mut remote| {
                    remote.block_id = self.view_id(&remote.block_id);
                    remote
                })
                .collect();
            let mut state = self.state.borrow_mut();
            // What the user typed and is not saved yet stays as typed; blocks
            // not created in the core yet stay where they are.
            for block in &mut blocks {
                if timers.contains_key(&block.block_id) {
                    if let Some(local) = state.blocks.iter().find(|b| b.block_id == block.block_id)
                    {
                        *block = local.clone();
                    }
                }
            }
            for (i, local) in state.blocks.iter().enumerate() {
                if self.is_pending_local(&local.block_id) {
                    let at = i.min(blocks.len());
                    blocks.insert(at, local.clone());
                }
            }
            state.blocks = blocks;
            if !timers.contains_key(TITLE) {
                state.title = note.title;
            }
            state.folder = note.folder;
            state.tags = note.tags;
            state.pinned = note.pinned;
            state.gone = false;
        }
        self.show_fields();
        self.show_blocks();
    }

    // ------------------------------------------------------------ media

    /// Decrypts the pictures of the note, one after the other.
    fn load_media(&self) {
        let wanted: Vec<String> = {
            let state = self.state.borrow();
            let media = self.media.borrow();
            state
                .blocks
                .iter()
                .filter(|b| b.kind == "attachment")
                .filter(|b| b.attrs.get("mime").is_some_and(|m| m.starts_with("image/")))
                .filter(|b| !media.contains_key(&b.block_id))
                .map(|b| b.block_id.clone())
                .collect()
        };
        if wanted.is_empty() {
            return;
        }
        for id in &wanted {
            self.media.borrow_mut().insert(id.clone(), Media::Loading);
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        spawn(async move {
            for id in wanted {
                let media = match me.core.attachment(&me.core_id(&id)).await {
                    Ok(bytes) => match decode_picture(&bytes) {
                        Some(image) => Media::Picture(image),
                        None => Media::Problem("This picture could not be read.".into()),
                    },
                    Err(error) => Media::Problem(explain_media(&error)),
                };
                me.media.borrow_mut().insert(id, media);
                me.show_blocks();
            }
        });
    }

    // ------------------------------------------------------------ window

    fn visible_ui(&self) -> Option<AppWindow> {
        if self.shown.get() {
            self.ui.upgrade()
        } else {
            None
        }
    }

    /// Title, folder, tags and pin; the inputs take the new text.
    fn show_fields(&self) {
        let Some(ui) = self.visible_ui() else {
            return;
        };
        let (title, folder, pinned, gone) = {
            let state = self.state.borrow();
            (
                state.title.clone(),
                state.folder.clone(),
                state.pinned,
                state.gone,
            )
        };
        let shell = ui.global::<Shell>();
        shell.set_note_title(title.into());
        shell.set_note_folder(folder.into());
        shell.set_note_pinned(pinned);
        shell.set_note_gone(gone);
        shell.set_note_rev(shell.get_note_rev().wrapping_add(1));
        self.show_tags();
    }

    fn show_tags(&self) {
        let Some(ui) = self.visible_ui() else {
            return;
        };
        let tags: Vec<SharedString> = self
            .state
            .borrow()
            .tags
            .iter()
            .map(|t| t.as_str().into())
            .collect();
        ui.global::<Shell>()
            .set_note_tags(ModelRc::new(VecModel::from(tags)));
    }

    /// The outline, the links and the word count beside and below the note.
    fn show_side(&self) {
        let Some(ui) = self.visible_ui() else {
            return;
        };
        let (outline, targets, words) = {
            let state = self.state.borrow();
            let outline: Vec<OutlineItem> = state
                .blocks
                .iter()
                .filter(|b| b.kind == "heading" && !b.text.trim().is_empty())
                .map(|b| OutlineItem {
                    id: b.block_id.as_str().into(),
                    text: b.text.as_str().into(),
                })
                .collect();
            (
                outline,
                link_targets(&state.blocks),
                word_count(&state.title, &state.blocks),
            )
        };
        let shell = ui.global::<Shell>();
        shell.set_outline(ModelRc::new(VecModel::from(outline)));
        let targets: Vec<LinkTarget> = targets
            .into_iter()
            .map(|title| LinkTarget {
                exists: (self.hooks.title_exists)(&title),
                title: title.into(),
            })
            .collect();
        shell.set_link_targets(ModelRc::new(VecModel::from(targets)));
        shell.set_word_status(
            format!(
                "{} · {} min read",
                plural(words, "word"),
                (words / 220).max(1)
            )
            .into(),
        );
    }

    fn rows(&self) -> Vec<BlockItem> {
        let state = self.state.borrow();
        let media = self.media.borrow();
        let peers = self.peers.borrow();
        let markers = block_markers(state.blocks.iter().map(|b| b.kind.as_str()));
        state
            .blocks
            .iter()
            .zip(markers)
            .map(|(block, marker)| {
                let (image, problem) = match media.get(&block.block_id) {
                    Some(Media::Picture(image)) => (Some(image.clone()), String::new()),
                    Some(Media::Problem(problem)) => (None, problem.clone()),
                    Some(Media::Loading) => (None, "Decrypting…".to_string()),
                    None => (None, String::new()),
                };
                let size = block
                    .attrs
                    .get("size")
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(readable_size)
                    .unwrap_or_default();
                let core_id = self.core_id(&block.block_id);
                let peer = peers.iter().find(|p| p.block_id == core_id);
                let (peer_before, peer_line) = match peer {
                    Some(peer) => {
                        let before: String = block.text.chars().take(peer.offset).collect();
                        let line = before.rsplit('\n').next().unwrap_or("").to_string();
                        (before, line)
                    }
                    None => (String::new(), String::new()),
                };
                BlockItem {
                    id: block.block_id.as_str().into(),
                    kind: block.kind.as_str().into(),
                    text: block.text.as_str().into(),
                    done: block.attrs.get("done").is_some_and(|d| d == "true"),
                    marker: marker.into(),
                    has_image: image.is_some(),
                    image: image.unwrap_or_default(),
                    file_detail: size.into(),
                    file_problem: problem.into(),
                    peer_name: peer.map(|p| p.name.as_str()).unwrap_or("").into(),
                    peer_before: peer_before.into(),
                    peer_line: peer_line.into(),
                    peer_color: peer.map(|p| p.color).unwrap_or_default(),
                }
            })
            .collect()
    }

    fn show_blocks(&self) {
        if self.visible_ui().is_none() {
            return;
        }
        let rows = self.rows();
        update_model(&self.model, rows);
        self.show_focused_kind();
        self.show_side();
        self.load_media();
    }

    fn show_block(&self, index: usize) {
        if self.visible_ui().is_none() {
            return;
        }
        if let Some(row) = self.rows().into_iter().nth(index) {
            if index < self.model.row_count() {
                self.model.set_row_data(index, row);
            }
        }
    }

    fn show_problem(&self, problem: &str) {
        if let Some(ui) = self.visible_ui() {
            ui.global::<Shell>().set_editor_problem(problem.into());
        }
    }
}

/// How many characters come before byte `offset` of `text` (the window's
/// carets are byte offsets on character boundaries; past the end counts
/// them all).
pub fn chars_before(text: &str, offset: usize) -> usize {
    text.char_indices().take_while(|(i, _)| *i < offset).count()
}

/// Brings the window's rows up to date, changing only what changed: a row
/// that is replaced loses the caret and what the input shows, so a block
/// being typed in must keep its row.
fn update_model(model: &VecModel<BlockItem>, rows: Vec<BlockItem>) {
    let old: Vec<SharedString> = (0..model.row_count())
        .filter_map(|i| model.row_data(i).map(|r| r.id))
        .collect();
    let new: Vec<SharedString> = rows.iter().map(|r| r.id.clone()).collect();
    if old.len() + 1 == new.len() {
        // One row more: find where it went in.
        let at = (0..new.len())
            .find(|&i| old.get(i) != Some(&new[i]))
            .unwrap_or(old.len());
        if old[at..] == new[at + 1..] {
            model.insert(at, rows[at].clone());
        }
    } else if old.len() == new.len() + 1 {
        let at = (0..old.len())
            .find(|&i| new.get(i) != Some(&old[i]))
            .unwrap_or(new.len());
        if old[at + 1..] == new[at..] {
            model.remove(at);
        }
    }
    let now: Vec<SharedString> = (0..model.row_count())
        .filter_map(|i| model.row_data(i).map(|r| r.id))
        .collect();
    if now != new {
        model.set_vec(rows);
        return;
    }
    for (i, row) in rows.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
}

/// A picture file as an image for the window, scaled down if very large.
pub fn decode_picture(bytes: &[u8]) -> Option<Image> {
    let picture = image::load_from_memory(bytes).ok()?;
    let picture = if picture.width() > MAX_PICTURE_PIXELS || picture.height() > MAX_PICTURE_PIXELS {
        picture.thumbnail(MAX_PICTURE_PIXELS, MAX_PICTURE_PIXELS)
    } else {
        picture
    };
    let rgba = picture.to_rgba8();
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    );
    Some(Image::from_rgba8(buffer))
}

fn explain_media(error: &CoreError) -> String {
    match error.code.as_str() {
        "not_uploaded" => "Not uploaded yet by the device it was added on.".into(),
        "offline" | "network" => "Not on this device yet. It will load when you are online.".into(),
        "corrupt" => "This file failed its integrity check and was not opened.".into(),
        code => format!("The file could not be loaded ({code})."),
    }
}
