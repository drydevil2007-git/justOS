import {Composition} from 'remotion';
import {Trailer, TrailerProps} from './Trailer';
import {FACTS} from './facts';
import {FPS, H, W} from './theme';
import {TOTAL} from './timeline';

const defaults: TrailerProps = {stars: FACTS.stars, compatVideoFrom: 9, showCues: false};

export const Root: React.FC = () => (
  <>
    <Composition id="JustOSTrailer" component={Trailer} durationInFrames={TOTAL} fps={FPS} width={W} height={H} defaultProps={defaults} />
    {/* Same film with the sound cues drawn on screen, for timing music. */}
    <Composition id="JustOSTrailerCues" component={Trailer} durationInFrames={TOTAL} fps={FPS} width={W} height={H} defaultProps={{...defaults, showCues: true}} />
  </>
);
