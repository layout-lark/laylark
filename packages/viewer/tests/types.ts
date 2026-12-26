import { mount, type ViewerEvent } from "@laylark/viewer";
import { embedURL } from "@laylark/viewer/embed";
const viewer = mount(document.body, embedURL(location.href, location.origin), (e: ViewerEvent) => {
  if (e.type === "ready") {
    const version: "0.1" | undefined = e.data?.envelope;
    const blobs: boolean | undefined = e.data?.blobAttachments;
    console.log(version, blobs);
  }
  if (e.type === "status") {
    const generation: number | undefined = e.data.generation;
    const stale: boolean | undefined = e.data.stale;
    console.log(generation, stale);
  }
  if (e.type === "check") console.log(e.data.tops[0].summary.state_counts.waived);
});
viewer.send({ type: "load", data: { files: { "main.lyk": "" } } });
viewer.loadEnvelope("{}", { b1: new ArrayBuffer(4) });
viewer.loadEnvelope("{}");
// @ts-expect-error attachments must be ArrayBuffers
viewer.loadEnvelope("{}", { b1: new Uint8Array(4) });
viewer.send({ type: "check", data: { root: "root:1", level: "9007199254740993" } });
// @ts-expect-error depths travel as strings
viewer.send({ type: "check", data: { level: 2 } });
// @ts-expect-error incomplete box
viewer.send({ type: "select", data: { box: [0, 1] } });
viewer.dispose();
