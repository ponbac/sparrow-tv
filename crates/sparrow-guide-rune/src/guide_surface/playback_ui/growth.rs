//! The picture growing from its dock to fullscreen, and back.

/// One sample moves the picture, the Guide behind it and the dock's chrome. The
/// window can resize on the way, so every frame lays out from the live bounds
/// instead of handing Rune two fixed ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Growth {
    full: bool,
    /// The picture's size, 0 in the dock and 1 fullscreen, and the dock chrome's opacity.
    sample: [f32; 2],
    flight: Option<Flight>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Flight {
    start: f64,
    from: [f32; 2],
    /// Whether a frame has shown the picture on its way.
    moving: bool,
}

impl Default for Growth {
    fn default() -> Self {
        Self {
            full: false,
            sample: [0., 1.],
            flight: None,
        }
    }
}

impl Growth {
    const ENTER: f64 = 0.36;
    const EXIT: f64 = 0.30;
    const FRAME: f64 = 1. / 60.;

    pub fn seconds(full: bool) -> f64 {
        if full { Self::ENTER } else { Self::EXIT }
    }

    fn target(self) -> [f32; 2] {
        if self.full { [1., 0.] } else { [0., 1.] }
    }

    pub fn retarget(&mut self, full: bool, cut: bool, clock: f64) {
        if self.full != full {
            self.full = full;
            self.flight = Some(Flight {
                start: clock,
                from: self.sample,
                moving: false,
            });
        }
        if cut {
            self.flight = None;
            self.sample = self.target();
        }
    }

    /// Move to `clock`. Returns whether the picture is still on its way.
    pub fn advance(&mut self, clock: f64) -> bool {
        let Some(flight) = &mut self.flight else {
            return false;
        };
        // The first frame uploads the still and can take several on a TV. Waiting for it
        // must not use up the flight.
        if !flight.moving && clock > flight.start {
            flight.start = flight.start.max(clock - Self::FRAME);
            flight.moving = true;
        }
        let Flight { start, from, .. } = *flight;
        let t = ((clock - start) / Self::seconds(self.full)).clamp(0., 1.) as f32;
        let size = 1. - (1. - t).powi(3);
        // The chrome leaves first and comes back last.
        let chrome = if self.full {
            t / 0.28
        } else {
            (t - 0.72) / 0.28
        }
        .clamp(0., 1.);
        let target = self.target();
        self.sample = [
            from[0] + (target[0] - from[0]) * size,
            from[1] + (target[1] - from[1]) * chrome,
        ];
        if t >= 1. {
            self.sample = target;
            self.flight = None;
        }
        self.flight.is_some()
    }

    pub fn landed(self) -> bool {
        self.flight.is_none()
    }

    pub fn shown(self, reduced_motion: bool) -> [f32; 2] {
        if reduced_motion {
            self.target()
        } else {
            self.sample
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_back_midway_continues_from_where_the_picture_is() {
        let mut growth = Growth::default();
        growth.retarget(true, false, 10.);
        assert!(growth.advance(10.01));
        assert!(growth.advance(10.1));
        let [size, chrome] = growth.shown(false);
        assert!(size > 0.5 && size < 1. && chrome < 0.05);
        growth.retarget(false, false, 10.1);
        assert!(growth.advance(10.1));
        assert_eq!(growth.shown(false), [size, chrome]);
        assert!(growth.advance(10.11));
        assert!(!growth.advance(10.5));
        assert_eq!(growth, Growth::default());
    }

    #[test]
    fn a_slow_first_frame_does_not_use_up_the_flight() {
        let mut growth = Growth::default();
        growth.retarget(true, false, 0.);
        assert!(growth.advance(0.));
        assert!(growth.advance(0.2));
        assert!(growth.shown(false)[0] < 0.2);
        assert!(!growth.advance(0.6));
    }

    #[test]
    fn a_turned_phone_cuts_because_the_system_animates_the_rotation() {
        let mut growth = Growth::default();
        growth.retarget(true, true, 0.);
        assert!(!growth.advance(0.));
        assert_eq!(growth.shown(false), [1., 0.]);
    }
}
