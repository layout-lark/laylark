# laylark-render

Native, headless PNG and SVG export. No window, GPU, JavaScript runtime or system
font is needed to generate a file.

```sh
laylark --json render main.lyk -o overview.png
laylark render eval-config.json --layers m1,via1,m2 --annotate -o wiring.svg
laylark render layout.gds --cell TOP --bbox -2,0,14,10 --scale 100 -o detail.png
laylark render --cell src/c.lyk:chip --tech src/c.lyk:T --dbu 1nm --grid 1nm -o cell.png
```

The output directory must exist. An existing image is replaced via a sibling
temporary file. The extension selects the format unless overridden by
`--format png|svg`. See `laylark render --help` for the full option list.

## Using the library

```rust,no_run
use laylark_render::{RenderOptions, render_file};
let options = RenderOptions { width: Some(2048), ..Default::default() };
let output = render_file("layout.gds".as_ref(), &options)?;
std::fs::write("layout.png", output.data)?;
# Ok::<(), std::io::Error>(())
```

A native viewer can keep its own session and call `render_design` or `render_gds`
with its mutable scene and the same options on the owning thread. The result
contains encoded bytes and typed metadata. `style::resolve` also exposes the
ordered paint passes, physical layers and chosen files independently. Use
`StyleSpec.workspace` to specify a project directory for a retained GDS scene.
The typed `RenderRequest` accepts a classified `RenderInput` plus design and
image options. The CLI assembles trusted inputs and workspace envelope permissions through
its existing configuration reader. The file helper uses offline defaults.

## Coordinates and styles

- Select a unique root by default. Multiple GDS roots require `--cell NAME`,
  which can also select a substructure. Depth zero draws local geometry and
  the immediate child bounds. Layout space is y-up.
- Explicit boxes are unpadded. Automatic bounds add 5% per side. Padding accepts
  fractions, percentages and micrometres. The default width is 1600 device
  pixels. One specified dimension derives the other. Two dimensions fit the
  layout centrally. Fixed scale accepts at most one explicit dimension.
- JSON reports the actual plot bounds after aspect fitting. The legend occupies
  the right of the output. DPR scales pattern pixels, stroke widths and marks.
  The default limit is 67,108,864 pixels. PNG uses RGBA8, filter None and a
  pure Rust zlib stream. Compression levels none, fast, default and best map
  to 0, 1, 6 and 9. All levels 0 through 9 are accepted.
- An explicit styles file, project `use` and the bound implementation's
  `tool_config["viewer"]` are candidates in that order. Project entries override
  the selected table. With no file the default is dark classic stipple.
  The alternative is translucent. Builtins and the palette are compiled from
  Viewer JSON. Missing layers in a styled design use grey outlines.
- Grid, axes, text, scale and legend are off by default. `--annotate` enables
  all except the grid. Text comes from physical TEXT elements, including labels
  emitted by the technology's pin renderer. PNG uses a compact Latin bitmap
  font with a fallback glyph. SVG retains text for the reader's font system.

## Rendering model and limits

PNG uses the owner's parallel layer renderer on a global device grid with
bounded job rectangles. Only step-1 results are accepted. The compositor unions
coverage before alpha blending each pass. Local vector pages supply text,
selected substructures, depth limits and SVG. SVG instances reference local
page paths in clip paths. Fill and dash patterns live in output space and
remain aligned across rotations and reflections. The SVG limit defaults to
250,000 expanded primitives. Use a smaller box or depth, or PNG, for large
scenes. The native placement path supports orthogonal unit-scale transforms
and integer DBU array pitches. Unsupported placement transforms return errors.
Static export uses stable colours for blinking entries.

This L6 display crate lifts the floating-point ban locally. Double precision
is used for Viewer-compatible OKLab contrast and brightness, opacity, physical
scale and output coordinates. Raster coverage and projection use the shared
integer/rational grid. No floating-point or image dependencies are introduced
into language evaluation or the Wasm library. Ordered collections keep rendering
independent of worker completion order. Pixel tests compare both Viewer reference
images byte-for-byte after decompression.
