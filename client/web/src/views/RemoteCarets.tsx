import { useLayoutEffect, useRef, useState } from "react";
import type { Peer } from "../core";
import { utf16Index } from "../viewmodels/textOffsets";
import { caretCoordinates } from "./caretCoordinates";
import { peerColour } from "./peers";

interface Placed {
  peer: Peer;
  left: number;
  top: number;
  height: number;
}

/**
 * The carets of other devices in one block, Google Docs style: a line in
 * the device's colour where its caret is, and its name above it. Drawn over
 * the block's textarea; takes no space and no clicks.
 */
export function RemoteCarets({ blockId, text, peers }: { blockId: string; text: string; peers: Peer[] }) {
  const layer = useRef<HTMLDivElement>(null);
  const [placed, setPlaced] = useState<Placed[]>([]);
  // A string that changes whenever a caret has to move.
  const key = peers.map((p) => `${p.device_id}:${p.offset}:${p.name}`).join("|");

  useLayoutEffect(() => {
    const row = layer.current?.parentElement;
    const area = row?.querySelector<HTMLTextAreaElement>(`textarea[data-focus-id="${CSS.escape(blockId)}"]`);
    if (!row || !area || peers.length === 0) {
      setPlaced([]);
      return;
    }
    const measure = () => {
      // The textarea's corner inside the row the layer is drawn in.
      const rowBox = row.getBoundingClientRect();
      const areaBox = area.getBoundingClientRect();
      const dx = areaBox.left - rowBox.left;
      const dy = areaBox.top - rowBox.top;
      setPlaced(
        peers.map((peer) => {
          const box = caretCoordinates(area, utf16Index(area.value, peer.offset));
          // Kept inside the textarea, so a caret past a scrolled-away edge does not float outside.
          const left = Math.max(0, Math.min(box.left, area.clientWidth));
          return { peer, left: dx + left, top: dy + box.top, height: box.height };
        }),
      );
    };
    measure();
    // Lines wrap differently when the width changes; code blocks scroll sideways.
    const observer = new ResizeObserver(measure);
    observer.observe(area);
    area.addEventListener("scroll", measure);
    return () => {
      observer.disconnect();
      area.removeEventListener("scroll", measure);
    };
    // `key` stands for `peers`; the text is measured from the textarea itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [blockId, text, key]);

  return (
    <div className="remote-carets" ref={layer} aria-hidden="true">
      {placed.map(({ peer, left, top, height }) => (
        <span key={peer.device_id} className={`remote-caret ${peerColour(peer.device_id)}`} style={{ left, top, height }}>
          <span className="flag">{peer.name}</span>
        </span>
      ))}
    </div>
  );
}
