import {getStaticFiles} from 'remotion';

// Optional files: drop them in public/ and the trailer picks them up.
const has = (name: string) => getStaticFiles().some((f) => f.name === name);

/** A QEMU recording of justOS (see README). Replaces the screenshots in scenes 3 and 4. */
export const demoVideo = () => (has('demo-boot.mp4') ? 'demo-boot.mp4' : undefined);

/** Background music, if there is any. */
export const music = () => ['music.mp3', 'music.wav', 'music.m4a'].find(has);

/** Sound effect for a cue kind, if public/sfx/<kind>.wav exists. */
export const sfx = (kind: string) => (has(`sfx/${kind}.wav`) ? `sfx/${kind}.wav` : undefined);
