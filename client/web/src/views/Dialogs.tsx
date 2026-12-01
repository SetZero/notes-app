import { useState } from "react";
import type { SyncState } from "../viewmodels/SyncController";
import type { WorkspaceState, WorkspaceViewModel } from "../viewmodels/WorkspaceViewModel";
import { FULL } from "./format";
import { Modal } from "./Modal";
import { QrCode } from "./QrCode";
import { RecoveryKitCard } from "./RecoveryKitCard";

const CONFIRM_WORD = "delete";

/** Deleting the whole account: says what goes, and asks for a typed word first. */
function DeleteAccount({ workspace, state, onClose }: { workspace: WorkspaceViewModel; state: WorkspaceState; onClose: () => void }) {
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const ready = typed.trim().toLowerCase() === CONFIRM_WORD && !busy;
  return (
    <Modal title="Delete account" onClose={onClose}>
      <p>This deletes your account on the server for good:</p>
      <ul>
        <li>every note and attachment,</li>
        <li>every device: they are signed out the next time they sync,</li>
        <li>the link to your sign-in, which can then start a new account.</li>
      </ul>
      <p>
        <strong>It cannot be undone.</strong> Your recovery kit stops working too.
      </p>
      {state.problem && <p className="problem">{state.problem}</p>}
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if (!ready) return;
          setBusy(true);
          void workspace.deleteAccount().finally(() => setBusy(false));
        }}
      >
        <label>
          Type “{CONFIRM_WORD}” to confirm
          <input value={typed} onChange={(e) => setTyped(e.target.value)} autoComplete="off" autoFocus />
        </label>
        <div className="actions">
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="danger" disabled={!ready}>
            {busy ? "Deleting…" : "Delete everything"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

/** The dialogs of the menu: devices, adding a device, the recovery kit, signing out, deleting the account. */
export function Dialogs({ workspace, state, sync }: { workspace: WorkspaceViewModel; state: WorkspaceState; sync: SyncState }) {
  const [code, setCode] = useState("");
  const pairing = state.addDevice;
  const close = () => {
    setCode("");
    workspace.close();
  };

  switch (state.dialog) {
    case null:
      return null;

    case "devices":
      return (
        <Modal title="Devices" onClose={close}>
          <p className="muted">Every device that can read your notes. Remove one you no longer use or have lost.</p>
          {state.problem && <p className="problem">{state.problem}</p>}
          {!state.devices && !state.problem && <p className="muted">Loading…</p>}
          <ul className="devices">
            {state.devices?.map((device) => (
              <li key={device.device_id}>
                <div>
                  <strong>{device.name}</strong> {device.current && <span className="pill idle">This device</span>}
                  <br />
                  <span className="muted">Last seen {FULL.format(new Date(device.last_seen_at))}</span>
                </div>
                {!device.current && (
                  <button className="danger" onClick={() => void workspace.revokeDevice(device.device_id)}>
                    Remove
                  </button>
                )}
              </li>
            ))}
          </ul>
        </Modal>
      );

    case "add-device":
      return (
        <Modal title="Add a device" onClose={close}>
          {state.problem && <p className="problem">{state.problem}</p>}
          {pairing?.step === "show" && (
            <form
              className="pairing"
              onSubmit={(event) => {
                event.preventDefault();
                void workspace.findNewDevice(code);
              }}
            >
              <QrCode text={pairing.link} label="QR code that opens Notes on the new device" />
              <ol>
                <li>Scan this with the camera of the new device. It opens Notes there.</li>
                <li>The new device shows a six-digit code. Type it here.</li>
              </ol>
              <details className="link">
                <summary>No camera on the new device?</summary>
                <p className="muted hint">Open this link there instead. It works once, together with the code.</p>
                <input className="mono" readOnly value={pairing.link} aria-label="Link for the new device" onFocus={(e) => e.target.select()} />
              </details>
              <label>
                Code on the new device
                <input
                  className="mono code"
                  value={code}
                  onChange={(e) => setCode(e.target.value.replace(/\D/g, "").slice(0, 6))}
                  inputMode="numeric"
                  autoComplete="one-time-code"
                  pattern="[0-9]{6}"
                  placeholder="000000"
                  required
                  autoFocus
                />
              </label>
              <p className="muted hint">Show the QR code only to your own device: whoever scans it and has you type their code gets your notes.</p>
              <div className="actions">
                <button className="primary" type="submit" disabled={pairing.busy || code.length !== 6}>
                  {pairing.busy ? "Looking…" : "Continue"}
                </button>
              </div>
            </form>
          )}
          {pairing?.step === "confirm" && (
            <>
              <p>
                Add <strong>{pairing.deviceName}</strong> to your account? It will be able to read and change all your notes.
              </p>
              <div className="actions">
                <button onClick={close}>Cancel</button>
                <button className="primary" disabled={pairing.busy} onClick={() => void workspace.approveNewDevice()}>
                  {pairing.busy ? "Adding…" : "Add device"}
                </button>
              </div>
            </>
          )}
          {pairing?.step === "done" && (
            <>
              <p>
                <strong>{pairing.deviceName}</strong> is opening your notes now. You can remove it again under Devices.
              </p>
              <div className="actions">
                <button className="primary" onClick={close}>
                  Done
                </button>
              </div>
            </>
          )}
        </Modal>
      );

    case "recovery":
      return (
        <Modal title="Recovery kit" onClose={close}>
          <p>With the account ID and these 24 words you can open your notes on a new device. Anyone else who has them can read your notes too.</p>
          {state.kit ? (
            <RecoveryKitCard kit={state.kit} />
          ) : (
            <div className="actions">
              <button className="primary" onClick={() => workspace.revealRecoveryKit()}>
                Show the words
              </button>
            </div>
          )}
        </Modal>
      );

    case "delete-account":
      return <DeleteAccount workspace={workspace} state={state} onClose={close} />;

    case "sign-out":
      return (
        <Modal title="Sign out" onClose={close}>
          <p>This removes your notes and keys from this browser. To come back you need your recovery kit.</p>
          {sync.pending > 0 && <p className="problem">{sync.pending} changes have not reached the server yet and would be lost.</p>}
          <div className="actions">
            <button onClick={close}>Cancel</button>
            <button className="danger" onClick={() => void workspace.signOut()}>
              Sign out
            </button>
          </div>
        </Modal>
      );
  }
}
