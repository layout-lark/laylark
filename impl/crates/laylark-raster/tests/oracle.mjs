// Independent scene decomposition for reference.rs. Draw on the unsplit view.
import * as ref from '../../../../viewer/styles/raster.js';

const paint = ref.paint(0xffffff);
const target = () => {
  const t = ref.createTarget(53, 37, 0);
  ref.step(t);
  return t;
};
const local = ([x, y]) => [x + 8, y + 6];
export const covered = (t, x, y) => t.data[4 * ((30 - y) * t.w + x + 8)] !== 0;

export function oracle(n, dpr) {
  const planes = Array.from({length: 9}, target);
  const k = Math.max(1, Math.round(dpr));
  const crossWidth = 2 * dpr - 1;
  function box(x, y, u, v, tag = 0) {
    ref.box(planes[tag], paint, ...local([x,y]), ...local([u,v]));
  }
  function mark([x,y], tag) { box(x, y, x + 1, y + 1, tag); }
  function convex(points) { ref.convex(planes[0], paint, points.map(local)); }
  function edge(a, b) {
    mark(a, 8);
    mark(b, 8);
    const dx = b[0] - a[0], dy = b[1] - a[1];
    const tag = Math.abs(dx) >= Math.abs(dy) ? (dx > 0 ? 2 : 1) : (dy > 0 ? 4 : 3);
    ref.strip(planes[tag], paint, ...local(a), ...local(b), -dy, dx, k);
  }
  function outline(points) {
    points.forEach((p, i) => edge(p, points[(i + 1) % points.length]));
  }
  function cross(a, b) {
    const tag = Math.abs(a[0] - b[0]) >= Math.abs(a[1] - b[1]) ? 6 : 7;
    ref.segment(planes[tag], paint, ...local(a), ...local(b), crossWidth);
  }
  function rect(x,y,u,v) {
    box(x,y,u,v);
    outline([[x,y],[u,y],[u,v],[x,v]]);
    cross([x,y],[u,v]);
    cross([x,v],[u,y]);
  }
  switch (n) {
    case 0:
      rect(-4,-3,22,10);
      rect(27,1,35,26);
      rect(4,11,19,26);
      break;
    case 1: {
      const q = [[2,12],[15,-1],[28,12],[15,25]];
      convex(q);
      outline(q);
      cross(q[0],q[2]);
      cross(q[1],q[3]);
      break;
    }
    case 2: {
      const q = [[-12,1],[21,-4],[42,8],[29,27],[4,23]];
      convex(q);
      outline(q);
      break;
    }
    case 3:
      box(0,0,28,6);
      box(0,6,12,21);
      outline([[0,0],[28,0],[28,6],[12,6],[12,21],[0,21]]);
      break;
    case 4:
    case 5:
      box(2,2,30,7);
      box(2,7,9,16);
      box(21,7,30,16);
      box(2,16,30,26);
      outline([[2,2],[30,2],[30,26],[2,26]]);
      outline([[9,7],[9,16],[21,16],[21,7]]);
      break;
    case 6:
      convex([[2,2],[22,2],[12,12]]);
      convex([[2,22],[22,22],[12,12]]);
      outline([[2,2],[22,22],[2,22],[22,2]]);
      break;
    case 7:
      convex([[1,1],[5,5],[8,8]]);
      convex([[0,0],[3,6],[6,12]]);
      edge([1,2],[1,2]);
      break;
    case 8:
      rect(...[-6.5,-3.75,15.5,11.25].map(ref.snap));
      for (const p of [[-8,-6],[14,10],[15,11],[44,30],[45,31]]) {
        mark(p,5);
        mark(p,8);
      }
      edge([-22,-8],[57,34]);
      break;
    case 9: box(-2147483648,-2147483648,2147483647,2147483647); break;
    case 10: break;
    case 11:
      for (let y = -6; y < 31; y++) {
        for (let x = -8; x < 45; x++) if ((x+y) % 2 === 0) mark([x,y],5);
      }
      mark([44,-6],8);
      break;
    case 12:
      convex([[-5,5],[18,5],[32,10],[18,19],[-5,19]]);
      outline([[-5,5],[18,5],[32,10],[18,19],[-5,19]]);
      break;
    default: {
      const a = [n*31%59-12,n*17%43-10], b = [n*13%61-9,n*7%41-4];
      convex([a,b,[7,16]]);
      edge(a,b);
      cross(a,b);
    }
  }
  return planes;
}

// A one-device-pixel geometric band can contain two centers along a 45-degree tie.
export function diagonalProbe() {
  const t = target();
  ref.strip(t, paint, 1,1,6,6,-5,5,1);
  return [1,2,3,4].filter(y => covered(t, 2-8, y-6));
}
