// Caret positions between the browser and the core.
//
// A textarea counts in UTF-16 code units (an emoji is two), the core counts
// characters (Unicode scalar values, an emoji is one). Presence crosses
// devices whose editors count differently, so it always travels in
// characters.

/** The caret at UTF-16 index `index` of `text`, in characters. */
export function charOffset(text: string, index: number): number {
  const end = Math.max(0, Math.min(index, text.length));
  let count = 0;
  for (let i = 0; i < end; i += 1) {
    const unit = text.charCodeAt(i);
    // The low half of a pair was counted with its high half.
    if (unit >= 0xdc00 && unit <= 0xdfff && i > 0 && isHigh(text.charCodeAt(i - 1))) continue;
    count += 1;
  }
  return count;
}

/** The UTF-16 index of the caret `offset` characters into `text`; clamped to its end. */
export function utf16Index(text: string, offset: number): number {
  let index = 0;
  for (let remaining = Math.max(0, Math.floor(offset)); remaining > 0 && index < text.length; remaining -= 1) {
    const pair = isHigh(text.charCodeAt(index)) && index + 1 < text.length && isLow(text.charCodeAt(index + 1));
    index += pair ? 2 : 1;
  }
  return index;
}

function isHigh(unit: number): boolean {
  return unit >= 0xd800 && unit <= 0xdbff;
}

function isLow(unit: number): boolean {
  return unit >= 0xdc00 && unit <= 0xdfff;
}
