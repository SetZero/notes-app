import type { Peer } from "../core";

/** How many device colours workspace.css defines (.peer-0 to .peer-5). */
export const PEER_COLOURS = 6;

/**
 * The colour class of a device: the same on every screen and every visit,
 * because it comes from the device id. The colours themselves are in
 * workspace.css, with variants for the night theme.
 */
export function peerColour(deviceId: string): string {
  // FNV-1a: small and spreads similar ids apart.
  let hash = 0x811c9dc5;
  for (let i = 0; i < deviceId.length; i += 1) {
    hash ^= deviceId.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return `peer-${(hash >>> 0) % PEER_COLOURS}`;
}

/** One chip per device editing a note, with the device's name. */
export function PeerChips({ peers }: { peers: Peer[] }) {
  if (peers.length === 0) return null;
  return (
    <>
      {peers.map((peer) => (
        <span key={peer.device_id} className={`peer-chip ${peerColour(peer.device_id)}`} title={`${peer.name} is editing this note`}>
          {peer.name}
        </span>
      ))}
    </>
  );
}

/** "Poco F2 is editing", "Poco F2 and Laptop are editing". */
export function editingSentence(peers: Peer[]): string {
  const names = peers.map((p) => p.name);
  if (names.length === 0) return "";
  const list = names.length === 1 ? names[0] : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
  return `${list} ${names.length === 1 ? "is" : "are"} editing`;
}
