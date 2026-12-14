import {AbsoluteFill, Sequence, interpolate, useCurrentFrame} from 'remotion';
import {Screen} from '../components/Screen';
import {Words} from '../components/Words';
import {clamp, useSpring} from '../components/anim';
import {demoVideo} from '../media';
import {C, FONT} from '../theme';

// 25-35 s. Linux programs on the left, Windows programs on the right.
// Linux: an ELF's `syscall` instructions are answered by kernel/src/linux.
// Windows: an MZ file goes to apps/winrun (small MinGW programs) or to Wine 10
// (real ones, such as Excel from Microsoft 365).
const EVERY = 150;

const Side: React.FC<{
  side: 'left' | 'right';
  delay: number;
  label: string;
  path: string;
  shots: string[];
  names: string[];
  video?: string;
  videoFrom?: number;
}> = ({side, delay, label, path, shots, names, video, videoFrom}) => {
  const frame = useCurrentFrame();
  const p = useSpring(delay, {damping: 20, stiffness: 90});
  const left = side === 'left';
  const ry = (left ? 1 : -1) * interpolate(p, [0, 1], [30, 10]);
  const x = (left ? -1 : 1) * (1 - p) * 300;
  const index = Math.min(names.length - 1, Math.floor(Math.max(0, frame - delay + 7) / EVERY));
  return (
    <div style={{flex: 1, display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 30, opacity: Math.min(1, p * 1.5), transform: `translateX(${x}px)`}}>
      <div style={{textAlign: 'center'}}>
        <div style={{fontFamily: FONT.sans, fontSize: 46, fontWeight: 560, color: C.text, letterSpacing: '-0.02em'}}>{label}</div>
        <div style={{fontFamily: FONT.mono, fontSize: 21, color: C.dim, marginTop: 8}}>{path}</div>
      </div>
      <div style={{perspective: 2000}}>
        <div style={{transform: `rotateY(${ry}deg)`}}>
          <Sequence from={delay} layout="none">
            <Screen shots={video ? [] : shots} video={video} videoFrom={videoFrom} every={EVERY} width={740} ratio={3 / 2} radius={16} />
          </Sequence>
        </div>
      </div>
      <div style={{fontFamily: FONT.mono, fontSize: 22, color: C.text, height: 30}}>
        {video ? 'recorded in QEMU' : names[index]}
      </div>
    </div>
  );
};

export const Compatibility: React.FC<{videoFrom: number}> = ({videoFrom}) => {
  const frame = useCurrentFrame();
  const line = interpolate(frame, [20, 60], [0, 1], clamp);
  const tag = useSpring(372);
  const video = demoVideo();
  return (
    <AbsoluteFill style={{background: C.bg}}>
      <div style={{position: 'absolute', top: 76, left: 0, right: 0}}>
        <Words text="Run Linux ELF & Windows PE apps." size={66} delay={8} stagger={3} accent={['ELF', 'PE']} />
      </div>
      <div style={{position: 'absolute', left: '50%', top: 230, width: 1, height: 640 * line, background: C.line}} />
      <div style={{position: 'absolute', top: 230, left: 60, right: 60, display: 'flex'}}>
        <Side
          side="left"
          delay={36}
          label="Linux"
          path="ELF → syscall → kernel/src/linux"
          shots={['app-firefox.jpg', 'app-gimp.jpg', 'app-libreoffice.jpg']}
          names={['Firefox ESR', 'GIMP 3', 'LibreOffice']}
          video={video}
          videoFrom={videoFrom}
        />
        <Side
          side="right"
          delay={72}
          label="Windows"
          path="MZ → winrun · Wine 10"
          shots={['app-excel.jpg', 'windows-setup.jpg', 'autocad-installer.jpg']}
          names={['Excel (Microsoft 365)', 'any .exe opens with a click', 'AutoCAD 2027 installer']}
        />
      </div>
      <div
        style={{
          position: 'absolute',
          bottom: 58,
          left: 0,
          right: 0,
          textAlign: 'center',
          fontFamily: FONT.sans,
          fontSize: 44,
          fontWeight: 560,
          letterSpacing: '-0.02em',
          color: C.text,
          opacity: tag,
          transform: `translateY(${(1 - tag) * 24}px)`,
        }}
      >
        No dual-boot. No virtual machine. <span style={{color: C.orange}}>Just justOS.</span>
      </div>
    </AbsoluteFill>
  );
};
