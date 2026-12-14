import timeline from './timeline.json';

// Scene lengths in frames at 60 fps live in timeline.json, so the cue export
// script can read them too. Neighbouring scenes overlap by `transition`
// frames: 0, 7, 16, 25, 35 and 43 seconds, 50.4 seconds in all.
export const TRANSITION = timeline.transition;
export const SCENES = timeline.scenes;
export type SceneId = 'hook' | 'architecture' | 'desktop' | 'compatibility' | 'philosophy' | 'outro';

export const sceneStart = (id: SceneId) => {
  let at = 0;
  for (const s of SCENES) {
    if (s.id === id) return at;
    at += s.frames - TRANSITION;
  }
  throw new Error(`no scene ${id}`);
};

export const sceneFrames = (id: SceneId) => SCENES.find((s) => s.id === id)!.frames;

export const TOTAL = SCENES.reduce((n, s) => n + s.frames, 0) - TRANSITION * (SCENES.length - 1);
