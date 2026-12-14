// Prints the sound cues as timecodes (and writes out/cues.csv), for whoever
// cuts the music. Run: npm run cues
import {readFileSync, mkdirSync, writeFileSync} from 'node:fs';

const timeline = JSON.parse(readFileSync(new URL('../src/timeline.json', import.meta.url)));
const cues = JSON.parse(readFileSync(new URL('../src/cues.json', import.meta.url)));

const starts = {};
let at = 0;
for (const s of timeline.scenes) {
  starts[s.id] = at;
  at += s.frames - timeline.transition;
}
const fps = timeline.fps;
const tc = (f) => {
  const s = Math.floor(f / fps);
  return `00:00:${String(s).padStart(2, '0')}:${String(f % fps).padStart(2, '0')}`;
};

const rows = cues.map((c) => {
  const frame = starts[c.scene] + c.frame;
  return {frame, seconds: (frame / fps).toFixed(3), tc: tc(frame), kind: c.kind, note: c.note};
});
for (const r of rows) console.log(`${r.tc}  ${r.seconds.padStart(7)} s  ${r.kind.padEnd(9)} ${r.note}`);
mkdirSync(new URL('../out', import.meta.url), {recursive: true});
writeFileSync(
  new URL('../out/cues.csv', import.meta.url),
  'timecode,seconds,frame,kind,note\n' + rows.map((r) => `${r.tc},${r.seconds},${r.frame},${r.kind},"${r.note.replace(/"/g, '""')}"`).join('\n') + '\n',
);
console.log(`\n${rows.length} cues at ${fps} fps, written to out/cues.csv`);
