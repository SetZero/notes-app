import { kitQrText, type RecoveryKit } from "../core";
import { QrCode } from "./QrCode";

/**
 * The account ID and the 24 words, laid out for copying onto paper, and the
 * same as a QR code to scan into another device or a password manager.
 */
export function RecoveryKitCard({ kit }: { kit: RecoveryKit }) {
  const words = kit.phrase.split(" ");
  return (
    <div className="kit">
      <div className="kit-qr">
        <QrCode text={kitQrText(kit)} label="QR code of the recovery kit: server, account ID and the 24 words" />
        <p className="muted hint">Anyone who scans or reads this can open your notes.</p>
      </div>
      <div className="kit-text">
        <dl>
          <dt>Server</dt>
          <dd>{kit.server_url}</dd>
          <dt>Account ID</dt>
          <dd className="mono">{kit.account_id}</dd>
        </dl>
        <ol className="words" translate="no">
          {words.map((word, index) => (
            <li key={index}>{word}</li>
          ))}
        </ol>
      </div>
    </div>
  );
}
