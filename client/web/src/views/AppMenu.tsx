import { IconDevices, IconDots, IconKey, IconLogout, IconQrcode, IconTrash } from "@tabler/icons-react";
import { useState } from "react";
import type { Dialog, WorkspaceViewModel } from "../viewmodels/WorkspaceViewModel";

const ICON = { size: 17, stroke: 1.75, "aria-hidden": true } as const;

/** The ⋯ menu: devices, adding a device, the recovery kit, signing out. */
export function AppMenu({ workspace }: { workspace: WorkspaceViewModel }) {
  const [open, setOpen] = useState(false);
  const choose = (dialog: Exclude<Dialog, null>) => {
    setOpen(false);
    workspace.open(dialog);
  };
  return (
    <div className="menu">
      <button className="icon" aria-label="Menu" aria-expanded={open} onClick={() => setOpen(!open)}>
        <IconDots {...ICON} />
      </button>
      {open && (
        <ul role="menu">
          <li>
            <button role="menuitem" onClick={() => choose("devices")}>
              <IconDevices {...ICON} /> Devices
            </button>
          </li>
          <li>
            <button role="menuitem" onClick={() => choose("add-device")}>
              <IconQrcode {...ICON} /> Add a device
            </button>
          </li>
          <li>
            <button role="menuitem" onClick={() => choose("recovery")}>
              <IconKey {...ICON} /> Recovery kit
            </button>
          </li>
          <li>
            <button role="menuitem" onClick={() => choose("sign-out")}>
              <IconLogout {...ICON} /> Sign out
            </button>
          </li>
          <li className="separated">
            <button role="menuitem" className="danger" onClick={() => choose("delete-account")}>
              <IconTrash {...ICON} /> Delete account…
            </button>
          </li>
        </ul>
      )}
    </div>
  );
}
