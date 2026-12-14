// The renderer's entry: WebGL2 where the browser has it, else Canvas 2D. `prefer` forces
// one ('webgl2' or 'canvas2d'; the page passes ?renderer=canvas2d through).
// A canvas keeps the first context it gives, so the fallback gets a fresh canvas.

import {WebGLRenderer} from './webgl.js';
import {Canvas2DRenderer} from './canvas2d.js';

export function createRenderer(canvas, overlay, prefer) {
  if (prefer !== 'canvas2d') {
    try {
      return new WebGLRenderer(canvas, overlay);
    } catch (e) {
      console.warn('WebGL2 is not available, drawing with Canvas 2D:', e.message);
    }
  }
  const fresh = canvas.cloneNode(false);
  canvas.replaceWith(fresh);
  return new Canvas2DRenderer(fresh, overlay);
}

export {Renderer} from './renderer.js';
