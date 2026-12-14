import {C} from '../theme';

// The justOS logo from justos.dev (public/logo-dark.svg): the four-part mark
// and the pixel wordmark JUSTOS with its block cursor. Drawn inline so each
// part can move on its own.

// [x, y, w, h, orange?] on the 7-unit pixel grid of the wordmark.
const PIXELS: [number, number, number, number, number][] = [[0,0,5,1,0], [3,1,1,1,0], [3,2,1,1,0], [3,3,1,1,0], [3,4,1,1,0], [0,5,1,1,0], [3,5,1,1,0], [1,6,2,1,0], [6,0,1,1,0], [10,0,1,1,0], [6,1,1,1,0], [10,1,1,1,0], [6,2,1,1,0], [10,2,1,1,0], [6,3,1,1,0], [10,3,1,1,0], [6,4,1,1,0], [10,4,1,1,0], [6,5,1,1,0], [10,5,1,1,0], [7,6,3,1,0], [13,0,4,1,0], [12,1,1,1,0], [12,2,1,1,0], [13,3,3,1,0], [16,4,1,1,0], [16,5,1,1,0], [12,6,4,1,0], [18,0,5,1,0], [20,1,1,1,0], [20,2,1,1,0], [20,3,1,1,0], [20,4,1,1,0], [20,5,1,1,0], [20,6,1,1,0], [25,0,3,1,1], [24,1,1,1,1], [28,1,1,1,1], [24,2,1,1,1], [28,2,1,1,1], [24,3,1,1,1], [28,3,1,1,1], [24,4,1,1,1], [28,4,1,1,1], [24,5,1,1,1], [28,5,1,1,1], [25,6,3,1,1], [31,0,4,1,1], [30,1,1,1,1], [30,2,1,1,1], [31,3,3,1,1], [34,4,1,1,1], [34,5,1,1,1], [30,6,4,1,1]];

export const Mark: React.FC<{size: number; parts?: number[]; dot?: number}> = ({size, parts = [1, 1, 1], dot = 1}) => (
  <svg width={size} height={size} viewBox="0 0 98 98" style={{overflow: 'visible'}}>
    <path fill={C.text} style={{opacity: parts[0], transform: `scale(${parts[0]})`, transformOrigin: '23px 23px'}} d="M0 40A40 40 0 0 1 40 0H41A5 5 0 0 1 46 5V41A5 5 0 0 1 41 46H5A5 5 0 0 1 0 41Z" />
    <rect fill={C.text} style={{opacity: parts[1], transform: `scale(${parts[1]})`, transformOrigin: '75px 23px'}} x="52" y="0" width="46" height="46" rx="5" />
    <path fill={C.text} style={{opacity: parts[2], transform: `scale(${parts[2]})`, transformOrigin: '75px 75px'}} d="M57 52H93A5 5 0 0 1 98 57V58A40 40 0 0 1 58 98H57A5 5 0 0 1 52 93V57A5 5 0 0 1 57 52Z" />
    <circle fill={C.orange} cx="23" cy="75" r={23 * dot} />
  </svg>
);

/** Pixel wordmark. `shown` (0..1) types it in letter by letter; the cursor blinks on `blink`. */
export const Wordmark: React.FC<{height: number; shown?: number; cursor?: boolean}> = ({height, shown = 1, cursor = true}) => {
  const unit = height / 7;
  const maxX = shown * 36;
  return (
    <svg width={unit * 40} height={height} viewBox="0 0 40 7" shapeRendering="crispEdges">
      {PIXELS.filter(([x]) => x < maxX).map(([x, y, w, h, o], i) => (
        <rect key={i} x={x} y={y} width={w} height={h} fill={o ? C.orange : C.text} />
      ))}
      {cursor && <rect x={Math.min(36, Math.ceil(maxX / 6) * 6)} y={0} width={4} height={7} fill={C.orange} />}
    </svg>
  );
};
