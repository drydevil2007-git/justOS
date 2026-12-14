import {AbsoluteFill, Img, OffthreadVideo, interpolate, staticFile, useCurrentFrame} from 'remotion';
import {C} from '../theme';

// A real justOS screenshot (or a recording) in a thin frame, the way the
// screen sits inside a monitor bezel.
export const Screen: React.FC<{
  shots?: string[]; // file names in public/shots, crossfaded in order
  every?: number; // frames per shot
  video?: string; // file in public/, used instead of shots when given
  videoFrom?: number; // seconds into the video to start at
  width: number;
  ratio?: number;
  radius?: number;
  style?: React.CSSProperties;
}> = ({shots = [], every = 120, video, videoFrom = 0, width, ratio = 16 / 9, radius = 18, style}) => {
  const frame = useCurrentFrame();
  const height = width / ratio;
  return (
    <div
      style={{
        width,
        height,
        borderRadius: radius,
        overflow: 'hidden',
        position: 'relative',
        background: '#000',
        boxShadow: `0 0 0 1px ${C.line}, 0 40px 120px rgba(0,0,0,0.55)`,
        ...style,
      }}
    >
      {video ? (
        <OffthreadVideo src={staticFile(video)} trimBefore={Math.round(videoFrom * 60)} muted style={{width: '100%', height: '100%', objectFit: 'cover'}} />
      ) : (
        shots.map((s, i) => {
          const start = i * every;
          const fadeIn = i === 0 ? 1 : interpolate(frame, [start - 14, start], [0, 1], {extrapolateLeft: 'clamp', extrapolateRight: 'clamp'});
          if (frame < start - 14 && i > 0) return null;
          // A slow push on each shot so stills never sit dead.
          const z = interpolate(frame - start, [0, every + 30], [1.0, 1.035], {extrapolateLeft: 'clamp', extrapolateRight: 'clamp'});
          return (
            <AbsoluteFill key={s} style={{opacity: fadeIn}}>
              <Img
                src={staticFile(`shots/${s}`)}
                style={{width: '100%', height: '100%', objectFit: 'cover', objectPosition: 'top center', transform: `scale(${z})`}}
              />
            </AbsoluteFill>
          );
        })
      )}
    </div>
  );
};
