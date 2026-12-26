/** Integer pair from the displayed layer inventory. */
export type Layer = readonly [number, number];
/** Ordered [xmin, ymin, xmax, ymax] in safe integer dbu. */
export type Box = readonly [number, number, number, number];
/** Finite dbu centers within ±Number.MAX_SAFE_INTEGER. Scale is 1e-7 through 1e4 CSS px/dbu. */
export interface View { cx: number; cy: number; s: number }
/** Canonical zero-based submission index in the current logical root list. */
export type Top = `root:${number}`;
/** Numeric depths are unsigned decimal u64 strings without leading zeros. */
export type Level = "auto" | "full" | `${bigint}`;
export type Command =
  | { type: "load"; data: { source: string } | { files: Readonly<Record<string, string>> } }
  | { type: "fit" }
  | { type: "view"; data: View }
  | { type: "layer"; data: { layer: Layer; visible: boolean } }
  | { type: "highlight" | "select"; data: { box: Box } }
  | { type: "check"; data?: { root?: Top; level?: Level } };
export type Count = number | `${bigint}`;
export interface CheckReport {
  completed: boolean;
  disclaimer: string;
  tops: Array<{
    completed: boolean;
    check_top: { logical_root_id: Top };
    summary: {
      state_counts: Record<"satisfied" | "violation" | "unchecked" | "waived", Count>;
      skipped_subcell_assertions: Count | "unknown";
    };
    instances: Array<Record<string, unknown>>;
    waivers: Array<Record<string, unknown>>;
  }>;
}
export interface EmbedCapabilities {
  readonly envelope?: "0.1";
  readonly blobAttachments?: boolean;
  readonly maxControlBytes?: number;
  readonly maxWorkspaceBytes?: number;
  readonly maxFiles?: number;
}
export type ViewerEvent =
  | { type: "ready"; data?: EmbedCapabilities }
  | { type: "status"; data: {
      state: string; view: View; layers: Layer[]; roots: Top[];
      /** One-based load attempt in this iframe, including failed replacements. */
      generation?: number;
      /** The requested workspace failed. Displayed data may belong to an earlier load. */
      stale?: boolean;
    } }
  | { type: "selection"; data: { node: number; ordinal: string | null; root: number } | null }
  | { type: "check"; data: CheckReport }
  | { type: "error"; data: string };
export interface Controller {
  readonly frame: HTMLIFrameElement;
  send(command: Command): void;
  loadEnvelope(envelope: string, attachments?: Readonly<Record<string, ArrayBuffer>>): void;
  dispose(): void;
}
export function embedURL(viewer: string | URL, parentOrigin: string): URL;
export function mount(container: HTMLElement, viewer: string | URL, onEvent: (event: ViewerEvent) => void): Controller;
