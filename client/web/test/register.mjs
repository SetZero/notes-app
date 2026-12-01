// `node --import ./test/register.mjs --test ...` runs the app's TypeScript
// as Vite would: extensionless imports find .ts and .tsx files, and those are
// compiled (types removed, JSX turned into calls) by the compiler Vite uses
// (rolldown, which Vite brings along). Asset URLs ("x.wasm?url") become a
// placeholder string.

import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "rolldown/utils";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith("?url")) return { url: `data:text/javascript,export default ${JSON.stringify(specifier)};`, shortCircuit: true };
    const relative = specifier.startsWith("./") || specifier.startsWith("../");
    if (relative && !/\.[cm]?[jt]sx?$/.test(specifier)) {
      for (const extension of [".ts", ".tsx"]) {
        try {
          return next(specifier + extension, context);
        } catch {
          // Try the next one.
        }
      }
    }
    return next(specifier, context);
  },
  load(url, context, next) {
    if (!url.startsWith("file:") || url.includes("/node_modules/") || !/\.tsx?$/.test(url)) return next(url, context);
    const filename = fileURLToPath(url);
    const result = transformSync(filename, readFileSync(filename, "utf8"), { jsx: { runtime: "automatic" } });
    if (result.errors.length > 0) throw new Error(`${filename}: ${result.errors.map((e) => e.message).join("; ")}`);
    return { format: "module", source: result.code, shortCircuit: true };
  },
});
