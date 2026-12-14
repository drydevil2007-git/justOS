import {AbsoluteFill, interpolate, useCurrentFrame, Easing} from 'remotion';
import {Words} from '../components/Words';
import {clamp, useSpring} from '../components/anim';
import {FACTS} from '../facts';
import {C, FONT} from '../theme';

// 35-43 s. Who made it, how, and how far along it is. Every number comes
// from facts.ts.
const BAR = 114;
const STATS = 250;

const count = (frame: number, from: number, to: number, len = 50) =>
  Math.round(interpolate(frame, [from, from + len], [0, to], {...clamp, easing: Easing.out(Easing.cubic)}));

const Stat: React.FC<{value: string; label: string; delay: number}> = ({value, label, delay}) => {
  const p = useSpring(delay, {damping: 18, stiffness: 150});
  return (
    <div style={{opacity: Math.min(1, p * 1.5), transform: `translateY(${(1 - p) * 26}px)`, borderTop: `1px solid ${C.line}`, paddingTop: 18}}>
      <div style={{fontFamily: FONT.sans, fontSize: 64, fontWeight: 600, color: C.text, letterSpacing: '-0.03em', fontVariantNumeric: 'tabular-nums'}}>{value}</div>
      <div style={{fontFamily: FONT.mono, fontSize: 21, color: C.dim, marginTop: 4}}>{label}</div>
    </div>
  );
};

const Point: React.FC<{delay: number; children: React.ReactNode; dot?: string}> = ({delay, children, dot = C.text}) => {
  const p = useSpring(delay, {damping: 18, stiffness: 150});
  return (
    <div style={{display: 'flex', gap: 22, alignItems: 'baseline', opacity: Math.min(1, p * 1.5), transform: `translateX(${(1 - p) * 30}px)`}}>
      <div style={{width: 10, height: 10, borderRadius: 5, background: dot, flex: 'none', transform: 'translateY(-6px)'}} />
      <div style={{fontFamily: FONT.sans, fontSize: 34, lineHeight: 1.3, color: C.text, letterSpacing: '-0.01em'}}>{children}</div>
    </div>
  );
};

export const Philosophy: React.FC = () => {
  const frame = useCurrentFrame();
  const fill = interpolate(frame, [BAR, BAR + 90], [0, FACTS.works], {...clamp, easing: Easing.inOut(Easing.cubic)});
  const barIn = useSpring(BAR - 16);
  return (
    <AbsoluteFill style={{background: C.bg}}>
      <div style={{position: 'absolute', left: 120, top: 120, width: 1000}}>
        <Words text="A human idea, built with AI, not by AI." size={84} delay={6} stagger={4} align="left" accent={['human']} />
        <div style={{marginTop: 70, opacity: barIn}}>
          <div style={{display: 'flex', justifyContent: 'space-between', fontFamily: FONT.sans, fontSize: 30, color: C.dim, marginBottom: 16}}>
            <span>of justOS works today</span>
            <span style={{fontFamily: FONT.mono, color: C.text, fontVariantNumeric: 'tabular-nums'}}>{Math.round(fill)}%</span>
          </div>
          <div style={{height: 14, borderRadius: 7, background: '#1d1d1a', overflow: 'hidden'}}>
            <div style={{height: '100%', width: `${fill}%`, borderRadius: 7, background: C.orange}} />
          </div>
        </div>
        <div style={{marginTop: 64, display: 'grid', gridTemplateColumns: 'repeat(4, 1fr)', gap: 36}}>
          <Stat delay={STATS} value={count(frame, STATS, FACTS.commits).toLocaleString('en-US')} label="commits" />
          <Stat delay={STATS + 8} value={`${Math.round(count(frame, STATS + 8, FACTS.rustLines) / 1000)}k`} label="lines of Rust" />
          <Stat delay={STATS + 16} value={String(count(frame, STATS + 16, FACTS.drivers))} label="drivers" />
          <Stat delay={STATS + 24} value={FACTS.license} label="license" />
        </div>
      </div>
      <div style={{position: 'absolute', right: 110, top: 0, bottom: 0, width: 600, display: 'flex', flexDirection: 'column', justifyContent: 'center', gap: 34}}>
        <Point delay={150}>Made by two 16-year-olds in Italy.</Point>
        <Point delay={180}>Every screen drawn by hand in Figma.</Point>
        <Point delay={210}>AI agents helped write the code. The ideas are ours.</Point>
        <Point delay={330} dot={C.orange}>
          Next: Wi-Fi on real cards and GPU acceleration.
        </Point>
      </div>
    </AbsoluteFill>
  );
};
