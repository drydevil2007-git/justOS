import {interpolate, spring, useCurrentFrame, useVideoConfig, Easing} from 'remotion';

/** 0 -> 1 spring that starts `delay` frames into the current sequence. */
export const useSpring = (delay = 0, config: {damping?: number; stiffness?: number; mass?: number} = {}) => {
  const frame = useCurrentFrame();
  const {fps} = useVideoConfig();
  return spring({frame: frame - delay, fps, config: {damping: 200, ...config}});
};

/** 1 until `start`, then eases to 0 by `start + length`: for leaving the frame. */
export const useOut = (start: number, length = 18) => {
  const frame = useCurrentFrame();
  return interpolate(frame, [start, start + length], [1, 0], {
    extrapolateLeft: 'clamp',
    extrapolateRight: 'clamp',
    easing: Easing.in(Easing.cubic),
  });
};

export const clamp = {extrapolateLeft: 'clamp', extrapolateRight: 'clamp'} as const;
