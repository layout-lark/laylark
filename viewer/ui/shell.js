// The shell: everything the page needs from the platform it runs on, behind one small
// interface, so that one page serves every platform. Only a shell's own module knows how
// projects are read, built and saved. Chosen at start by `?shell=NAME`:
//
//   local   the page the local program serves (viewer/local/serve.py): builds with the
//           Python prototype on this machine, saves into the project's files.
//   static  a folder of scenes made ahead of time (viewer/local/export_static.py): no
//           build, no save; the page only views. The default.
//
// Planned, behind the same interface: a browser shell whose core runs as WebAssembly in a
// Worker (V2), and a desktop shell (Tauri).

/**
 * A project as the shell opens it.
 *
 * @typedef {object} Project
 * @property {string} id
 * @property {string} title
 * @property {string} main The main file, a path of `files`.
 * @property {string[]} entries The entries of the main file, in source order.
 * @property {{path: string, text: string, md5?: string, readonly?: boolean}[]} files The
 *   project's .lyk files, the main file first, paths relative to the main file's folder.
 */

/**
 * What a build gives: the meta of viewer/protocol.md (`ok`, `entry`, `timings`,
 * `problems`, ...) and, when ok, the bytes of the laylark-scene/1 container.
 *
 * @typedef {object} Built
 * @property {object} meta
 * @property {ArrayBuffer | null} buffer
 * @property {number} offset Where the scene container begins in `buffer`.
 * @property {number} bytes The size of the answer, for the status line.
 */

/**
 * What the page asks of its platform.
 *
 * @typedef {object} Shell
 * @property {"local" | "static"} platform
 * @property {boolean} canBuild Whether texts edited on the page can be built (edit mode).
 * @property {boolean} canSave Whether edited texts can be written back.
 * @property {{connectivity: boolean, assertions: boolean, check_full: boolean}} capabilities
 *   Exact backend capabilities (docs/design/viewer.md 10): false for legacy laylark-scene/1
 *   scenes without exact connectivity rules, versioned check evidence and identity maps.
 * @property {() => Promise<{id: string, title: string, group: string}[]>} projects
 * @property {() => Promise<{project: string, entry: string | null} | null>} initial What to
 *   open at start: the project and entry last shown, or null for the first project.
 * @property {(project: string, entry: string | null) => void} remember Keep what is shown
 *   for the next start.
 * @property {(id: string) => Promise<Project>} open
 * @property {(project: string, entry: string | null, edits: Record<string, string>,
 *   signal?: AbortSignal) => Promise<Built>} build Build an entry of a project, with the
 *   texts `edits` ({path: text}) in place of the files on disk. Rejects only when the
 *   backend cannot be reached; a build that fails is an answer with `ok` false.
 * @property {(project: string, files: {path: string, text: string, md5: string}[],
 *   overwrite: boolean) => Promise<{files?: {path: string, md5: string}[],
 *   conflicts?: {path: string, md5: string}[]}>} save Write files given with the md5 of
 *   the text the page read: when a file on disk is no longer that text, nothing is
 *   written and the answer lists `conflicts`, unless `overwrite`.
 * @property {(project: string, paths: string[]) => Promise<{path: string, text: string,
 *   md5: string}[]>} read Read files again from disk.
 * @property {(project: string) => Promise<{candidates: object[], project: object | null}>}
 *   [styles] Candidate layer style files of a project, in the order of
 *   docs/design/layer-styles.md 3.2; the page chooses (viewer/styles/discover.js).
 * @property {(dirty: boolean) => void} setDirty Whether texts are not saved: the platform
 *   asks before the page is closed.
 * @property {(name: string) => Promise<ArrayBuffer>} [benchScene] A scene written by
 *   viewer/bench/make_scene.py, for timing the renderer alone.
 */

const SHELLS = {local: './shells/local.js', static: './shells/static.js'};

/** @returns {Promise<Shell>} */
export async function chooseShell() {
  const name = new URLSearchParams(location.search).get('shell') || 'static';
  if (!Object.hasOwn(SHELLS, name)) throw new Error('没有这个外壳：' + name);
  const mod = await import(SHELLS[name]);
  return mod.createShell();
}
