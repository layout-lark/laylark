# @laylark/viewer

`@laylark/viewer` is an ESM host package that mounts the Laylark 0.2 Worker
viewer in an iframe. Serve the viewer, runtime modules and Wasm as described in
the viewer README. The host needs no build step, dependency installation or
native process. Import from the package root or `@laylark/viewer/embed`.

```bash
npm install @laylark/viewer
```

```js
import { mount } from "@laylark/viewer";

const viewer = mount(document.querySelector("main"), location.origin + "/", event => {
  if (event.type === "ready") viewer.send({ type: "load", data: { source } });
  if (event.type === "check") console.log(event.data.tops);
  if (event.type === "error") console.error(event.data);
});
viewer.frame.width = "1200";
viewer.frame.height = "800";
// After the first status event, e.g. in a button handler
checkButton.onclick = () => viewer.send({ type: "check", data: { root: "root:0", level: "full" } });
```

Supply a trusted absolute HTTP(S) viewer URL and your own UTF-8 source.
Call `dispose()` on unmount. `embedURL(viewer, parentOrigin)` constructs the
URL for a custom host. It removes native launch parameters. The child issues
a random per-frame token in ready. Both ends check origin and window identity.
Commands are JSON strings containing type, data and token, at most 4 MiB
including framing in UTF-8. A host must allow the viewer in frame-src and
the viewer deployment must allow the host in frame-ancestors.

| Command | Data |
| --- | --- |
| load | `{source}` or `{files}`, a relative path to UTF-8 string map with optional eval-config.json |
| fit | none |
| view | `{cx,cy,s}` in dbu and CSS pixels per dbu |
| layer | `{layer:[layer,datatype],visible}` controls the matching style entry |
| select / highlight | `{box:[xmin,ymin,xmax,ymax]}` in integer dbu |
| check | Optional logical root and level (auto, full or canonical decimal string). Omit both to apply recorded policy. An explicit level without a root checks all Worker tops. |

Status reports the displayed view, layers and logical roots. Its optional
`generation` counts load attempts from 1 in each frame. A failed replacement
emits an error and `stale: true`. Fit and view changes keep that flag until a
successful load. Only treat the displayed roots as current after a clean status.
Selection reports a pick or null, including null when hiding the selected layer.
Check returns the E.4.2 design-intent report. Inspect each top's completion
and skipped counts before interpreting results. Official
physical and electrical signoff still requires dedicated tools.

Run `npm test` and `npm run typecheck` with Node 22+ and TypeScript 5.9.3 on PATH.
