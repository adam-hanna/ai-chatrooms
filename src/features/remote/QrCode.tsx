// The QR code of the pairing text, drawn as SVG elements with attributes
// (phone issue 2.2). The strict content security policy of the bundle permits
// no inline style: so no `style` attribute, no `<style>` element and no data
// URL image. The colours come from `remote.css`: dark modules on a light
// square in each theme, with a quiet zone of 4 modules (ISO/IEC 18004).

import { type JSX, useMemo } from "react";
import { encodeQr, type QrMatrix } from "./qr";

/** The quiet zone around the code, in modules. */
const QUIET = 4;

/** One path for all dark modules: one square for each, with no gap. */
export function qrPath(matrix: QrMatrix): string {
  const parts: string[] = [];
  matrix.rows.forEach((row, y) => {
    row.forEach((dark, x) => {
      if (dark) {
        parts.push(`M${x + QUIET} ${y + QUIET}h1v1h-1z`);
      }
    });
  });
  return parts.join("");
}

export type QrCodeProps = {
  /** The pairing text. A secret: it is never put in an attribute or a label. */
  text: string;
  /** The accessible name of the picture. */
  label: string;
};

export function QrCode(props: QrCodeProps): JSX.Element {
  const drawn = useMemo((): { matrix: QrMatrix } | { failed: true } => {
    try {
      return { matrix: encodeQr(props.text) };
    } catch {
      return { failed: true };
    }
  }, [props.text]);
  if ("failed" in drawn) {
    return (
      <p className="field-error" role="alert">
        The QR code could not be drawn. Choose Show as text.
      </p>
    );
  }
  const side = drawn.matrix.size + QUIET * 2;
  return (
    <svg
      className="remote-qr"
      role="img"
      aria-label={props.label}
      viewBox={`0 0 ${side} ${side}`}
      shapeRendering="crispEdges"
      xmlns="http://www.w3.org/2000/svg"
    >
      <rect className="remote-qr-light" x="0" y="0" width={side} height={side} />
      <path className="remote-qr-dark" d={qrPath(drawn.matrix)} />
    </svg>
  );
}
