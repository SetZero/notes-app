//! The whole app: opening the core, the ways in (recover, new account,
//! join by pairing, a sign-in at the server's identity provider), and the
//! workspace once signed in. Mirrors the web app's AppViewModel.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::{Rc, Weak};
use std::time::Duration;

use notes_core::hal::Platform;
use notes_core::{Core, CoreError, Login};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::explain;
use crate::loopback::{self, Loopback};
use crate::model::parse_pairing_link;
use crate::tasks::{sleep, spawn};
use crate::ui::{AppWindow, Shell};
use crate::workspace::Workspace;

const JOIN_POLL: Duration = Duration::from_secs(2);
/// How long the server address must stay unchanged before it is asked
/// which ways in it offers.
const OPTIONS_DELAY: Duration = Duration::from_millis(600);

/// Opens a page in the system's browser.
pub type OpenUrl = Rc<dyn Fn(&str) -> Result<(), String>>;

pub struct App<P: Platform + 'static> {
    ui: slint::Weak<AppWindow>,
    me: Weak<Self>,
    core: RefCell<Option<Rc<Core<P>>>>,
    workspace: RefCell<Option<Rc<Workspace<P>>>>,
    busy: Cell<bool>,
    joining: Cell<bool>,
    /// Changes when a pairing ends, so an old poll loop stops.
    join_round: Cell<u32>,
    utc_offset_minutes: i32,
    extras: Rc<crate::ShellExtras>,
    open_url: Option<OpenUrl>,
    /// The sign-in to send with the next request. Single use.
    login: RefCell<Option<Login>>,
    /// The listener waiting for the browser to come back.
    loopback: RefCell<Option<Loopback>>,
    /// Which server the shown sign-in options are for.
    options_server: RefCell<String>,
    options_timer: Timer,
    /// Reads QR codes with the camera: a pairing link or a recovery kit.
    scanner: RefCell<Option<Rc<crate::qr::Scanner>>>,
}

impl<P: Platform + 'static> App<P> {
    pub fn new(
        ui: &AppWindow,
        utc_offset_minutes: i32,
        extras: Rc<crate::ShellExtras>,
        open_url: Option<OpenUrl>,
    ) -> Rc<Self> {
        let app = Rc::new_cyclic(|me| Self {
            ui: ui.as_weak(),
            me: me.clone(),
            core: RefCell::new(None),
            workspace: RefCell::new(None),
            busy: Cell::new(false),
            joining: Cell::new(false),
            join_round: Cell::new(0),
            utc_offset_minutes,
            extras,
            open_url,
            login: RefCell::new(None),
            loopback: RefCell::new(None),
            options_server: RefCell::new(String::new()),
            options_timer: Timer::default(),
            scanner: RefCell::new(None),
        });
        let me = app.me.clone();
        let scanner =
            crate::qr::Scanner::new(ui.as_weak(), app.extras.clone(), move |purpose, text| {
                me.upgrade().is_some_and(|me| me.scanned(purpose, text))
            });
        *app.scanner.borrow_mut() = Some(scanner);
        app.connect(ui);
        app
    }

    fn scanner(&self) -> Option<Rc<crate::qr::Scanner>> {
        self.scanner.borrow().clone()
    }

    /// A QR code was read: a link from another device joins; a recovery
    /// kit fills in the "Open my account" form (it is never sent unasked).
    /// False for a code of the wrong kind: then scanning goes on.
    fn scanned(&self, purpose: &str, text: String) -> bool {
        let Some(ui) = self.ui.upgrade() else {
            return false;
        };
        let shell = ui.global::<Shell>();
        match purpose {
            "kit" => match notes_core::RecoveryKit::from_qr_text(&text) {
                Some(kit) => {
                    shell.set_prefill_server(kit.server_url.as_str().into());
                    shell.set_prefill_account(kit.account_id.as_str().into());
                    shell.set_prefill_words(kit.phrase.as_str().into());
                    shell.set_welcome_rev(shell.get_welcome_rev().wrapping_add(1));
                    self.set_problem("");
                    self.set_notice("The recovery kit was read. Check the name of this device, then open the account.");
                    true
                }
                None => {
                    self.set_problem("This QR code is not a recovery kit. Scan the code under \u{201c}Recovery kit\u{201d} on a device that has your notes, or the one you saved.");
                    false
                }
            },
            _ => {
                if parse_pairing_link(&text).is_none() {
                    self.set_problem("This QR code is not a link to add a device. On a device that has your notes, open the menu (\u{2022}\u{2022}\u{2022}) and choose Add a device.");
                    return false;
                }
                let device = shell.get_join_device().to_string();
                self.begin_join(text, device);
                true
            }
        }
    }

    fn start_scanner(&self, purpose: &str) {
        if let Some(scanner) = self.scanner() {
            scanner.start(purpose);
        }
    }

    fn stop_scanner(&self) {
        if let Some(scanner) = self.scanner() {
            scanner.stop();
        }
    }

    /// Opens the core on `platform` and shows the right screen.
    pub fn start(&self, platform: P) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        spawn(async move {
            match Core::open(platform).await {
                Ok(core) => {
                    let signed_in = core.status().signed_in;
                    *me.core.borrow_mut() = Some(Rc::new(core));
                    if signed_in {
                        me.enter_workspace();
                    } else {
                        me.show_welcome();
                    }
                }
                Err(error) => {
                    me.set_problem(&format!(
                        "The notes on this device could not be opened ({}: {}).",
                        error.code, error.message
                    ));
                    me.show_screen("failed");
                }
            }
        });
    }

    #[cfg(test)]
    pub fn core_for_tests(&self) -> Option<Rc<Core<P>>> {
        self.core()
    }

    #[cfg(test)]
    pub fn workspace_for_tests(&self) -> Option<Rc<Workspace<P>>> {
        self.workspace()
    }

    fn core(&self) -> Option<Rc<Core<P>>> {
        self.core.borrow().clone()
    }

    fn workspace(&self) -> Option<Rc<Workspace<P>>> {
        self.workspace.borrow().clone()
    }

    fn show_screen(&self, screen: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_screen(screen.into());
        }
    }

    fn set_problem(&self, problem: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_problem(problem.into());
        }
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_busy(busy);
        }
    }

    /// Runs one sign-in step; its failure is explained on the welcome screen.
    fn attempt<F, Fut>(&self, action: F)
    where
        F: FnOnce(Rc<Self>, Rc<Core<P>>) -> Fut + 'static,
        Fut: Future<Output = Result<(), CoreError>> + 'static,
    {
        let (Some(me), Some(core)) = (self.me.upgrade(), self.core()) else {
            return;
        };
        if self.busy.get() {
            return;
        }
        self.set_busy(true);
        self.set_problem("");
        spawn(async move {
            let result = action(me.clone(), core).await;
            me.set_busy(false);
            if let Err(error) = result {
                me.set_problem(&explain::welcome(&error));
            }
        });
    }

    // ----------------------------------------------------- the ways in

    fn recover(&self, server: String, account: String, words: String, device: String) {
        // However the words were written down: one space between, lower case.
        let phrase = words
            .split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
            .join(" ");
        self.attempt(move |me, core| async move {
            let login = me.take_login();
            core.recover_with_login(&server, account.trim(), &phrase, login.as_ref(), &device)
                .await?;
            me.set_notice("");
            me.enter_workspace();
            Ok(())
        });
    }

    fn create_account(&self, server: String, invite: String, device: String) {
        self.attempt(move |me, core| async move {
            let login = me.take_login();
            let created = match &login {
                Some(login) => {
                    core.create_account_with_login(&server, login, &device)
                        .await
                }
                None => core.create_account(&server, invite.trim(), &device).await,
            };
            let kit = match created {
                Ok(kit) => kit,
                // This sign-in already has an account, so it has notes
                // somewhere: offer to bring them here instead of failing.
                Err(error) if error.code == "account_exists" && error.account_id.is_some() => {
                    me.offer_existing_account(error.account_id.as_deref().unwrap_or_default());
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            if let Some(ui) = me.ui.upgrade() {
                let shell = ui.global::<Shell>();
                shell.set_kit_server(kit.server_url.as_str().into());
                shell.set_kit_account(kit.account_id.as_str().into());
                shell.set_kit_phrase(kit.phrase.as_str().into());
                shell.set_kit_qr(crate::qr::qr_image(&kit.qr_text()));
                shell.set_screen("kit".into());
            }
            Ok(())
        });
    }

    /// "You already have notes with this sign-in": the recovery mode with the
    /// account ID filled in, and the ways to get the key onto this device.
    fn offer_existing_account(&self, account_id: &str) {
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_prefill_account(account_id.into());
            shell.set_welcome_tab(0);
            shell.set_welcome_rev(shell.get_welcome_rev().wrapping_add(1));
        }
        self.set_notice(
            "You already have notes with this sign-in. They are encrypted, so this device needs one of these to open them: on a device that has your notes, open the menu (•••), choose Add a device, and open the link it shows under \u{201c}Join with a link\u{201d} here; or enter your 24 recovery words below and sign in once more.",
        );
    }

    fn set_notice(&self, notice: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_notice(notice.into());
        }
    }

    // ---------------------------------------------- sign-in at a provider

    fn show_welcome(&self) {
        self.show_screen("welcome");
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_join_device(shell.get_default_device());
            let server = shell.get_default_server().to_string();
            self.server_changed(server, Duration::ZERO);
        }
    }

    /// Asks the server (after the address stayed put for a moment) which ways
    /// in it offers; the welcome screen shows sign-in buttons for them.
    fn server_changed(&self, server: String, delay: Duration) {
        let me = self.me.clone();
        self.options_timer
            .start(TimerMode::SingleShot, delay, move || {
                if let Some(me) = me.upgrade() {
                    me.load_sign_in_options(server.clone());
                }
            });
    }

    fn load_sign_in_options(&self, server: String) {
        let (Some(me), Some(core)) = (self.me.upgrade(), self.core()) else {
            return;
        };
        *self.options_server.borrow_mut() = server.trim().to_string();
        spawn(async move {
            let options = core.sign_in_options(server.trim()).await;
            if *me.options_server.borrow() != server.trim() {
                return;
            }
            let (enrollment, providers): (String, Vec<SharedString>) = match options {
                Ok(options) => (
                    options.enrollment,
                    options.providers.into_iter().map(|p| p.id.into()).collect(),
                ),
                // Unreachable for now: the plain ways in still work.
                Err(_) => ("invite".into(), Vec::new()),
            };
            if let Some(ui) = me.ui.upgrade() {
                let shell = ui.global::<Shell>();
                shell.set_enrollment(enrollment.into());
                shell.set_providers(ModelRc::new(VecModel::from(providers)));
            }
        });
    }

    /// Opens the provider's login page in the browser and waits for it to
    /// send the browser back to a listener on this device.
    fn sign_in_with(&self, server: String, provider: String) {
        let (Some(me), Some(core)) = (self.me.upgrade(), self.core()) else {
            return;
        };
        let Some(open_url) = self.open_url.clone() else {
            self.set_problem("This device cannot open a browser for the sign-in.");
            return;
        };
        self.cancel_sign_in();
        let ui = self.ui.clone();
        let listener = Loopback::start(loopback::TIMEOUT, move |answer| {
            // From the listener's thread to the window's.
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    let shell = ui.global::<Shell>();
                    match answer {
                        Ok(query) => shell.invoke_sign_in_returned(query.into()),
                        Err(reason) => shell.invoke_sign_in_failed(reason.into()),
                    }
                }
            });
        });
        let listener = match listener {
            Ok(listener) => listener,
            Err(error) => {
                self.set_problem(&format!("The sign-in could not start ({error})."));
                return;
            }
        };
        let redirect = listener.redirect_uri();
        *self.loopback.borrow_mut() = Some(listener);
        self.set_signing_in(true);
        self.set_problem("");
        spawn(async move {
            match core.oidc_begin(server.trim(), &provider, &redirect).await {
                Ok(url) => {
                    if let Err(error) = open_url(&url) {
                        me.cancel_sign_in();
                        me.set_problem(&format!("The browser could not be opened ({error})."));
                    }
                }
                Err(error) => {
                    me.cancel_sign_in();
                    me.set_problem(&explain::welcome(&error));
                }
            }
        });
    }

    /// The browser came back with the provider's answer.
    fn sign_in_returned(&self, query: String) {
        *self.loopback.borrow_mut() = None;
        let (Some(me), Some(core)) = (self.me.upgrade(), self.core()) else {
            return;
        };
        spawn(async move {
            let result = core.oidc_finish(&query).await;
            me.set_signing_in(false);
            match result {
                Ok(signed_in) => {
                    *me.login.borrow_mut() = Some(signed_in.login);
                    if let Some(ui) = me.ui.upgrade() {
                        ui.global::<Shell>().set_signed_in_as(signed_in.name.into());
                    }
                }
                Err(error) => me.set_problem(&explain::welcome(&error)),
            }
        });
    }

    fn sign_in_failed(&self, reason: &str) {
        let was_waiting = self.loopback.borrow_mut().take().is_some();
        if let Some(core) = self.core() {
            core.oidc_cancel();
        }
        self.set_signing_in(false);
        if was_waiting && reason == "timeout" {
            self.set_problem("The sign-in took too long. Start it again.");
        }
    }

    fn cancel_sign_in(&self) {
        if let Some(listener) = self.loopback.borrow_mut().take() {
            listener.cancel();
        }
        if let Some(core) = self.core() {
            core.oidc_cancel();
        }
        self.set_signing_in(false);
    }

    fn set_signing_in(&self, waiting: bool) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shell>().set_signing_in(waiting);
        }
    }

    /// The sign-in, which the server accepts once: after this call it is gone.
    fn take_login(&self) -> Option<Login> {
        let login = self.login.borrow_mut().take();
        if login.is_some() {
            if let Some(ui) = self.ui.upgrade() {
                ui.global::<Shell>().set_signed_in_as("".into());
            }
        }
        login
    }

    /// The user says they have stored the recovery kit.
    fn kit_done(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_kit_server("".into());
            shell.set_kit_account("".into());
            shell.set_kit_phrase("".into());
            shell.set_kit_qr(slint::Image::default());
        }
        self.enter_workspace();
    }

    /// New device: asks the server for a pairing and waits for the other device.
    fn begin_join(&self, link: String, device: String) {
        let Some((server, secret)) = parse_pairing_link(&link) else {
            self.set_problem(
                "This is not a complete link. Copy the whole link from your other device; it ends with #join= and a code.",
            );
            return;
        };
        self.attempt(move |me, core| async move {
            let ticket = core.pairing_begin(&server, &secret, &device).await?;
            me.joining.set(true);
            if let Some(ui) = me.ui.upgrade() {
                let shell = ui.global::<Shell>();
                shell.set_join_channel(ticket.channel.as_str().into());
                shell.set_joining(true);
            }
            me.poll_join(core);
            Ok(())
        });
    }

    fn poll_join(&self, core: Rc<Core<P>>) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let round = self.join_round.get();
        spawn(async move {
            loop {
                sleep(JOIN_POLL).await;
                if !me.joining.get() || me.join_round.get() != round {
                    return;
                }
                match core.pairing_poll().await {
                    Ok(true) => {
                        me.end_join();
                        me.enter_workspace();
                        return;
                    }
                    Ok(false) => {}
                    // A dropped connection is not the end: the next round tries again.
                    Err(error) if error.code == "offline" || error.code == "network" => {}
                    Err(error) => {
                        if me.join_round.get() == round {
                            me.end_join();
                            me.set_problem(&explain::welcome(&error));
                        }
                        return;
                    }
                }
            }
        });
    }

    fn cancel_join(&self) {
        if let Some(core) = self.core() {
            core.pairing_cancel();
        }
        self.end_join();
        self.set_problem("");
    }

    fn end_join(&self) {
        self.joining.set(false);
        self.join_round.set(self.join_round.get().wrapping_add(1));
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_joining(false);
            shell.set_join_channel("".into());
        }
    }

    // ------------------------------------------------------- workspace

    fn enter_workspace(&self) {
        let Some(core) = self.core() else {
            return;
        };
        self.stop_scanner();
        let me = self.me.clone();
        let workspace = Workspace::new(
            core,
            self.ui.clone(),
            self.utc_offset_minutes,
            self.extras.clone(),
            move || {
                if let Some(me) = me.upgrade() {
                    me.leave_workspace();
                }
            },
        );
        *self.workspace.borrow_mut() = Some(workspace.clone());
        self.set_problem("");
        self.show_screen("workspace");
        workspace.start();
    }

    fn leave_workspace(&self) {
        let workspace = self.workspace.borrow_mut().take();
        if let Some(workspace) = workspace {
            workspace.stop();
        }
        self.set_problem("");
        self.set_notice("");
        self.show_welcome();
    }

    // ---------------------------------------------------------- wiring

    /// Routes every callback of the window to this app, its workspace or
    /// the open note's editor.
    fn connect(&self, ui: &AppWindow) {
        let shell = ui.global::<Shell>();

        let me = self.me.clone();
        let app = move || me.upgrade();
        let ws = {
            let app = app.clone();
            move || app().and_then(|a| a.workspace())
        };
        let ed = {
            let ws = ws.clone();
            move || ws().and_then(|w| w.editor())
        };

        // welcome
        let a = app.clone();
        shell.on_recover(move |server, account, words, device| {
            if let Some(a) = a() {
                a.recover(server.into(), account.into(), words.into(), device.into());
            }
        });
        let a = app.clone();
        shell.on_create_account(move |server, invite, device| {
            if let Some(a) = a() {
                a.create_account(server.into(), invite.into(), device.into());
            }
        });
        let a = app.clone();
        shell.on_begin_join(move |link, device| {
            if let Some(a) = a() {
                a.begin_join(link.into(), device.into());
            }
        });
        let a = app.clone();
        shell.on_cancel_join(move || {
            if let Some(a) = a() {
                a.cancel_join();
            }
        });
        let a = app.clone();
        shell.on_dismiss_problem(move || {
            if let Some(a) = a() {
                a.set_problem("");
            }
        });
        let a = app.clone();
        shell.on_server_changed(move |server| {
            if let Some(a) = a() {
                a.server_changed(server.into(), OPTIONS_DELAY);
            }
        });
        let a = app.clone();
        shell.on_sign_in_with(move |server, provider| {
            if let Some(a) = a() {
                a.sign_in_with(server.into(), provider.into());
            }
        });
        let a = app.clone();
        shell.on_sign_in_returned(move |query| {
            if let Some(a) = a() {
                a.sign_in_returned(query.into());
            }
        });
        let a = app.clone();
        shell.on_sign_in_failed(move |reason| {
            if let Some(a) = a() {
                a.sign_in_failed(&reason);
            }
        });
        let a = app.clone();
        shell.on_cancel_sign_in(move || {
            if let Some(a) = a() {
                a.cancel_sign_in();
            }
        });
        let a = app.clone();
        shell.on_dismiss_notice(move || {
            if let Some(a) = a() {
                a.set_notice("");
            }
        });
        let a = app.clone();
        shell.on_start_scanner(move |purpose| {
            if let Some(a) = a() {
                a.start_scanner(&purpose);
            }
        });
        let a = app.clone();
        shell.on_stop_scanner(move || {
            if let Some(a) = a() {
                a.stop_scanner();
            }
        });
        let a = app.clone();
        shell.on_kit_done(move || {
            if let Some(a) = a() {
                a.kit_done();
            }
        });

        // workspace
        let w = ws.clone();
        shell.on_show_all(move || {
            if let Some(w) = w() {
                w.show_filter(crate::model::Filter::All);
            }
        });
        let w = ws.clone();
        shell.on_show_pinned(move || {
            if let Some(w) = w() {
                w.show_filter(crate::model::Filter::Pinned);
            }
        });
        let w = ws.clone();
        shell.on_show_graph(move || {
            if let Some(w) = w() {
                w.show_graph();
            }
        });
        let w = ws.clone();
        shell.on_toggle_folder(move |path| {
            if let Some(w) = w() {
                w.toggle_folder(&path);
            }
        });
        let w = ws.clone();
        shell.on_set_list_filter(move |name| {
            if let Some(w) = w() {
                w.set_list_filter(&name);
            }
        });
        let w = ws.clone();
        shell.on_close_tab(move |id| {
            if let Some(w) = w() {
                w.close_tab(&id);
            }
        });
        let w = ws.clone();
        shell.on_new_todo_note(move || {
            if let Some(w) = w() {
                w.new_todo_note();
            }
        });
        let w = ws.clone();
        shell.on_open_today(move || {
            if let Some(w) = w() {
                w.open_today();
            }
        });
        let e = ed.clone();
        shell.on_block_focused(move |id| {
            if let Some(e) = e() {
                e.block_focused(&id);
            }
        });
        let e = ed.clone();
        shell.on_block_caret(move |id, caret| {
            if let Some(e) = e() {
                e.block_caret(&id, usize::try_from(caret).unwrap_or(0));
            }
        });
        let e = ed.clone();
        shell.on_format_block(move |kind| {
            if let Some(e) = e() {
                e.format_focused(&kind);
            }
        });
        let e = ed.clone();
        shell.on_insert_block(move |kind| {
            if let Some(e) = e() {
                e.insert_kind(&kind);
            }
        });
        let w = ws.clone();
        shell.on_save_attachment(move |id| {
            if let Some(w) = w() {
                w.save_attachment(&id);
            }
        });
        let w = ws.clone();
        shell.on_delete_account(move || {
            if let Some(w) = w() {
                w.delete_account();
            }
        });
        let w = ws.clone();
        shell.on_show_notes(move || {
            if let Some(w) = w() {
                w.show_notes();
            }
        });
        let w = ws.clone();
        shell.on_focus_block(move |id| {
            if let Some(w) = w() {
                w.focus_block(&id);
            }
        });
        let w = ws.clone();
        shell.on_attach(move || {
            if let Some(w) = w() {
                w.attach();
            }
        });
        let w = ws.clone();
        shell.on_open_palette(move || {
            if let Some(w) = w() {
                w.open_palette();
            }
        });
        let w = ws.clone();
        shell.on_close_palette(move || {
            if let Some(w) = w() {
                w.close_palette();
            }
        });
        let w = ws.clone();
        shell.on_palette_search(move |query| {
            if let Some(w) = w() {
                w.palette_query(&query);
            }
        });
        let w = ws.clone();
        shell.on_palette_move(move |direction| {
            if let Some(w) = w() {
                w.palette_move(direction);
            }
        });
        let w = ws.clone();
        shell.on_palette_run(move |index| {
            if let Some(w) = w() {
                w.palette_run(index);
            }
        });
        let w = ws.clone();
        shell.on_graph_set_only_linked(move |only| {
            if let Some(w) = w() {
                w.graph_only_linked(only);
            }
        });
        let w = ws.clone();
        shell.on_graph_set_tag(move |tag| {
            if let Some(w) = w() {
                w.graph_tag(&tag);
            }
        });
        let w = ws.clone();
        shell.on_graph_pick(move |id| {
            if let Some(w) = w() {
                w.graph_pick(&id);
            }
        });
        let w = ws.clone();
        shell.on_find_new_device(move |code| {
            if let Some(w) = w() {
                w.find_new_device(&code);
            }
        });
        let w = ws.clone();
        shell.on_approve_new_device(move || {
            if let Some(w) = w() {
                w.approve_new_device();
            }
        });
        let w = ws.clone();
        shell.on_open_link(move |title| {
            if let Some(w) = w() {
                w.open_link(&title);
            }
        });
        let w = ws.clone();
        shell.on_show_folder(move |path| {
            if let Some(w) = w() {
                w.show_filter(crate::model::Filter::Folder(path.into()));
            }
        });
        let w = ws.clone();
        shell.on_show_tag(move |tag| {
            if let Some(w) = w() {
                w.show_filter(crate::model::Filter::Tag(tag.into()));
            }
        });
        let w = ws.clone();
        shell.on_select_note(move |id| {
            if let Some(w) = w() {
                w.select(Some(id.into()));
            }
        });
        let w = ws.clone();
        shell.on_new_note(move || {
            if let Some(w) = w() {
                w.new_note();
            }
        });
        let w = ws.clone();
        shell.on_search(move |query| {
            if let Some(w) = w() {
                w.search(&query);
            }
        });
        let w = ws.clone();
        shell.on_sync_now(move || {
            if let Some(w) = w() {
                w.sync_now();
            }
        });
        let u = self.ui.clone();
        shell.on_dismiss_workspace_problem(move || {
            if let Some(ui) = u.upgrade() {
                ui.global::<Shell>().set_workspace_problem("".into());
            }
        });

        // editor
        let e = ed.clone();
        shell.on_title_edited(move |text| {
            if let Some(e) = e() {
                e.title_edited(&text);
            }
        });
        let e = ed.clone();
        shell.on_block_edited(move |id, text, caret| {
            if let Some(e) = e() {
                e.block_edited(&id, &text, usize::try_from(caret).unwrap_or(0));
            }
        });
        let e = ed.clone();
        shell.on_menu_move(move |direction| {
            if let Some(e) = e() {
                e.move_menu(direction);
            }
        });
        let e = ed.clone();
        shell.on_menu_pick(move |index| {
            if let Some(e) = e() {
                e.pick_menu(index);
            }
        });
        let e = ed.clone();
        shell.on_menu_close(move || {
            if let Some(e) = e() {
                e.close_menu();
            }
        });
        let e = ed.clone();
        shell.on_toggle_done(move |id| {
            if let Some(e) = e() {
                e.toggle_done(&id);
            }
        });
        let e = ed.clone();
        shell.on_set_kind(move |id, kind| {
            if let Some(e) = e() {
                e.set_kind(&id, &kind);
            }
        });
        let e = ed.clone();
        shell.on_add_block_end(move || {
            if let Some(e) = e() {
                e.add_at_end();
            }
        });
        let e = ed.clone();
        shell.on_delete_block(move |id| {
            if let Some(e) = e() {
                e.delete_block(&id);
            }
        });
        let e = ed.clone();
        shell.on_folder_committed(move |text| {
            if let Some(e) = e() {
                e.folder_committed(&text);
            }
        });
        let e = ed.clone();
        shell.on_add_tag(move |text| {
            if let Some(e) = e() {
                e.add_tag(&text);
            }
        });
        let e = ed.clone();
        shell.on_remove_tag(move |tag| {
            if let Some(e) = e() {
                e.remove_tag(&tag);
            }
        });
        let e = ed.clone();
        shell.on_split_block(move |id, offset| {
            if let Some(e) = e() {
                e.split_block(&id, usize::try_from(offset).unwrap_or(0));
            }
        });
        let e = ed.clone();
        shell.on_merge_block(move |id| {
            if let Some(e) = e() {
                e.merge_block(&id);
            }
        });
        let e = ed.clone();
        shell.on_toggle_pin(move || {
            if let Some(e) = e() {
                e.toggle_pin();
            }
        });
        let w = ws.clone();
        shell.on_delete_note(move || {
            if let Some(w) = w() {
                w.delete_selected();
            }
        });
        let u = self.ui.clone();
        shell.on_dismiss_editor_problem(move || {
            if let Some(ui) = u.upgrade() {
                ui.global::<Shell>().set_editor_problem("".into());
            }
        });

        // dialogs
        let w = ws.clone();
        shell.on_open_dialog(move |dialog| {
            if let Some(w) = w() {
                w.open_dialog(&dialog);
            }
        });
        let w = ws.clone();
        shell.on_close_dialog(move || {
            if let Some(w) = w() {
                w.close_dialog();
            }
        });
        let w = ws.clone();
        shell.on_reveal_kit(move || {
            if let Some(w) = w() {
                w.reveal_kit();
            }
        });
        let w = ws.clone();
        shell.on_revoke_device(move |id| {
            if let Some(w) = w() {
                w.revoke_device(&id);
            }
        });
        let w = ws;
        shell.on_sign_out(move || {
            if let Some(w) = w() {
                w.sign_out();
            }
        });
    }
}
