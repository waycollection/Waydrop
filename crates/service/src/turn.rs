//! Going from one page to another as iOS does: the new page comes in over the old one on a
//! spring, and the old one moves off a little and dims. Going back is the same, the other way.

use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    /// Deeper in: over what was there.
    In,
    /// Back out, to what's under it.
    Out,
}

pub struct Turn<P> {
    pub from: P,
    pub way: Way,
    since: Instant,
    /// Where it began: not at 0 if it turned around halfway.
    start: f32,
}

/// How far a spring that doesn't swing past has come, after `seconds`.
fn spring(seconds: f32) -> f32 {
    /// How stiff it is: nearly there after 0.35 seconds, at rest after half a second.
    const STIFF: f32 = 15.;
    1. - (1. + STIFF * seconds) * (-STIFF * seconds).exp()
}

impl<P> Turn<P> {
    pub fn new(from: P, way: Way, start: f32) -> Self {
        Self { from, way, since: Instant::now(), start }
    }

    /// From 0 to 1. At 1 it's over.
    pub fn done(&self) -> f32 {
        let done = self.start + (1. - self.start) * spring(self.since.elapsed().as_secs_f32());
        if done > 0.9985 { 1. } else { done }
    }
}
