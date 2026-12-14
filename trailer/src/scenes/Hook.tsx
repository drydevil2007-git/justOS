import {AbsoluteFill, interpolate, random, useCurrentFrame, useVideoConfig, spring} from 'remotion';
import {BOOT_LOG, stamp} from '../bootlog';
import {Words} from '../components/Words';
import {clamp} from '../components/anim';
import {FACTS} from '../facts';
import {C, FONT, H, W} from '../theme';

// 0-7 s. A dare in a chat, a glitch, then the kernel actually booting.
const T = {
  me: 18, // first bubble
  typing: 62, // the friend starts typing
  reply: 100, // "Good luck with that"
  glitch: 196, // cut
  log: 208, // boot log starts
  later: 330, // "Seven weeks later."
  boots: 380, // "It boots."
};

const Bubble: React.FC<{side: 'me' | 'them'; delay: number; children: React.ReactNode}> = ({side, delay, children}) => {
  const frame = useCurrentFrame();
  const {fps} = useVideoConfig();
  const p = spring({frame: frame - delay, fps, config: {damping: 14, stiffness: 190, mass: 0.6}});
  const me = side === 'me';
  return (
    <div style={{display: 'flex', justifyContent: me ? 'flex-end' : 'flex-start'}}>
      <div
        style={{
          transform: `translateY(${(1 - p) * 40}px) scale(${0.7 + p * 0.3})`,
          transformOrigin: me ? '100% 100%' : '0% 100%',
          opacity: Math.min(1, p * 2),
          background: me ? C.orange : '#232320',
          color: me ? '#fff8f2' : C.text,
          fontFamily: FONT.sans,
          fontSize: 50,
          fontWeight: 500,
          letterSpacing: '-0.015em',
          lineHeight: 1.18,
          padding: '24px 34px',
          borderRadius: 40,
          borderBottomRightRadius: me ? 12 : 40,
          borderBottomLeftRadius: me ? 40 : 12,
          maxWidth: 860,
        }}
      >
        {children}
      </div>
    </div>
  );
};

const Typing: React.FC<{from: number; to: number}> = ({from, to}) => {
  const frame = useCurrentFrame();
  const {fps} = useVideoConfig();
  if (frame < from || frame >= to) return null;
  const p = spring({frame: frame - from, fps, config: {damping: 14, stiffness: 200}});
  return (
    <div
      style={{
        display: 'flex',
        gap: 10,
        background: '#232320',
        padding: '26px 30px',
        borderRadius: 40,
        borderBottomLeftRadius: 12,
        width: 'fit-content',
        transform: `scale(${0.6 + p * 0.4})`,
        transformOrigin: '0% 100%',
      }}
    >
      {[0, 1, 2].map((i) => (
        <div
          key={i}
          style={{
            width: 16,
            height: 16,
            borderRadius: 8,
            background: C.dim,
            opacity: 0.4 + 0.6 * Math.max(0, Math.sin((frame - from) / 5 - i * 0.9)),
          }}
        />
      ))}
    </div>
  );
};

const Chat: React.FC = () => {
  const frame = useCurrentFrame();
  // The camera eases in while the dare lands.
  const z = interpolate(frame, [0, T.glitch], [1, 1.06], clamp);
  const lift = interpolate(frame, [T.typing - 6, T.typing + 10], [0, -60], clamp);
  return (
    <AbsoluteFill style={{background: C.bg, alignItems: 'center', justifyContent: 'center'}}>
      <div style={{width: 1180, transform: `scale(${z}) translateY(${lift}px)`, display: 'flex', flexDirection: 'column', gap: 26}}>
        <div style={{textAlign: 'center', fontFamily: FONT.mono, fontSize: 22, color: C.dim, marginBottom: 18, opacity: interpolate(frame, [0, 14], [0, 1], clamp)}}>
          22 October 2026
        </div>
        <Bubble side="me" delay={T.me}>U know what, let's create an OS from scratch!</Bubble>
        <div style={{height: 104, position: 'relative'}}>
          <div style={{position: 'absolute', left: 0, bottom: 0}}>
            <Typing from={T.typing} to={T.reply} />
          </div>
          {frame >= T.reply && (
            <div style={{position: 'absolute', left: 0, bottom: 0, right: 0}}>
              <Bubble side="them" delay={T.reply}>Good luck with that! 💀</Bubble>
            </div>
          )}
        </div>
      </div>
    </AbsoluteFill>
  );
};

const LINE = 40; // px per log line

const Log: React.FC<{dim: number}> = ({dim}) => {
  const frame = useCurrentFrame() - T.log;
  // A new line every 6 frames (10 per second), the first ones a bit faster.
  const shown = Math.floor(interpolate(frame, [0, 6, 110], [0, 4, BOOT_LOG.length], clamp));
  const scroll = Math.max(0, shown - 22) * LINE;
  const bar = interpolate(frame, [0, 10], [0, W], clamp);
  return (
    <AbsoluteFill style={{background: '#000', opacity: 1}}>
      <div style={{position: 'absolute', top: 0, left: 0, height: 4, width: bar, background: C.console}} />
      <div
        style={{
          position: 'absolute',
          left: 70,
          top: 60 - scroll,
          fontFamily: FONT.mono,
          fontSize: 27,
          lineHeight: `${LINE}px`,
          color: C.text,
          whiteSpace: 'pre',
          opacity: dim,
        }}
      >
        {BOOT_LOG.slice(0, shown).map((l, i) => {
          if (l.kind === 'blank') return <div key={i}>&nbsp;</div>;
          if (l.kind === 'title')
            return (
              <div key={i} style={{fontSize: 40, lineHeight: `${LINE * 1.5}px`}}>
                {'  '}
                <b style={{fontWeight: 400, color: '#fff'}}>justOS</b>
                <span style={{color: C.console}}>█</span> <span style={{color: '#8c8c86'}}>0.18.0</span>
              </div>
            );
          if (l.kind === 'sub') return <div key={i} style={{color: '#8c8c86'}}>{'  ' + l.text}</div>;
          return (
            <div key={i}>
              <span style={{color: '#8c8c86'}}>{stamp(l.ms)}</span> <span style={{color: C.console}}>{l.level}</span>{' '}
              <span style={{color: '#8c8c86'}}>{l.source}:</span> {l.text}
            </div>
          );
        })}
        {shown < BOOT_LOG.length && <span style={{background: C.text, color: C.text}}>_</span>}
      </div>
    </AbsoluteFill>
  );
};

// A few frames of torn scan lines between the chat and the log. Seeded, so
// every render is the same.
const Glitch: React.FC = () => {
  const frame = useCurrentFrame();
  const f = frame - T.glitch;
  const bands = 9;
  return (
    <AbsoluteFill style={{background: '#000'}}>
      {Array.from({length: bands}).map((_, i) => {
        const top = (H / bands) * i;
        const dx = (random(`g${f}-${i}`) - 0.5) * 260;
        const showLog = random(`s${f}-${i}`) > 0.55;
        return (
          <div key={i} style={{position: 'absolute', left: 0, top, width: W, height: H / bands + 1, overflow: 'hidden'}}>
            <div style={{position: 'absolute', left: dx, top: -top, width: W, height: H}}>{showLog ? <Log dim={1} /> : <Chat />}</div>
            {random(`c${f}-${i}`) > 0.7 && (
              <div style={{position: 'absolute', inset: 0, background: random(`k${f}-${i}`) > 0.5 ? C.orange : C.console, mixBlendMode: 'multiply', opacity: 0.8}} />
            )}
          </div>
        );
      })}
    </AbsoluteFill>
  );
};

export const Hook: React.FC = () => {
  const frame = useCurrentFrame();
  const dim = interpolate(frame, [T.later - 10, T.later + 6], [1, 0.16], clamp);
  return (
    <AbsoluteFill style={{background: '#000'}}>
      {frame < T.glitch && <Chat />}
      {frame >= T.glitch && frame < T.log && <Glitch />}
      {frame >= T.log && <Log dim={dim} />}
      {frame >= T.later && (
        <AbsoluteFill style={{alignItems: 'center', justifyContent: 'center', gap: 10, flexDirection: 'column'}}>
          <Words text={FACTS.later} size={120} delay={T.later} />
          {frame >= T.boots && <Words text="It boots." size={120} delay={T.boots} accent={['boots.']} />}
        </AbsoluteFill>
      )}
    </AbsoluteFill>
  );
};
