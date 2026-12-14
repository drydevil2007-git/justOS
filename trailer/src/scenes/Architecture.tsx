import {AbsoluteFill, interpolate, useCurrentFrame, useVideoConfig, spring} from 'remotion';
import {Words} from '../components/Words';
import {clamp, useSpring} from '../components/anim';
import {C, FONT} from '../theme';

// 7-16 s. justOS from the boot loader up, each layer with the folder it
// lives in. Built bottom-up, the way the system starts.
const LAYERS = [
  {name: 'Your apps', what: 'Firefox · LibreOffice · GIMP · Wine', where: '.deb from Debian'},
  {name: 'Desktop', what: 'windows and the dynamic bar', where: 'kernel/src/gui · libs/justui'},
  {name: 'Wayland', what: 'justwl, our own compositor', where: 'system/linux/justwl'},
  {name: 'Linux & Windows', what: 'ELF system calls · PE loader', where: 'kernel/src/linux · apps/winrun'},
  {name: 'File system', what: 'JustFS, FAT, NTFS', where: 'libs/justfs'},
  {name: 'Drivers', what: '33 drivers: disks, USB, sound, net', where: 'system/drivers · .jdp'},
  {name: 'Kernel', what: 'memory, tasks, up to 16 processors', where: 'system/kernel'},
  {name: 'Boot loader', what: 'JustBoot, for BIOS and UEFI', where: 'boot/bios · boot/uefi'},
];

const START = 30; // first layer lands
const STEP = 15; // frames between layers (a tick every 0.25 s)
const HEADLINE = 200;

const Layer: React.FC<{i: number; n: number}> = ({i, n}) => {
  const frame = useCurrentFrame();
  const {fps} = useVideoConfig();
  const order = n - 1 - i; // bottom first
  const delay = START + order * STEP;
  const p = spring({frame: frame - delay, fps, config: {damping: 15, stiffness: 150, mass: 0.7}});
  const l = LAYERS[i];
  const core = l.name === 'Kernel';
  // A sweep runs up the stack once it is complete: the system starting.
  const sweep = interpolate(frame, [START + n * STEP + 20 + order * 5, START + n * STEP + 34 + order * 5], [0, 1], clamp);
  const lit = Math.sin(sweep * Math.PI);
  return (
    <div
      style={{
        height: 86,
        borderRadius: 18,
        background: core ? 'rgba(255,90,31,0.14)' : C.panel,
        border: `1px solid ${core ? 'rgba(255,90,31,0.6)' : C.line}`,
        boxShadow: `inset 0 0 0 ${lit * 2}px ${C.orange}`,
        display: 'flex',
        alignItems: 'center',
        padding: '0 30px',
        gap: 26,
        transform: `translateY(${(1 - p) * 120}px) translateZ(${(1 - p) * 160}px)`,
        opacity: Math.min(1, p * 1.6),
      }}
    >
      <div style={{fontFamily: FONT.sans, fontSize: 32, fontWeight: 560, color: C.text, width: 250, letterSpacing: '-0.02em', whiteSpace: 'nowrap'}}>{l.name}</div>
      <div style={{fontFamily: FONT.sans, fontSize: 23, color: C.dim, flex: 1, whiteSpace: 'nowrap'}}>{l.what}</div>
      <div style={{fontFamily: FONT.mono, fontSize: 18, whiteSpace: 'nowrap', color: core ? C.orange : 'rgba(242,239,230,0.4)'}}>{l.where}</div>
    </div>
  );
};

export const Architecture: React.FC = () => {
  const frame = useCurrentFrame();
  const ry = interpolate(frame, [0, 564], [-24, -12]);
  const rx = interpolate(frame, [0, 564], [14, 8]);
  const sub = useSpring(HEADLINE + 40);
  return (
    <AbsoluteFill style={{background: C.bg}}>
      <div style={{position: 'absolute', left: 120, top: 0, bottom: 0, width: 640, display: 'flex', flexDirection: 'column', justifyContent: 'center'}}>
        <div style={{fontFamily: FONT.mono, fontSize: 22, color: C.orange, marginBottom: 26, opacity: useSpring(8)}}>Every layer. From scratch.</div>
        {frame >= HEADLINE && <Words text="Written from scratch in Rust." size={84} delay={HEADLINE} align="left" accent={['Rust.']} />}
        <div
          style={{
            fontFamily: FONT.sans,
            fontSize: 36,
            lineHeight: 1.3,
            color: C.dim,
            marginTop: 34,
            opacity: sub,
            transform: `translateY(${(1 - sub) * 20}px)`,
          }}
        >
          Zero Linux kernel underneath.
          <br />
          No third-party crates: just <span style={{fontFamily: FONT.mono, color: C.text}}>core</span> and{' '}
          <span style={{fontFamily: FONT.mono, color: C.text}}>alloc</span>.
        </div>
      </div>
      <div style={{position: 'absolute', right: 60, top: 0, bottom: 0, width: 1060, display: 'flex', alignItems: 'center', perspective: 2200}}>
        <div
          style={{
            width: '100%',
            display: 'flex',
            flexDirection: 'column',
            gap: 12,
            transform: `rotateY(${ry}deg) rotateX(${rx}deg)`,
            transformStyle: 'preserve-3d',
          }}
        >
          {LAYERS.map((_, i) => (
            <Layer key={i} i={i} n={LAYERS.length} />
          ))}
        </div>
      </div>
    </AbsoluteFill>
  );
};
