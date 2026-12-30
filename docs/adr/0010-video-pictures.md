# 0010: Videos mix eight moments and keep surfaces as cube maps

**Status:** accepted, 2026-12-30

## Problem

Videos made with FLASH looked worse than one an AI made with Python and its own shader. Surfaces were
pictures of 1024 by 512 points, blurred from near. Light had no range above white, and nothing moved softly.

## Decision

- A frame is the mean of 8 moments while the shutter is open, up to 32 when the camera moves fast. Each
  moment sees a little beside the last one. One mechanism gives smooth edges, soft shadows and blur.
- Light is kept in 16-bit floating point until the end, so bright things can spill over (bloom).
- Ready surfaces are GLSL. For a ball the graphics chip works each one out once, into a cube map as fine as
  the ball is large on the screen. Working them out for each moment took 134 to 205 ms a frame for one
  large planet; with cube maps the same scenes take 23 to 30 ms (Apple M3 Max, 1920 by 1080, clips of 2 s, with
  the start of the browser).
- The coasts of the Earth are 720 by 360 bits, 5.9 kB in the library, made from the GLOBE elevation data of
  NOAA (public domain) by way of the Python package global-land-mask (MIT).

## Consequences

- Without a graphics chip only 2 moments are mixed: rougher edges, but a video still finishes.
- The code of a scene runs about ten times for each frame, so it must depend only on `t`, as the guide says.
- `marble` and `wood` depend on the place in the thing and not on a direction, so on boxes and tubes they
  are worked out for each moment, and large ones are slower.
