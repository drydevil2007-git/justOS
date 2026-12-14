import {C, FONT} from '../theme';
import {useSpring} from './anim';

export const Badge: React.FC<{title: string; detail?: string; delay: number; dot?: string}> = ({
  title,
  detail,
  delay,
  dot = C.orange,
}) => {
  const p = useSpring(delay, {damping: 16, stiffness: 160, mass: 0.6});
  return (
    <div
      style={{
        transform: `translateY(${(1 - p) * 24}px) scale(${0.94 + p * 0.06})`,
        opacity: Math.min(1, p * 1.4),
        background: 'rgba(20,20,18,0.86)',
        border: `1px solid ${C.line}`,
        borderRadius: 22,
        padding: '20px 26px',
        display: 'flex',
        gap: 18,
        alignItems: 'flex-start',
        width: 470,
      }}
    >
      <div style={{width: 12, height: 12, borderRadius: 6, background: dot, marginTop: 12, flex: 'none'}} />
      <div>
        <div style={{fontFamily: FONT.sans, fontSize: 32, fontWeight: 560, color: C.text, letterSpacing: '-0.02em'}}>{title}</div>
        {detail && <div style={{fontFamily: FONT.mono, fontSize: 19, color: C.dim, marginTop: 6}}>{detail}</div>}
      </div>
    </div>
  );
};
