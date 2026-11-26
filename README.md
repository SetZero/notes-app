# notes-app

A note-keeping app for web, Android, Linux, Windows and a small embedded device,
with end-to-end encrypted sync. The server never sees note contents or keys.

**Status:** the sync server, the shared core and the web app exist. A
first version of the desktop app (Windows, Linux) exists; the Android and
embedded clients do not yet.

| | |
|---|---|
| [`design/`](design) | Architecture, protocol and interface design (PlantUML, OpenAPI) |
| [`common/core/`](common/core) | The shared core (Rust, `no_std`): encryption, note model, sync. Every client uses it. |
| [`client/web/`](client/web) | The web app (React, Vite, TypeScript; the core as WebAssembly) |
| [`client/shell/`](client/shell) | The Slint user interface shared by the desktop, Android and device apps |
| [`client/desktop/`](client/desktop) | The desktop app for Windows and Linux: the desktop HAL adapter and `main` |
| [`server/`](server) | `notes-syncd`, the sync server (Rust). Also serves the web app. |
| [`deploy/`](deploy) | Kubernetes manifests and scripts for the deployment at notes.magical.rocks |

## How the parts fit

The core does everything that must be the same on every platform: keys,
encryption, the note model, conflict resolution and sync. It reaches the
outside world only through six small interfaces (the HAL): HTTP, file storage,
secret storage, clock, network state and randomness. A client is a HAL
implementation plus a user interface.

In the web app the HAL is a set of TypeScript classes
([`client/web/src/hal`](client/web/src/hal)). The interface follows MVVM: all
state and behaviour live in view-model classes
([`client/web/src/viewmodels`](client/web/src/viewmodels)), and the React
function components in [`client/web/src/views`](client/web/src/views) only
render that state and forward input.

## Server

```sh
cd server
cp config.example.toml config.toml   # set an invite code
cargo run -- config.toml
cargo test
```

- REST + JSON over HTTPS, TLS 1.3 only. The API is described in
  [`design/interface/openapi.yaml`](design/interface/openapi.yaml).
- SQLite by default, Postgres by setting `database_url`.
- New accounts by invite code, by OpenID Connect login (for example Keycloak),
  or either.
- `tests/keycloak_e2e.py` checks the OIDC login against a real Keycloak.
- `tests/core_client.rs` runs the shared core against the server.

## Web app

Needs Rust (the toolchain in `rust-toolchain.toml`), Node.js and
`cargo install wasm-bindgen-cli --version 0.2.130 --locked`.

```sh
cd client/web
npm ci
npm run build        # WebAssembly core, type check, bundle -> dist/
npm run dev          # development server; expects notes-syncd on 127.0.0.1:8443
```

Set `static_dir` in the server's config to the `dist` folder and the server
serves the app at `/app/`, under a Content Security Policy that allows nothing
but the app's own files. The container image (`docker build -t notes-syncd .`
in this folder) has the app built in.

## Desktop app

Windows and Linux. The window is the shared Slint shell
([`client/shell`](client/shell): `.slint` files plus the view logic that
drives the core, naming no platform); [`client/desktop`](client/desktop)
adds the desktop HAL adapter: reqwest with rustls for HTTPS (system
certificates, no redirects, no cookies), one file per blob in the user's
data directory, the system's secret store for the account key (Windows
Credential Manager, Secret Service on Linux), getrandom and the system clock.

```sh
cd client/desktop
cargo run --release          # builds the shell too; the binary is "notes"
cargo test                   # file store tests
# against a running server (see "Server"):
NOTES_TEST_SERVER=http://127.0.0.1:8443 NOTES_TEST_INVITE=<code> cargo test -- --ignored
cd ../shell && cargo test    # view logic
```

On Linux the build needs the usual Slint/winit packages (fontconfig,
xkbcommon, Wayland or X11 headers); a Secret Service (GNOME Keyring,
KWallet) must be running. `NOTES_SERVER` sets the server shown on the
welcome screen; `NOTES_PROFILE=<name>` keeps a separate account and data
directory, for example to try pairing with two copies on one computer.

What it does so far, in the web app's look (day and night):

- Open an account with the recovery kit, create one with an invite code or
  a sign-in at the server's identity provider (Keycloak; the browser comes
  back to a listener on 127.0.0.1), or join with a pairing link from a
  device that has the account.
- Sidebar, note list with search and filter chips, tabs, the command palette
  (Ctrl+K), the graph of linked notes, and "Add a device" with a QR code.
- Editing: markdown shortcuts, the slash menu, [[link]] suggestions, Enter
  and Backspace to split and join blocks, the block menu, folders, tags,
  pins, attachments (pictures shown inline). Outline, backlinks and links
  beside the note.
- Below 900 px wide (and on Android) the same shell shows the phone layout.
- Sync after edits and every 30 seconds; devices, recovery kit, sign-out.

## Security

Please report vulnerabilities privately through GitHub's
"Report a vulnerability" on the Security tab, not as a public issue.
