//! The shell driven inside the test process: the real window on Slint's
//! testing backend (no screen, no input devices), the real core on an
//! in-memory platform that is signed in but has no network. Keys are
//! dispatched to the window as Slint key events; nothing leaves the process.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use notes_core::hal::{
    Entropy, FileStore, HalError, HttpRequest, HttpResponse, HttpTransport, NetworkMonitor,
    SecureStore, TimeSource,
};
use notes_core::Core;
use slint::{ComponentHandle, Model};

use crate::tasks::run_pending;
use crate::ui::{AppWindow, Shell};
use crate::workspace::Workspace;

/// Files and secrets in memory, a session already stored, no network.
struct TestPlatform {
    files: RefCell<BTreeMap<String, Vec<u8>>>,
    secrets: RefCell<BTreeMap<String, Vec<u8>>>,
    seed: Cell<u64>,
}

impl TestPlatform {
    fn signed_in() -> Self {
        let session = r#"{"server_url":"https://notes.invalid","account_id":"11111111-1111-4111-8111-111111111111","device_id":"22222222-2222-4222-8222-222222222222","token":"t","account_key":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}"#;
        Self {
            files: RefCell::new(BTreeMap::new()),
            secrets: RefCell::new(BTreeMap::from([(
                "session".to_string(),
                session.as_bytes().to_vec(),
            )])),
            seed: Cell::new(0x9e37_79b9_7f4a_7c15),
        }
    }
}

impl HttpTransport for TestPlatform {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, HalError> {
        Err(HalError("no network in tests".into()))
    }
}

impl FileStore for TestPlatform {
    async fn file_read(&self, name: &str) -> Result<Option<Vec<u8>>, HalError> {
        Ok(self.files.borrow().get(name).cloned())
    }
    async fn file_write(&self, name: &str, data: &[u8]) -> Result<(), HalError> {
        self.files.borrow_mut().insert(name.into(), data.to_vec());
        Ok(())
    }
    async fn file_remove(&self, name: &str) -> Result<(), HalError> {
        self.files.borrow_mut().remove(name);
        Ok(())
    }
    async fn file_list(&self, prefix: &str) -> Result<Vec<String>, HalError> {
        Ok(self
            .files
            .borrow()
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }
}

impl SecureStore for TestPlatform {
    async fn secret_get(&self, name: &str) -> Result<Option<Vec<u8>>, HalError> {
        Ok(self.secrets.borrow().get(name).cloned())
    }
    async fn secret_put(&self, name: &str, data: &[u8]) -> Result<(), HalError> {
        self.secrets.borrow_mut().insert(name.into(), data.to_vec());
        Ok(())
    }
    async fn secret_remove(&self, name: &str) -> Result<(), HalError> {
        self.secrets.borrow_mut().remove(name);
        Ok(())
    }
}

impl TimeSource for TestPlatform {
    fn now_ms(&self) -> i64 {
        crate::now_ms()
    }
}

impl NetworkMonitor for TestPlatform {
    fn is_online(&self) -> bool {
        false
    }
}

impl Entropy for TestPlatform {
    fn fill_random(&self, buffer: &mut [u8]) -> Result<(), HalError> {
        // xorshift: enough for ids in a test, never for keys.
        for byte in buffer {
            let mut x = self.seed.get();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.seed.set(x);
            *byte = x as u8;
        }
        Ok(())
    }
}

struct Fixture {
    window: AppWindow,
    core: Rc<Core<TestPlatform>>,
    workspace: Rc<Workspace<TestPlatform>>,
    _app: Rc<crate::app::App<TestPlatform>>,
}

impl Fixture {
    /// The whole app, as `run` builds it, with its callbacks connected.
    /// A desktop-sized window.
    fn new() -> Self {
        Self::sized(1280.0, 820.0)
    }

    /// `width` below 900 gives the phone layout.
    fn sized(width: f32, height: f32) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        window
            .window()
            .set_size(slint::LogicalSize::new(width, height));
        crate::art::icons().install(&window.global::<crate::ui::Icons>());
        window.show().unwrap();
        window
            .window()
            .dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));
        let app = crate::app::App::new(&window, 0, Default::default(), None);
        app.start(TestPlatform::signed_in());
        run_pending();
        let core = app.core_for_tests().expect("the core opened");
        let workspace = app.workspace_for_tests().expect("signed in");
        assert_eq!(window.global::<Shell>().get_screen(), "workspace");
        Self {
            window,
            core,
            workspace,
            _app: app,
        }
    }

    /// Lets queued work, debounced saves included, reach the core.
    fn settle(&self) {
        for _ in 0..3 {
            run_pending();
            // Without a renderer nothing walks the element tree; this does,
            // so conditional and repeated elements (a new block) come to life.
            let _ = i_slint_backend_testing::ElementHandle::find_by_element_type_name(
                &self.window,
                "TextInput",
            )
            .count();
            run_pending();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(400));
            slint::platform::update_timers_and_animations();
            run_pending();
        }
    }

    fn new_note(&self) -> String {
        self.workspace.new_note();
        self.settle();
        self.window.global::<Shell>().get_selected_id().to_string()
    }

    /// The note in the core: (kind, text, done) per block.
    fn blocks(&self, note_id: &str) -> Vec<(String, String, bool)> {
        let note = self.core.get_note(note_id).expect("the note exists");
        note.blocks
            .into_iter()
            .map(|b| {
                let done = b.attrs.get("done").is_some_and(|d| d == "true");
                (b.kind, b.text, done)
            })
            .collect()
    }

    /// Each character as a key press and release, as a keyboard sends it.
    fn typed(&self, keys: &str) {
        use slint::platform::WindowEvent;
        for c in keys.chars() {
            let text: slint::SharedString = c.to_string().into();
            self.window
                .window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            self.window
                .window()
                .dispatch_event(WindowEvent::KeyReleased { text });
            run_pending();
        }
        self.settle();
    }
}

fn row(kind: &str, text: &str) -> (String, String, bool) {
    (kind.to_string(), text.to_string(), false)
}

/// The editor's view model, called as the key handlers call it.
#[test]
fn editing_through_the_view_model() {
    let fx = Fixture::new();
    let note = fx.new_note();
    let editor = fx.workspace.editor().expect("the new note is open");
    let shell = fx.window.global::<Shell>();
    let first = shell.get_blocks().row_data(0).unwrap().id.to_string();

    // A shortcut at the start of a paragraph turns it into a heading.
    editor.block_edited(&first, "# Day one", 9);
    // Enter at the end, then typing at once: the text lands in the new block,
    // even though the core has not created it yet.
    editor.split_block(&first, 9);
    let second = shell.get_blocks().row_data(1).unwrap().id.to_string();
    assert!(second.starts_with("local-"));
    editor.block_edited(&second, "[] Book the ryokan", 18);
    editor.split_block(&second, 99);
    let third = shell.get_blocks().row_data(2).unwrap().id.to_string();
    editor.block_edited(&third, "Pack the passes", 15);
    // Enter in an empty list item ends the list.
    editor.split_block(&third, 99);
    let fourth = shell.get_blocks().row_data(3).unwrap().id.to_string();
    editor.split_block(&fourth, 0);
    assert_eq!(shell.get_blocks().row_data(3).unwrap().kind, "paragraph");
    fx.settle();
    assert_eq!(
        fx.blocks(&note),
        [
            row("heading", "Day one"),
            row("todo", "Book the ryokan"),
            row("todo", "Pack the passes"),
            row("paragraph", ""),
        ]
    );

    // The slash menu: "/quo", Enter.
    let ids: Vec<String> = (0..4)
        .map(|i| shell.get_blocks().row_data(i).unwrap().id.to_string())
        .collect();
    editor.block_edited(&ids[3], "/quo", 4);
    assert_eq!(shell.get_menu_kind(), "slash");
    assert_eq!(shell.get_menu_options().row_data(0).unwrap().label, "Quote");
    editor.pick_menu(-1);
    assert_eq!(shell.get_menu_kind(), "");
    editor.block_edited(&ids[3], "The gates are empty before six.", 31);
    // Link suggestions: arrow down to the second entry, Enter.
    fx.workspace.new_note();
    fx.settle();
    let other = fx.workspace.editor().unwrap();
    other.title_edited("Ryokan shortlist");
    fx.settle();
    fx.workspace.select(Some(note.clone()));
    let editor = fx.workspace.editor().unwrap();
    // Reopened from the core: the blocks have the core's ids now.
    let ids: Vec<String> = (0..4)
        .map(|i| shell.get_blocks().row_data(i).unwrap().id.to_string())
        .collect();
    editor.split_block(&ids[3], 99);
    let fifth = shell.get_blocks().row_data(4).unwrap().id.to_string();
    editor.block_edited(&fifth, "See [[ry", 8);
    assert_eq!(shell.get_menu_kind(), "links");
    let offered: Vec<String> = (0..shell.get_menu_options().row_count())
        .map(|i| {
            shell
                .get_menu_options()
                .row_data(i)
                .unwrap()
                .label
                .to_string()
        })
        .collect();
    assert_eq!(offered, ["Ryokan shortlist", "ry"]);
    editor.move_menu(1);
    editor.move_menu(1);
    assert_eq!(shell.get_menu_index(), 0);
    editor.pick_menu(-1);
    // Backspace at the start of a paragraph joins it to the block above.
    editor.split_block(&fifth, 0);
    let sixth = shell.get_blocks().row_data(4).unwrap().id.to_string();
    editor.merge_block(&sixth);
    fx.settle();
    let blocks = fx.blocks(&note);
    assert_eq!(blocks[3], row("quote", "The gates are empty before six."));
    assert_eq!(blocks[4], row("paragraph", "See [[Ryokan shortlist]]"));
    assert_eq!(blocks.len(), 5);

    // Done to-dos.
    let todo = shell.get_blocks().row_data(1).unwrap().id.to_string();
    editor.toggle_done(&todo);
    fx.settle();
    assert!(fx.blocks(&note)[1].2);
}

/// A picked picture: encrypted into the note, decrypted again and shown.
#[test]
fn attaching_a_picture() {
    let fx = Fixture::new();
    let note = fx.new_note();
    let editor = fx.workspace.editor().unwrap();
    editor.attach(vec![crate::PickedFile {
        name: "Shrine.png".into(),
        data: include_bytes!("../ui/art/empty.png").to_vec(),
    }]);
    fx.settle();
    let blocks = fx.blocks(&note);
    assert_eq!(
        blocks.last().map(|b| (b.0.as_str(), b.1.as_str())),
        Some(("attachment", "Shrine.png"))
    );
    let shell = fx.window.global::<Shell>();
    let rows = shell.get_blocks();
    let row = rows.row_data(rows.row_count() - 1).unwrap();
    assert!(row.has_image, "{}", row.file_problem);
    assert_eq!(row.image.size().width, 640);
    assert!(row.file_detail.ends_with("KB"));

    // Saving a copy hands the decrypted file and its name to the platform.
    let saved: Rc<RefCell<Option<(String, usize)>>> = Rc::default();
    let into = saved.clone();
    let saver: crate::FileSaver = Rc::new(move |name, data| {
        *into.borrow_mut() = Some((name, data.len()));
        Box::pin(async { Ok(true) })
    });
    editor.save_attachment(&row.id, saver);
    fx.settle();
    let original = include_bytes!("../ui/art/empty.png").len();
    assert_eq!(*saved.borrow(), Some(("Shrine.png".to_string(), original)));
}

/// The palette's keys: arrows move, Enter runs.
#[test]
fn palette_keys() {
    let fx = Fixture::new();
    fx.new_note();
    let shell = fx.window.global::<Shell>();
    fx.workspace.open_palette();
    assert!(shell.get_palette_open());
    fx.workspace.palette_query("graph");
    assert_eq!(
        shell.get_palette_rows().row_data(0).unwrap().label,
        "Show the graph of linked notes"
    );
    fx.workspace.palette_move(1);
    fx.workspace.palette_move(-1);
    fx.workspace.palette_run(-1);
    assert!(!shell.get_palette_open());
    assert_eq!(shell.get_view(), "graph");
    assert_eq!(shell.get_graph_dots().row_count(), 1);
}

/// Real key events to the window: the title, Enter into the first block,
/// a shortcut, a list that goes on and ends, Backspace.
#[test]
fn key_events_in_the_window() {
    typing(Fixture::new());
}

/// The same on a phone-sized window, where the note fills the screen.
#[test]
fn key_events_on_a_phone() {
    let fx = Fixture::sized(390.0, 844.0);
    typing(fx);
}

/// The phone's formatting bar shows the kind of the block with the caret.
#[test]
fn formatting_bar_follows_the_caret() {
    let fx = Fixture::sized(390.0, 844.0);
    let shell = fx.window.global::<Shell>();
    fx.workspace.new_todo_note();
    fx.settle();
    assert_eq!(shell.get_focused_kind(), "todo");
    // A shortcut changes the kind of the block being typed in.
    fx.typed("\n\n# Day");
    assert_eq!(shell.get_focused_kind(), "heading");
    // The bar's buttons switch the kind, and back.
    shell.invoke_format_block("quote".into());
    fx.settle();
    assert_eq!(shell.get_focused_kind(), "quote");
    shell.invoke_format_block("quote".into());
    fx.settle();
    assert_eq!(shell.get_focused_kind(), "paragraph");
}

fn typing(fx: Fixture) {
    let note = fx.new_note();
    // Typed in one go, key by key: Enter in the title goes on in the first
    // block; "# " makes a heading; text typed right after Enter lands in the
    // new block; a to-do list goes on and an empty item ends it.
    fx.typed("Kyoto plan\n# Day one\n[] Book the ryokan\nPack the passes\n\nLast line");
    // Backspace through the line and once more at its start: joined.
    fx.typed(&"\u{8}".repeat(10));
    assert_eq!(fx.core.get_note(&note).unwrap().title, "Kyoto plan");
    assert_eq!(
        fx.blocks(&note),
        [
            row("heading", "Day one"),
            row("todo", "Book the ryokan"),
            row("todo", "Pack the passes")
        ]
    );
    // The slash menu by keys; link suggestions with the arrow keys and Enter.
    let down = "\u{F701}";
    fx.typed(&format!("\n\n/quo\nThe gates\nSee [[Pa{down}\n"));
    let blocks = fx.blocks(&note);
    assert_eq!(blocks[3], row("quote", "The gates"));
    assert_eq!(blocks[4], row("paragraph", "See [[Pa]]"));
}
