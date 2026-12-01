import assert from "node:assert/strict";
import { test } from "node:test";
import { charOffset, utf16Index } from "../src/viewmodels/textOffsets";

test("plain text counts the same in both", () => {
  assert.equal(charOffset("Holiday", 4), 4);
  assert.equal(utf16Index("Holiday", 4), 4);
});

test("an emoji is two UTF-16 units but one character", () => {
  const text = "a😀b"; // a, U+1F600 (two units), b
  assert.equal(text.length, 4);
  assert.equal(charOffset(text, 1), 1);
  assert.equal(charOffset(text, 3), 2);
  assert.equal(charOffset(text, 4), 3);
  assert.equal(utf16Index(text, 2), 3);
  assert.equal(utf16Index(text, 3), 4);
});

test("agrees with Array.from on every index", () => {
  const text = "Grüße 👋🏽 an 𝔘𝔫𝔦𝔠𝔬𝔡𝔢, é und 中文";
  for (let i = 0; i <= text.length; i += 1) {
    assert.equal(charOffset(text, i), Array.from(text.slice(0, i)).length, `index ${i}`);
  }
});

test("round trips at every character boundary", () => {
  const text = "x🎉y👨‍👩‍👧z";
  const characters = Array.from(text).length;
  for (let offset = 0; offset <= characters; offset += 1) {
    assert.equal(charOffset(text, utf16Index(text, offset)), offset);
  }
});

test("clamps offsets outside the text", () => {
  assert.equal(utf16Index("ab😀", 99), 4);
  assert.equal(utf16Index("ab", -3), 0);
  assert.equal(charOffset("ab", 99), 2);
  assert.equal(charOffset("ab", -1), 0);
  assert.equal(utf16Index("", 5), 0);
});
