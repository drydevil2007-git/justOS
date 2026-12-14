import {AbsoluteFill, interpolate, useCurrentFrame, Easing} from 'remotion';
import {Badge} from '../components/Badge';
import {Screen} from '../components/Screen';
import {Words} from '../components/Words';
import {useSpring} from '../components/anim';
import {demoVideo} from '../media';
import {C, FONT} from '../theme';

// 16-25 s. The real desktop, tilted in 3D, with what makes it ours.
// Screenshots: docs/screenshots/readme in the justOS repo, 1600x900.
const SHOTS = ['lock.jpg', 'desktop.jpg', 'control-center.jpg', 'music.jpg', 'store.jpg'];
const EVERY = 110;

export const Desktop: React.FC = () => {
  const frame = useCurrentFrame();
  const enter = useSpring(0, {damping: 22, stiffness: 70, mass: 1});
  const drift = Easing.inOut(Easing.sin)(Math.min(1, frame / 564));
  const ry = interpolate(enter, [0, 1], [38, 20]) - drift * 10;
  const rx = interpolate(enter, [0, 1], [14, 6]) - drift * 3;
  const z = interpolate(enter, [0, 1], [-500, 0]);
  const video = demoVideo();
  return (
    <AbsoluteFill style={{background: C.bg}}>
      <div style={{position: 'absolute', left: 70, top: 0, bottom: 0, width: 1220, display: 'flex', alignItems: 'center', perspective: 2400}}>
        <div style={{transform: `translateZ(${z}px) rotateY(${ry}deg) rotateX(${rx}deg)`, transformOrigin: '30% 50%'}}>
          <Screen shots={SHOTS} every={EVERY} video={video} width={1200} radius={20} />
        </div>
      </div>
      <div style={{position: 'absolute', right: 110, top: 0, bottom: 0, width: 480, display: 'flex', flexDirection: 'column', justifyContent: 'center', gap: 20}}>
        <div style={{fontFamily: FONT.mono, fontSize: 22, color: C.orange, marginBottom: 4, opacity: useSpring(20)}}>The desktop</div>
        <div style={{marginBottom: 22}}>
          <Words text="Ours, pixel by pixel." size={60} delay={30} align="left" />
        </div>
        <Badge delay={140} title="Hand-designed in Figma" detail="every screen, component and icon" />
        <Badge delay={260} title="Own windowing & compositor" detail="kernel/src/gui · justwl" />
        <Badge delay={380} title="Native package formats" detail=".app apps · .jdp drivers · .deb" />
      </div>
    </AbsoluteFill>
  );
};
