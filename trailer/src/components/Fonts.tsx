import {useState} from 'react';
import {continueRender, delayRender, staticFile} from 'remotion';

// Allo is the justos.dev typeface; IBM Plex Mono is the site's mono.
const FACES: [string, string][] = [
  ['Allo', 'fonts/Allo.woff2'],
  ['Plex Mono', 'fonts/PlexMono.woff2'],
];

let loading: Promise<unknown> | null = null;

export const Fonts: React.FC = () => {
  const [handle] = useState(() => delayRender('fonts'));
  if (!loading) {
    loading = Promise.all(
      FACES.map(([family, file]) => {
        const face = new FontFace(family, `url(${staticFile(file)})`, {weight: '100 900'});
        document.fonts.add(face);
        return face.load();
      }),
    );
  }
  loading.then(() => continueRender(handle)).catch((e) => {
    console.error(e);
    continueRender(handle);
  });
  return null;
};
