import {useCurrentFrame, useVideoConfig, spring} from 'remotion';
import {C, FONT} from '../theme';

// Headline that rises word by word out of a mask. No blur, no glow: the type
// does the work.
export const Words: React.FC<{
  text: string;
  delay?: number;
  size?: number;
  stagger?: number;
  color?: string;
  accent?: string[]; // words drawn in orange
  weight?: number;
  align?: 'left' | 'center';
  tracking?: number;
}> = ({text, delay = 0, size = 96, stagger = 4, color = C.text, accent = [], weight = 560, align = 'center', tracking = -0.03}) => {
  const frame = useCurrentFrame();
  const {fps} = useVideoConfig();
  const words = text.split(' ');
  return (
    <div
      style={{
        fontFamily: FONT.sans,
        fontSize: size,
        fontWeight: weight,
        letterSpacing: `${tracking}em`,
        lineHeight: 1.08,
        color,
        display: 'flex',
        flexWrap: 'wrap',
        justifyContent: align === 'center' ? 'center' : 'flex-start',
        columnGap: '0.26em',
      }}
    >
      {words.map((w, i) => {
        const p = spring({frame: frame - delay - i * stagger, fps, config: {damping: 18, stiffness: 140, mass: 0.7}});
        return (
          <span key={i} style={{display: 'inline-block', overflow: 'hidden', paddingBottom: '0.12em', marginBottom: '-0.12em'}}>
            <span
              style={{
                display: 'inline-block',
                transform: `translateY(${(1 - p) * 110}%)`,
                color: accent.includes(w) ? C.orange : undefined,
              }}
            >
              {w}
            </span>
          </span>
        );
      })}
    </div>
  );
};
