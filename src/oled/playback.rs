//! Playback clock, independent of threads and wall time.

use std::time::Duration;

/// Slowest and fastest playback speed.
pub const SPEED_RANGE: (f32, f32) = (0.25, 4.0);

/// Tracks the position inside an animation.
///
/// Time is accumulated in media time, so a frame-rate cap skips frames instead of slowing the
/// animation down.
#[derive(Clone, Debug)]
pub struct Playback {
    delays: Vec<Duration>,
    index: usize,
    /// Media time already spent on the current frame.
    elapsed: Duration,
    pub playing: bool,
    pub looping: bool,
    speed: f32,
}

impl Playback {
    pub fn new(delays: Vec<Duration>) -> Self {
        Self {
            delays,
            index: 0,
            elapsed: Duration::ZERO,
            playing: true,
            looping: true,
            speed: 1.0,
        }
    }

    /// Index of the current frame.
    pub fn index(&self) -> usize {
        self.index
    }

    pub fn len(&self) -> usize {
        self.delays.len()
    }

    pub fn is_empty(&self) -> bool {
        self.delays.is_empty()
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed.clamp(SPEED_RANGE.0, SPEED_RANGE.1);
    }

    fn at_end(&self) -> bool {
        self.index + 1 >= self.delays.len()
    }

    /// Starts playing; restarts from the beginning if the animation had finished.
    pub fn play(&mut self) {
        if !self.playing && !self.looping && self.at_end() {
            self.restart();
        }
        self.playing = true;
    }

    /// Jumps to the first frame.
    pub fn restart(&mut self) {
        self.index = 0;
        self.elapsed = Duration::ZERO;
    }

    /// Advances by `wall` real time.
    pub fn advance(&mut self, wall: Duration) {
        let total: Duration = self.delays.iter().sum();
        if !self.playing || total.is_zero() {
            return;
        }
        self.elapsed += wall.mul_f32(self.speed);
        if self.looping && self.elapsed > total {
            // After a long stall (e.g. system sleep) skip whole rounds at once.
            let rounds = self.elapsed.as_nanos() / total.as_nanos();
            self.elapsed -= Duration::from_nanos((total.as_nanos() * rounds) as u64);
        }
        while self.elapsed >= self.delays[self.index] {
            if self.at_end() && !self.looping {
                self.elapsed = Duration::ZERO;
                self.playing = false;
                return;
            }
            self.elapsed -= self.delays[self.index];
            self.index = (self.index + 1) % self.delays.len();
        }
    }

    /// Real time until the next frame is due, or `None` while nothing changes.
    pub fn until_next(&self) -> Option<Duration> {
        if !self.playing || self.delays.is_empty() || (self.delays.len() == 1 && self.looping) {
            return None;
        }
        let remaining = self.delays[self.index].saturating_sub(self.elapsed);
        Some(remaining.div_f32(self.speed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn clip() -> Playback {
        Playback::new(vec![ms(100), ms(50), ms(200)])
    }

    #[test]
    fn respects_individual_delays() {
        let mut playback = clip();
        playback.advance(ms(99));
        assert_eq!(playback.index(), 0);
        playback.advance(ms(1));
        assert_eq!(playback.index(), 1);
        assert_eq!(playback.until_next(), Some(ms(50)));
        playback.advance(ms(60));
        assert_eq!(playback.index(), 2);
        assert_eq!(playback.until_next(), Some(ms(190)));
        playback.advance(ms(190));
        assert_eq!(playback.index(), 0);
    }

    #[test]
    fn speed_scales_time() {
        let mut playback = clip();
        playback.set_speed(2.0);
        assert_eq!(playback.until_next(), Some(ms(50)));
        playback.advance(ms(50));
        assert_eq!(playback.index(), 1);
    }

    #[test]
    fn stops_on_the_last_frame_without_loop() {
        let mut playback = clip();
        playback.looping = false;
        playback.advance(ms(10_000));
        assert_eq!((playback.index(), playback.playing), (2, false));
        assert_eq!(playback.until_next(), None);
        playback.play();
        assert_eq!((playback.index(), playback.playing), (0, true));
    }

    #[test]
    fn pause_and_long_stalls() {
        let mut playback = clip();
        playback.playing = false;
        playback.advance(ms(500));
        assert_eq!(playback.index(), 0);
        playback.playing = true;
        playback.advance(Duration::from_secs(3 * 24 * 3600) + ms(100));
        assert!(playback.index() < 3);
    }

    #[test]
    fn empty_clip_is_inert() {
        let mut playback = Playback::new(Vec::new());
        playback.advance(ms(10));
        assert_eq!(playback.until_next(), None);
    }
}
