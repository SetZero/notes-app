// Where in a textarea a caret at some index is drawn.
//
// A textarea does not say where its characters are. The usual way round:
// a hidden div with the same font, padding, width and wrapping gets the text
// up to the index, then a marker; the marker's position is the caret's.

/** Everything that changes where text wraps and how tall a line is. */
const COPIED = [
  "boxSizing",
  "width",
  "paddingTop",
  "paddingRight",
  "paddingBottom",
  "paddingLeft",
  "borderTopWidth",
  "borderRightWidth",
  "borderBottomWidth",
  "borderLeftWidth",
  "borderStyle",
  "fontStyle",
  "fontVariant",
  "fontWeight",
  "fontStretch",
  "fontSize",
  "fontSizeAdjust",
  "lineHeight",
  "fontFamily",
  "fontFeatureSettings",
  "fontKerning",
  "textAlign",
  "textTransform",
  "textIndent",
  "letterSpacing",
  "wordSpacing",
  "tabSize",
  "whiteSpace",
  "wordBreak",
  "overflowWrap",
  "direction",
] as const;

export interface CaretBox {
  /** From the textarea's top left corner (its border box), in CSS pixels. */
  left: number;
  top: number;
  height: number;
}

let mirror: HTMLDivElement | null = null;

/** Where the caret at UTF-16 index `index` of the textarea's text is, scrolling included. */
export function caretCoordinates(area: HTMLTextAreaElement, index: number): CaretBox {
  const style = window.getComputedStyle(area);
  if (!mirror) {
    mirror = document.createElement("div");
    mirror.setAttribute("aria-hidden", "true");
    document.body.appendChild(mirror);
  }
  const div = mirror;
  for (const property of COPIED) div.style[property] = style[property];
  div.style.position = "absolute";
  div.style.top = "0";
  div.style.left = "-9999px";
  div.style.visibility = "hidden";
  div.style.overflow = "hidden";
  div.style.height = "auto";
  // A textarea wraps like pre-wrap unless told otherwise (code blocks: pre).
  if (style.whiteSpace === "normal" || style.whiteSpace === "") div.style.whiteSpace = "pre-wrap";
  // Firefox counts the scrollbar inside the width; the mirror has none.
  div.style.width = `${area.getBoundingClientRect().width}px`;
  div.style.boxSizing = "border-box";

  const text = area.value;
  const at = Math.max(0, Math.min(index, text.length));
  div.textContent = text.slice(0, at);
  const marker = document.createElement("span");
  // Zero width, but a line box of its own height.
  marker.textContent = "\u200b";
  div.appendChild(marker);
  // The rest wraps the line the marker is on the same way as in the textarea.
  div.appendChild(document.createTextNode(text.slice(at) || " "));

  const fontSize = parseFloat(style.fontSize) || 16;
  const lineHeight = parseFloat(style.lineHeight);
  const height = Number.isFinite(lineHeight) ? lineHeight : marker.offsetHeight || fontSize * 1.2;
  // Offsets count from inside the border.
  const box: CaretBox = {
    left: marker.offsetLeft + (parseFloat(style.borderLeftWidth) || 0) - area.scrollLeft,
    top: marker.offsetTop + (parseFloat(style.borderTopWidth) || 0) - area.scrollTop + (marker.offsetHeight - height) / 2,
    height,
  };
  div.textContent = "";
  return box;
}
