import {AbsoluteFill, Audio, Sequence, interpolate, staticFile, useCurrentFrame} from 'remotion';
import {TransitionSeries, springTiming} from '@remotion/transitions';
import {fade} from '@remotion/transitions/fade';
import {slide} from '@remotion/transitions/slide';
import {Fonts} from './components/Fonts';
import {CUES} from './cues';
import {music, sfx} from './media';
import {Architecture} from './scenes/Architecture';
import {Compatibility} from './scenes/Compatibility';
import {Desktop} from './scenes/Desktop';
import {Hook} from './scenes/Hook';
import {Outro} from './scenes/Outro';
import {Philosophy} from './scenes/Philosophy';
import {C, FONT} from './theme';
import {TRANSITION, TOTAL, sceneFrames} from './timeline';

export type TrailerProps = {
  /** GitHub stars shown at the end. */
  stars: number;
  /** Seconds into public/demo-boot.mp4 to start scene 4's Linux side at. */
  compatVideoFrom: number;
  /** Draws each sound cue on screen, for timing music. */
  showCues: boolean;
};

const timing = springTiming({config: {damping: 200}, durationInFrames: TRANSITION});

const Sound: React.FC = () => {
  const track = music();
  return (
    <>
      {track && (
        <Audio
          src={staticFile(track)}
          volume={(f) => interpolate(f, [0, 12, TOTAL - 90, TOTAL], [0, 1, 1, 0], {extrapolateLeft: 'clamp', extrapolateRight: 'clamp'})}
        />
      )}
      {CUES.map((c, i) => {
        const file = sfx(c.kind);
        return file ? (
          <Sequence key={i} from={c.at} layout="none">
            <Audio src={staticFile(file)} />
          </Sequence>
        ) : null;
      })}
    </>
  );
};

const CueOverlay: React.FC = () => {
  const frame = useCurrentFrame();
  const live = CUES.filter((c) => frame >= c.at && frame < c.at + 30);
  return (
    <AbsoluteFill style={{pointerEvents: 'none', alignItems: 'flex-end', justifyContent: 'flex-end', padding: 24, gap: 6}}>
      {live.map((c, i) => (
        <div key={i} style={{fontFamily: FONT.mono, fontSize: 20, color: '#000', background: C.green, padding: '4px 10px', borderRadius: 6}}>
          {(c.at / 60).toFixed(2)}s {c.kind}: {c.note}
        </div>
      ))}
    </AbsoluteFill>
  );
};

export const Trailer: React.FC<TrailerProps> = ({stars, compatVideoFrom, showCues}) => (
  <AbsoluteFill style={{background: C.bg}}>
    <Fonts />
    <TransitionSeries>
      <TransitionSeries.Sequence durationInFrames={sceneFrames('hook')}>
        <Hook />
      </TransitionSeries.Sequence>
      <TransitionSeries.Transition presentation={slide({direction: 'from-bottom'})} timing={timing} />
      <TransitionSeries.Sequence durationInFrames={sceneFrames('architecture')}>
        <Architecture />
      </TransitionSeries.Sequence>
      <TransitionSeries.Transition presentation={slide({direction: 'from-right'})} timing={timing} />
      <TransitionSeries.Sequence durationInFrames={sceneFrames('desktop')}>
        <Desktop />
      </TransitionSeries.Sequence>
      <TransitionSeries.Transition presentation={slide({direction: 'from-right'})} timing={timing} />
      <TransitionSeries.Sequence durationInFrames={sceneFrames('compatibility')}>
        <Compatibility videoFrom={compatVideoFrom} />
      </TransitionSeries.Sequence>
      <TransitionSeries.Transition presentation={fade()} timing={timing} />
      <TransitionSeries.Sequence durationInFrames={sceneFrames('philosophy')}>
        <Philosophy />
      </TransitionSeries.Sequence>
      <TransitionSeries.Transition presentation={fade()} timing={timing} />
      <TransitionSeries.Sequence durationInFrames={sceneFrames('outro')}>
        <Outro stars={stars} />
      </TransitionSeries.Sequence>
    </TransitionSeries>
    <Sound />
    {showCues && <CueOverlay />}
  </AbsoluteFill>
);
