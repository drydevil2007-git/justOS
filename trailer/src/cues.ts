import list from './cues.json';
import {sceneStart, SceneId} from './timeline';

// Sound cues. Each one is tied to a frame inside a scene, so moving a scene
// moves its cues with it. `npm run cues` prints them as timecodes for a music
// editor; public/sfx/<kind>.wav, when present, is played at each cue.
export type Cue = {scene: SceneId; frame: number; kind: string; note: string; at: number};

export const CUES: Cue[] = list.map((c) => ({...c, scene: c.scene as SceneId, at: sceneStart(c.scene as SceneId) + c.frame}));
