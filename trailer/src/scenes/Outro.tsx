import {AbsoluteFill, interpolate, useCurrentFrame, Easing} from 'remotion';
import {Mark, Wordmark} from '../components/Logo';
import {clamp, useSpring} from '../components/anim';
import {FACTS} from '../facts';
import {C, FONT} from '../theme';

// 43-50 s. The logo builds itself, then where to find it.
const Star: React.FC<{size: number}> = ({size}) => (
  <svg width={size} height={size} viewBox="0 0 24 24">
    <path fill={C.orange} d="M12 2.5l2.9 6.1 6.6.8-4.9 4.6 1.3 6.6L12 17.3l-5.9 3.3 1.3-6.6L2.5 9.4l6.6-.8z" />
  </svg>
);

const Row: React.FC<{delay: number; children: React.ReactNode}> = ({delay, children}) => {
  const p = useSpring(delay, {damping: 18, stiffness: 140});
  return <div style={{opacity: Math.min(1, p * 1.5), transform: `translateY(${(1 - p) * 22}px)`}}>{children}</div>;
};

export const Outro: React.FC<{stars: number}> = ({stars}) => {
  const frame = useCurrentFrame();
  const parts = [useSpring(8, {damping: 12, stiffness: 170}), useSpring(14, {damping: 12, stiffness: 170}), useSpring(20, {damping: 12, stiffness: 170})];
  const dot = useSpring(30, {damping: 9, stiffness: 160});
  const typed = interpolate(frame, [44, 84], [0, 1], clamp);
  const up = useSpring(118, {damping: 22, stiffness: 90});
  const glow = interpolate(frame, [30, 90], [0, 1], clamp);
  const starCount = Math.round(interpolate(frame, [150, 210], [0, stars], {...clamp, easing: Easing.out(Easing.cubic)}));
  const blink = frame < 84 || Math.floor((frame - 84) / 33) % 2 === 0;
  return (
    <AbsoluteFill style={{background: C.bg, alignItems: 'center', justifyContent: 'center'}}>
      {/* A soft warm light behind the mark, nothing more. */}
      <div
        style={{
          position: 'absolute',
          width: 1400,
          height: 1400,
          borderRadius: 700,
          background: 'radial-gradient(closest-side, rgba(255,90,31,0.20), rgba(255,90,31,0.06) 55%, rgba(255,90,31,0) 100%)',
          opacity: glow,
          transform: `translateY(${-up * 150}px)`,
        }}
      />
      <div style={{display: 'flex', flexDirection: 'column', alignItems: 'center', transform: `translateY(${-up * 150}px)`}}>
        <div style={{display: 'flex', alignItems: 'center', gap: 56}}>
          <Mark size={190} parts={parts} dot={dot} />
          <Wordmark height={98} shown={typed} cursor={blink} />
        </div>
      </div>
      <div style={{position: 'absolute', top: 600, left: 0, right: 0, display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 26}}>
        <Row delay={140}>
          <div style={{display: 'flex', alignItems: 'center', gap: 22, fontFamily: FONT.mono, fontSize: 40, color: C.text}}>
            {FACTS.repo}
            <div
              style={{display: 'flex', alignItems: 'center', gap: 10, border: `1px solid ${C.line}`, borderRadius: 14, padding: '6px 16px 6px 12px', fontVariantNumeric: 'tabular-nums'}}
            >
              <Star size={30} />
              {starCount}
            </div>
          </div>
        </Row>
        <Row delay={158}>
          <div style={{fontFamily: FONT.sans, fontSize: 40, fontWeight: 560, color: C.orange, letterSpacing: '-0.01em'}}>{FACTS.site}</div>
        </Row>
        <Row delay={200}>
          <div style={{fontFamily: FONT.mono, fontSize: 24, color: C.dim, background: '#141412', border: `1px solid ${C.line}`, borderRadius: 12, padding: '14px 22px', marginTop: 10}}>
            <span style={{color: C.orange}}>$</span> {FACTS.qemu}
          </div>
        </Row>
        <Row delay={230}>
          <div style={{fontFamily: FONT.sans, fontSize: 32, color: C.text, marginTop: 14}}>
            Open-source under {FACTS.license}. Star the repo & try it in QEMU.
          </div>
        </Row>
      </div>
    </AbsoluteFill>
  );
};
